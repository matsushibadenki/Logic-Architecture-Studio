//! Read only artifacts produced by a successful synthesis job.
use crate::Service;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

const PAGE_BYTES: usize = 24 * 1024;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub fn open(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err("Invalid or oversized synthesis netlist".into());
    }
    Ok(file)
}

pub(crate) fn read(service: &Service, args: &Value) -> Result<Value, String> {
    let job = service.jobs.inspect(args, false)?;
    if job["method"] != "synthesis.run"
        || job["status"] != "completed"
        || job["result"]["success"] != true
    {
        return Err("Netlist requires a successful synthesis job".into());
    }
    let directory = job["result"]["artifact_directory"]
        .as_str()
        .ok_or("Missing synthesis artifact directory")?;
    let runs = service
        .root
        .join(".logic/runs")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let directory = Path::new(directory)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if directory.parent() != Some(runs.as_path()) {
        return Err("Invalid synthesis artifact directory".into());
    }
    let path = directory.join("netlist.json");
    if !fs::symlink_metadata(&path)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Missing synthesis netlist".into());
    }
    let mut file = open(&path)?;
    if let Some(list) = args
        .get("list")
        .or_else(|| args.get("trace"))
        .or_else(|| args.get("cone"))
        .or_else(|| args.get("path"))
        .or_else(|| args.get("critical"))
    {
        let netlist: Netlist = serde_json::from_reader(BufReader::new(file))
            .map_err(|error| format!("Invalid Yosys netlist: {error}"))?;
        return if args.get("list").is_some() {
            netlist.list(serde_json::from_value(list.clone()).map_err(|error| error.to_string())?)
        } else if args.get("cone").is_some() {
            super::netlist_cone::expand(
                &netlist,
                serde_json::from_value(list.clone()).map_err(|error| error.to_string())?,
            )
        } else if args.get("path").is_some() {
            super::netlist_cone::path(
                &netlist,
                serde_json::from_value(list.clone()).map_err(|error| error.to_string())?,
            )
        } else if args.get("critical").is_some() {
            super::netlist_cone::critical(
                &netlist,
                serde_json::from_value(list.clone()).map_err(|error| error.to_string())?,
            )
        } else {
            netlist.trace(serde_json::from_value(list.clone()).map_err(|error| error.to_string())?)
        };
    }
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    let Some(offset) = args.get("offset") else {
        return Ok(json!({"path":path,"size":size}));
    };
    let offset = offset
        .as_u64()
        .filter(|offset| *offset <= size)
        .ok_or("Invalid netlist offset")?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(PAGE_BYTES);
    file.take(PAGE_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let has_more = offset + (bytes.len() as u64) < size;
    if has_more {
        if let Some(last_break) = bytes.iter().rposition(|byte| *byte == b'\n') {
            bytes.truncate(last_break + 1);
        } else if let Err(error) = std::str::from_utf8(&bytes) {
            if error.error_len().is_none() && error.valid_up_to() > 0 {
                bytes.truncate(error.valid_up_to());
            }
        }
    }
    let source = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    let end = offset + bytes.len() as u64;
    Ok(json!({"source":source,"offset":offset,"size":size,"end":end}))
}

#[derive(Deserialize)]
pub(super) struct Netlist {
    pub(super) modules: BTreeMap<String, Module>,
}

#[derive(Deserialize)]
pub(super) struct Module {
    #[serde(default)]
    pub(super) ports: BTreeMap<String, Port>,
    #[serde(default)]
    pub(super) cells: BTreeMap<String, Cell>,
    #[serde(default)]
    pub(super) netnames: BTreeMap<String, Wire>,
}

#[derive(Deserialize)]
pub(super) struct Port {
    pub(super) direction: String,
    pub(super) bits: Vec<Bit>,
}

#[derive(Deserialize)]
pub(super) struct Cell {
    #[serde(rename = "type")]
    pub(super) kind: String,
    #[serde(default)]
    pub(super) connections: BTreeMap<String, Vec<Bit>>,
    #[serde(default)]
    port_directions: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Bit {
    Wire(u64),
    Constant(String),
}

impl Bit {
    pub(super) fn wire(&self) -> Option<u64> {
        match self {
            Self::Wire(id) => Some(*id),
            Self::Constant(_) => None,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Wire {
    pub(super) bits: Vec<Bit>,
    #[serde(default)]
    pub(super) hide_name: u8,
}

#[derive(Deserialize)]
struct TraceQuery {
    module: String,
    #[serde(default)]
    offset: usize,
    #[serde(flatten)]
    target: Target,
}

#[derive(Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
enum Target {
    Cell { name: String },
    Port { name: String },
    Net { bit: u64 },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Modules,
    Ports,
    Cells,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    scope: Scope,
    module: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    offset: usize,
}

const LIST_PAGE: usize = 50;

impl Netlist {
    fn trace(&self, q: TraceQuery) -> Result<Value, String> {
        let module = self
            .modules
            .get(&q.module)
            .ok_or("Unknown netlist module")?;
        match q.target {
            Target::Cell { name } => {
                let cell = module.cells.get(&name).ok_or("Unknown netlist cell")?;
                let pins = cell.connections.iter().flat_map(|(pin, bits)| {
                    bits.iter()
                        .enumerate()
                        .map(move |(index, bit)| (pin, index, bit))
                });
                Ok(with_label(
                    listing(pins, q.offset, |(pin, index, bit)| {
                        json!({"pin":pin,"index":index,"bit":bit,"direction":self.direction(cell,pin),
                            "net":bit.wire().and_then(|id| module.net_name(id))})
                    }),
                    json!({"kind":cell.kind}),
                ))
            }
            Target::Port { name } => {
                let port = module.ports.get(&name).ok_or("Unknown netlist port")?;
                Ok(listing(
                    port.bits.iter().enumerate(),
                    q.offset,
                    |(index, bit)| {
                        json!({"pin":name,"index":index,"bit":bit,"direction":port.direction,
                        "net":bit.wire().and_then(|id| module.net_name(id))})
                    },
                ))
            }
            Target::Net { bit } => {
                let ports = module.ports.iter().flat_map(|(name, port)| {
                    wire_indices(&port.bits, bit).map(move |index| {
                        (
                            "port",
                            name,
                            name,
                            index,
                            Some(port.direction.as_str()),
                            None,
                        )
                    })
                });
                let cells = module.cells.iter().flat_map(|(name, cell)| {
                    cell.connections.iter().flat_map(move |(pin, bits)| {
                        wire_indices(bits, bit).map(move |index| {
                            (
                                "cell",
                                name,
                                pin,
                                index,
                                self.direction(cell, pin),
                                Some(cell.kind.as_str()),
                            )
                        })
                    })
                });
                Ok(with_label(
                    listing(
                        ports.chain(cells),
                        q.offset,
                        |(target, name, pin, index, direction, kind)| json!({"target":target,"name":name,"pin":pin,"index":index,"direction":direction,"kind":kind}),
                    ),
                    json!({"net":module.net_name(bit)}),
                ))
            }
        }
    }

    pub(super) fn direction<'a>(&'a self, cell: &'a Cell, pin: &str) -> Option<&'a str> {
        cell.port_directions
            .get(pin)
            .map(String::as_str)
            .or_else(|| {
                self.modules
                    .get(&cell.kind)?
                    .ports
                    .get(pin)
                    .map(|port| port.direction.as_str())
            })
    }

    fn list(&self, q: Query) -> Result<Value, String> {
        let name = q.name.to_lowercase();
        let kind = q.kind.to_lowercase();
        let matches_name = |value: &str| name.is_empty() || value.to_lowercase().contains(&name);
        let module = || {
            q.module
                .as_ref()
                .and_then(|name| self.modules.get(name))
                .ok_or("Unknown netlist module")
        };
        let page = match q.scope {
            Scope::Modules => listing(
                self.modules.iter().filter(|(name, _)| matches_name(name)),
                q.offset,
                |(name, module)| json!({"name":name,"ports":module.ports.len(),"cells":module.cells.len()}),
            ),
            Scope::Ports => listing(
                module()?
                    .ports
                    .iter()
                    .filter(|(name, _)| matches_name(name)),
                q.offset,
                |(name, port)| json!({"name":name,"direction":port.direction,"width":port.bits.len()}),
            ),
            Scope::Cells => listing(
                module()?.cells.iter().filter(|(name, cell)| {
                    matches_name(name)
                        && (kind.is_empty() || cell.kind.to_lowercase().contains(&kind))
                }),
                q.offset,
                |(name, cell)| json!({"name":name,"kind":cell.kind}),
            ),
        };
        Ok(page)
    }
}

impl Module {
    fn net_name(&self, bit: u64) -> Option<&str> {
        self.netnames
            .iter()
            .filter(|(_, wire)| wire_indices(&wire.bits, bit).next().is_some())
            .min_by_key(|(_, wire)| wire.hide_name)
            .map(|(name, _)| name.as_str())
    }
}

fn wire_indices(bits: &[Bit], id: u64) -> impl Iterator<Item = usize> + '_ {
    bits.iter()
        .enumerate()
        .filter_map(move |(index, bit)| (bit.wire() == Some(id)).then_some(index))
}

fn with_label(mut page: Value, label: Value) -> Value {
    page["label"] = label;
    page
}

fn listing<T>(items: impl Iterator<Item = T>, offset: usize, row: impl Fn(T) -> Value) -> Value {
    let mut total = 0;
    let mut rows = Vec::new();
    for item in items {
        if total >= offset && rows.len() < LIST_PAGE {
            rows.push(row(item));
        }
        total += 1;
    }
    json!({"rows":rows,"total":total,"offset":offset,"limit":LIST_PAGE})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_filters_before_paging_and_preserves_yosys_metadata() {
        let cells: BTreeMap<_, _> = (0..61)
            .map(|i| {
                (
                    format!("Gate{i:02}"),
                    json!({"type":if i < 58 { "$_AND_" } else { "$_OR_" }}),
                )
            })
            .collect();
        let netlist: Netlist = serde_json::from_value(json!({"modules":{"ALU":{
            "cells":cells,"ports":{"InputA":{"direction":"input","bits":[2,3,"x","0"]}}
        },"Other":{}}}))
        .unwrap();
        let list = |args| netlist.list(serde_json::from_value(args).unwrap()).unwrap();
        assert_eq!(
            list(json!({"scope":"modules","name":"alu"}))["rows"],
            json!([{"name":"ALU","ports":1,"cells":61}])
        );
        assert_eq!(
            list(json!({"scope":"ports","module":"ALU","name":"input"}))["rows"],
            json!([{"name":"InputA","direction":"input","width":4}])
        );
        let result =
            list(json!({"scope":"cells","module":"ALU","name":"gate","kind":"and","offset":50}));
        assert_eq!(result["total"], 58);
        assert_eq!(result["rows"].as_array().unwrap().len(), 8);
        assert_eq!(result["rows"][0]["name"], "Gate50");
        assert_eq!(result["rows"][7]["kind"], "$_AND_");
    }
    #[test]
    fn traces_exact_bus_bits_across_ports_and_cells_without_joining_constants() {
        let netlist: Netlist = serde_json::from_value(json!({"modules":{"top":{
            "ports":{"io":{"direction":"inout","bits":[10,11,"0"]}},
            "netnames":{"$internal":{"hide_name":1,"bits":[11]},"bus":{"hide_name":0,"bits":[10,11]}},
            "cells":{
                "a":{"type":"sub","connections":{"out":[11,10,"0"]}},
                "b":{"type":"gate","port_directions":{"in":"input"},"connections":{"in":[11,11,"0"]}}
            }
        },"sub":{"ports":{"out":{"direction":"output","bits":[4,5,6]}}}}})).unwrap();
        let trace = |args| {
            netlist
                .trace(serde_json::from_value(args).unwrap())
                .unwrap()
        };
        let pins = trace(json!({"module":"top","target":"cell","name":"a"}));
        assert_eq!(
            pins["rows"][0],
            json!({"pin":"out","index":0,"bit":11,"direction":"output","net":"bus"})
        );
        assert_eq!(pins["rows"][2]["bit"], "0");
        assert!(pins["rows"][2]["net"].is_null());
        let net = trace(json!({"module":"top","target":"net","bit":11}));
        assert_eq!(net["total"], 4);
        assert_eq!(net["rows"][0]["target"], "port");
        assert_eq!(net["rows"][0]["index"], 1);
        assert_eq!(net["rows"][3]["name"], "b");
        assert_eq!(net["rows"][3]["index"], 1);
    }
}
