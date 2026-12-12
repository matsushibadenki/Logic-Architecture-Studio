//! Resolve internal HDL names locally to each generated module before structural import.
use super::{model::named_module_output, valid_identifier, Document, Kind, NodeConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Match {
    scope: String,
    id: String,
    name: String,
}

#[derive(Serialize)]
pub(crate) struct Candidate {
    scope: String,
    id: String,
    old: String,
    options: Vec<String>,
}

pub(crate) struct Prepared {
    pub document: Document,
    pub source: String,
    pub candidates: Vec<Candidate>,
}

// Instance output wires may retain their previous generated names when only the
// instance label was edited. Canonicalize declared aliases, including all uses.
fn replace_aliases(text: &str, aliases: &BTreeMap<String, String>) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let identifier = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let len = rest.find(|c| !identifier(c)).unwrap_or(rest.len());
        if len == 0 {
            let len = rest.find(identifier).unwrap_or(rest.len());
            result.push_str(&rest[..len]);
            rest = &rest[len..];
        } else {
            let token = &rest[..len];
            result.push_str(aliases.get(token).map_or(token, String::as_str));
            rest = &rest[len..];
        }
    }
    result
}

fn symbols<'a>(block: &[&'a str]) -> Result<BTreeMap<&'a str, &'a str>, String> {
    let mut symbols = BTreeMap::new();
    for &line in block {
        let entry = if line.starts_with("wire ") || line.starts_with("reg ") {
            line.strip_suffix(';')
                .and_then(|s| s.rsplit_once(' '))
                .and_then(|(ty, net)| net.strip_prefix("n_").map(|name| (name, ty)))
        } else if line.starts_with("las_def_") || line.starts_with("las_width_") {
            let mut words = line.split_ascii_whitespace();
            words
                .next()
                .zip(words.next())
                .and_then(|(ty, inst)| inst.strip_prefix("inst_").map(|name| (name, ty)))
        } else {
            None
        };
        if let Some((name, ty)) = entry {
            if !valid_identifier(name) || symbols.insert(name, ty).is_some() {
                return Err(format!("Invalid or duplicate HDL name: {name}"));
            }
        }
    }
    Ok(symbols)
}

pub(crate) fn prepare(doc: &Document, source: &str, matches: &[Match]) -> Result<Prepared, String> {
    let rtl = doc.rtl()?;
    let old: Vec<_> = rtl
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let new: Vec<_> = source
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let end = |s: &&str| *s == "endmodule";
    let mut incoming = new.split_inclusive(end);
    let mut blocks = old.split_inclusive(end).peekable();
    let mut document = doc.clone();
    let mut normalized = String::new();
    let mut candidates = Vec::new();
    let mut used_matches = 0;
    let mut choices = BTreeMap::new();
    for m in matches {
        if choices
            .insert((m.scope.as_str(), m.id.as_str()), m.name.as_str())
            .is_some()
        {
            return Err("Duplicate HDL match".into());
        }
    }
    while let Some(before) = blocks.next() {
        let after = incoming.next().ok_or("Missing HDL module")?;
        let header = before
            .iter()
            .find(|s| s.starts_with("module "))
            .ok_or("Missing module header")?;
        let port_end = before
            .iter()
            .position(|line| *line == ");")
            .ok_or("Missing module ports")?;
        if after.get(..=port_end) != Some(&before[..=port_end]) {
            return Err("Module names and port declarations must stay fixed".into());
        }
        let scope = header.split_ascii_whitespace().nth(1).unwrap();
        let old_names = symbols(before)?;
        let new_names = symbols(after)?;
        let mut aliases = BTreeMap::new();
        if old_names != new_names {
            let nodes = if blocks.peek().is_none() {
                &mut document.nodes
            } else {
                let definition = scope
                    .strip_prefix("las_def_")
                    .and_then(|name| document.modules.get_mut(name))
                    .ok_or("Unknown HDL definition")?;
                &mut Arc::make_mut(definition).nodes
            };
            let mut renamed = BTreeSet::new();
            let added: Vec<_> = new_names
                .iter()
                .filter(|(name, _)| !old_names.contains_key(**name))
                .collect();
            let missing = old_names
                .keys()
                .filter(|name| !new_names.contains_key(**name))
                .count();
            if missing != added.len() {
                return Err(format!("Unmatched HDL declarations in {scope}"));
            }
            if missing + candidates.len() > 512 {
                return Err("HDL sync exceeds 512 patch operations".into());
            }
            let mut balance = BTreeMap::<&str, i32>::new();
            for (name, ty) in &old_names {
                if !new_names.contains_key(name) {
                    *balance.entry(ty).or_default() += 1;
                }
            }
            for (name, ty) in &added {
                if nodes.iter().any(|n| {
                    matches!(n.kind, Kind::Input | Kind::Output) && n.name.as_str() == **name
                }) {
                    return Err(format!("HDL name conflicts with a port: {name}"));
                }
                *balance.entry(ty).or_default() -= 1;
            }
            if balance.values().any(|count| *count != 0) {
                return Err(format!("Incompatible HDL declarations in {scope}"));
            }
            let declared: BTreeSet<_> = after
                .iter()
                .filter_map(|line| {
                    line.strip_prefix("wire ")?
                        .strip_suffix(';')?
                        .split_ascii_whitespace()
                        .last()
                })
                .collect();
            for node in nodes
                .iter_mut()
                .filter(|n| !matches!(n.kind, Kind::Input | Kind::Output))
            {
                let old_name = node.name.as_str();
                if new_names.contains_key(old_name) {
                    continue;
                }
                let ty = old_names
                    .get(old_name)
                    .ok_or("Missing original declaration")?;
                let options: Vec<_> = added
                    .iter()
                    .filter(|(_, other)| other == &ty)
                    .map(|(name, _)| name.to_string())
                    .collect();
                if options.is_empty() {
                    return Err(format!("No compatible declaration for {scope}.{old_name}"));
                }
                let candidate = Candidate {
                    scope: scope.into(),
                    id: node.id.clone(),
                    old: old_name.into(),
                    options,
                };
                if let Some(&name) = choices.get(&(scope, node.id.as_str())) {
                    if !candidate.options.iter().any(|n| n == name) || !renamed.insert(name) {
                        return Err(format!("Invalid HDL match for {scope}.{old_name}"));
                    }
                    if let NodeConfig::Module { outputs, .. } = &node.config {
                        for port in outputs {
                            let old_net = named_module_output(old_name, &port.name);
                            if declared.contains(old_net.as_str()) {
                                aliases.insert(old_net, named_module_output(name, &port.name));
                            }
                        }
                    } else if node.kind == Kind::Register {
                        let old_net = named_module_output(old_name, "qn");
                        if declared.contains(old_net.as_str()) {
                            aliases.insert(old_net, named_module_output(name, "qn"));
                        }
                    }
                    node.name = name.to_string();
                    used_matches += 1;
                }
                candidates.push(candidate);
            }
        }
        let text = after.join("\n");
        if aliases.is_empty() {
            normalized.push_str(&text);
        } else {
            let tokens: BTreeSet<_> = text
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .collect();
            if aliases
                .values()
                .any(|alias| tokens.contains(alias.as_str()))
            {
                return Err(format!("Mixed instance output names in {scope}"));
            }
            normalized.push_str(&replace_aliases(&text, &aliases));
        }
        normalized.push('\n');
    }
    if incoming.next().is_some() || used_matches != matches.len() {
        return Err("Unexpected HDL module or name match".into());
    }
    Ok(Prepared {
        document,
        source: normalized,
        candidates,
    })
}
