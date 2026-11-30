//! Bounded directional traversal of a module's synthesized connectivity.
use super::netlist::{Module, Netlist};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    pub module: String,
    pub bit: u64,
    pub depth: u8,
}

#[derive(Serialize)]
#[serde(tag = "target", rename_all = "snake_case")]
enum Target<'a> {
    Net { bit: u64 },
    Cell { name: &'a str },
    Port { name: &'a str },
}

#[derive(Serialize)]
struct Node<'a> {
    #[serde(flatten)]
    target: Target<'a>,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pin: Option<String>,
    reference: bool,
    children: Vec<Node<'a>>,
}

#[derive(Default)]
struct Endpoints<'a> {
    drivers: Vec<Endpoint<'a>>,
    sinks: Vec<Endpoint<'a>>,
}

struct Endpoint<'a> {
    name: &'a str,
    pin: &'a str,
    index: usize,
    kind: Option<&'a str>,
}

#[derive(Default)]
struct CellBits {
    inputs: BTreeSet<u64>,
    outputs: BTreeSet<u64>,
}

struct Graph<'a> {
    endpoints: BTreeMap<u64, Endpoints<'a>>,
    cells: BTreeMap<&'a str, CellBits>,
    aliases: BTreeMap<u64, &'a str>,
}

impl<'a> Graph<'a> {
    fn new(netlist: &'a Netlist, module: &'a Module) -> Self {
        let mut graph = Self {
            endpoints: BTreeMap::new(),
            cells: BTreeMap::new(),
            aliases: BTreeMap::new(),
        };
        // Public aliases have priority over hidden synthesis names.
        for hidden in [false, true] {
            for (name, wire) in &module.netnames {
                if (wire.hide_name != 0) == hidden {
                    for id in wire.bits.iter().filter_map(|bit| bit.wire()) {
                        graph.aliases.entry(id).or_insert(name);
                    }
                }
            }
        }
        for (name, port) in &module.ports {
            for (index, bit) in port.bits.iter().enumerate() {
                if let Some(bit) = bit.wire() {
                    let entry = graph.endpoints.entry(bit).or_default();
                    let endpoint = Endpoint {
                        name,
                        pin: name,
                        index,
                        kind: None,
                    };
                    match port.direction.as_str() {
                        "input" => entry.drivers.push(endpoint),
                        "output" => entry.sinks.push(endpoint),
                        _ => {}
                    }
                }
            }
        }
        for (name, cell) in &module.cells {
            let mut io = CellBits::default();
            for (pin, bits) in &cell.connections {
                for (index, bit) in bits.iter().enumerate() {
                    let Some(bit) = bit.wire() else { continue };
                    let entry = graph.endpoints.entry(bit).or_default();
                    let endpoint = Endpoint {
                        name,
                        pin,
                        index,
                        kind: Some(&cell.kind),
                    };
                    match netlist.direction(cell, pin) {
                        Some("input") => {
                            entry.sinks.push(endpoint);
                            io.inputs.insert(bit);
                        }
                        Some("output") => {
                            entry.drivers.push(endpoint);
                            io.outputs.insert(bit);
                        }
                        _ => {}
                    }
                }
            }
            graph.cells.insert(name, io);
        }
        graph
    }

    fn label(&self, bit: u64) -> String {
        match self.aliases.get(&bit) {
            Some(name) => format!("{name} · #{bit}"),
            None => format!("#{bit}"),
        }
    }
}

const BRANCH_BUDGET: usize = 120;

struct Traversal<'g, 'a> {
    graph: &'g Graph<'a>,
    upstream: bool,
    expanded: BTreeMap<u64, u8>,
    seen_cells: BTreeMap<&'a str, u8>,
    remaining: usize,
    truncated: bool,
}

impl<'a> Traversal<'_, 'a> {
    fn take(&mut self) -> bool {
        if self.remaining == 0 {
            self.truncated = true;
            return false;
        }
        self.remaining -= 1;
        true
    }

    fn endpoints(&mut self, bit: u64, depth: u8) -> Vec<Node<'a>> {
        let Some(endpoints) = self.graph.endpoints.get(&bit) else {
            return Vec::new();
        };
        let endpoints = if self.upstream {
            &endpoints.drivers
        } else {
            &endpoints.sinks
        };
        let mut result = Vec::new();
        for endpoint in endpoints {
            if !self.take() {
                break;
            }
            let pin = Some(format!("{}[{}]", endpoint.pin, endpoint.index));
            if let Some(kind) = endpoint.kind {
                let target = Target::Cell {
                    name: endpoint.name,
                };
                let reference =
                    depth > 0 && seen_at_depth(&mut self.seen_cells, endpoint.name, depth);
                let mut children = Vec::new();
                if depth > 0 && !reference {
                    let io = &self.graph.cells[endpoint.name];
                    for &next in if self.upstream {
                        &io.inputs
                    } else {
                        &io.outputs
                    } {
                        if !self.take() {
                            break;
                        }
                        let reference = seen_at_depth(&mut self.expanded, next, depth - 1);
                        let children_of_net = if reference {
                            Vec::new()
                        } else {
                            self.endpoints(next, depth - 1)
                        };
                        children.push(Node {
                            target: Target::Net { bit: next },
                            label: self.graph.label(next),
                            pin: None,
                            reference,
                            children: children_of_net,
                        });
                    }
                }
                result.push(Node {
                    target,
                    label: format!("{} · {kind}", endpoint.name),
                    pin,
                    reference,
                    children,
                });
            } else {
                result.push(Node {
                    target: Target::Port {
                        name: endpoint.name,
                    },
                    label: endpoint.name.into(),
                    pin,
                    reference: false,
                    children: Vec::new(),
                });
            }
        }
        result
    }
}

fn seen_at_depth<T: Ord>(seen: &mut BTreeMap<T, u8>, key: T, depth: u8) -> bool {
    match seen.entry(key) {
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            if *entry.get() >= depth {
                true
            } else {
                entry.insert(depth);
                false
            }
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(depth);
            false
        }
    }
}

pub(super) fn expand(netlist: &Netlist, query: Query) -> Result<serde_json::Value, String> {
    if !(1..=4).contains(&query.depth) {
        return Err("Netlist depth must be 1–4".into());
    }
    let module = netlist
        .modules
        .get(&query.module)
        .ok_or("Unknown netlist module")?;
    let graph = Graph::new(netlist, module);
    if !graph.endpoints.contains_key(&query.bit) && !graph.aliases.contains_key(&query.bit) {
        return Err("Unknown netlist bit".into());
    }
    let run = |upstream| {
        let mut traversal = Traversal {
            graph: &graph,
            upstream,
            expanded: BTreeMap::from([(query.bit, query.depth)]),
            seen_cells: BTreeMap::new(),
            remaining: BRANCH_BUDGET,
            truncated: false,
        };
        let nodes = traversal.endpoints(query.bit, query.depth - 1);
        (nodes, traversal.truncated)
    };
    let (upstream, upstream_truncated) = run(true);
    let (downstream, downstream_truncated) = run(false);
    Ok(
        serde_json::json!({"label":graph.label(query.bit),"upstream":upstream,"downstream":downstream,
        "truncated":upstream_truncated || downstream_truncated}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PathQuery {
    module: String,
    start: u64,
    end: u64,
}

impl Graph<'_> {
    fn reachable(&self, start: u64, stop: u64, upstream: bool) -> BTreeSet<u64> {
        let mut bits = BTreeSet::from([start]);
        let mut pending = vec![start];
        let mut cells = BTreeSet::new();
        while let Some(bit) = pending.pop() {
            if bit == stop {
                continue;
            }
            let Some(endpoints) = self.endpoints.get(&bit) else {
                continue;
            };
            for endpoint in if upstream {
                &endpoints.drivers
            } else {
                &endpoints.sinks
            } {
                if endpoint.kind.is_none() || !cells.insert(endpoint.name) {
                    continue;
                }
                let io = &self.cells[endpoint.name];
                for &next in if upstream { &io.inputs } else { &io.outputs } {
                    if bits.insert(next) {
                        pending.push(next);
                    }
                }
            }
        }
        bits
    }
}

// Wires and cells alternate. Two graph edges represent one cell stage.
#[derive(Default)]
struct PathGraph {
    next: Vec<Vec<usize>>,
    previous: Vec<Vec<usize>>,
}

impl PathGraph {
    fn vertex(&mut self) -> usize {
        let index = self.next.len();
        self.next.push(Vec::new());
        self.previous.push(Vec::new());
        index
    }

    fn connect(&mut self, from: usize, to: usize) {
        self.next[from].push(to);
        self.previous[to].push(from);
    }
}

fn shortest(graph: &[Vec<usize>], start: usize) -> Vec<Option<usize>> {
    let mut distance = vec![None; graph.len()];
    distance[start] = Some(0);
    let mut queue = VecDeque::from([start]);
    while let Some(from) = queue.pop_front() {
        let next = distance[from].unwrap() + 1;
        for &to in &graph[from] {
            if distance[to].is_none() {
                distance[to] = Some(next);
                queue.push_back(to);
            }
        }
    }
    distance
}

fn longest(
    graph: &[Vec<usize>],
    reverse: &[Vec<usize>],
    starts: impl IntoIterator<Item = usize>,
) -> Option<Vec<Option<usize>>> {
    let mut distance = vec![None; graph.len()];
    for start in starts {
        distance[start] = Some(0);
    }
    let mut incoming: Vec<_> = reverse.iter().map(Vec::len).collect();
    let mut queue: VecDeque<_> = incoming
        .iter()
        .enumerate()
        .filter_map(|(vertex, &degree)| (degree == 0).then_some(vertex))
        .collect();
    let mut processed = 0;
    while let Some(from) = queue.pop_front() {
        processed += 1;
        for &to in &graph[from] {
            if let Some(value) = distance[from] {
                distance[to] = distance[to].max(Some(value + 1));
            }
            incoming[to] -= 1;
            if incoming[to] == 0 {
                queue.push_back(to);
            }
        }
    }
    (processed == graph.len()).then_some(distance)
}

struct RouteLengths {
    from: Vec<Option<usize>>,
    to: Vec<Option<usize>>,
    total: usize,
}

impl RouteLengths {
    fn includes(&self, from: usize, to: usize) -> bool {
        matches!((self.from[from], self.to[to]), (Some(a), Some(b)) if a + 1 + b == self.total)
    }
}

pub(super) fn path(netlist: &Netlist, query: PathQuery) -> Result<serde_json::Value, String> {
    let module = netlist
        .modules
        .get(&query.module)
        .ok_or("Unknown netlist module")?;
    let graph = Graph::new(netlist, module);
    for bit in [query.start, query.end] {
        if !graph.endpoints.contains_key(&bit) && !graph.aliases.contains_key(&bit) {
            return Err("Unknown netlist bit".into());
        }
    }
    let forward = graph.reachable(query.start, query.end, false);
    let backward = graph.reachable(query.end, query.start, true);
    let mut topology = PathGraph::default();
    let mut wires = BTreeMap::new();
    let mut wire_index =
        |topology: &mut PathGraph, bit| *wires.entry(bit).or_insert_with(|| topology.vertex());
    let start = wire_index(&mut topology, query.start);
    let end = wire_index(&mut topology, query.end);
    let mut cells = Vec::new();
    for (&name, io) in &graph.cells {
        let inputs: Vec<_> = io
            .inputs
            .intersection(&forward)
            .copied()
            .filter(|&bit| bit != query.end)
            .collect();
        let outputs: Vec<_> = io
            .outputs
            .intersection(&backward)
            .copied()
            .filter(|&bit| bit != query.start)
            .collect();
        if inputs.is_empty() || outputs.is_empty() {
            continue;
        }
        let cell = topology.vertex();
        for &bit in &inputs {
            let wire = wire_index(&mut topology, bit);
            topology.connect(wire, cell);
        }
        for &bit in &outputs {
            let wire = wire_index(&mut topology, bit);
            topology.connect(cell, wire);
        }
        cells.push((name, cell, inputs, outputs));
    }

    let min_from = shortest(&topology.next, start);
    let min_route = min_from[end].map(|total| RouteLengths {
        from: min_from,
        to: shortest(&topology.previous, end),
        total,
    });
    let max_route = min_route.as_ref().and_then(|_| {
        let from = longest(&topology.next, &topology.previous, [start])?;
        let total = from[end]?;
        let to = longest(&topology.previous, &topology.next, [end])?;
        Some(RouteLengths { from, to, total })
    });
    let wire = |bit| serde_json::json!({"bit":bit,"label":graph.label(bit)});
    let cells: Vec<_> = cells
        .into_iter()
        .map(|(name, cell, inputs, outputs)| {
            let signal = |bit, input| {
                let index = wires[&bit];
                let (from, to) = if input { (index, cell) } else { (cell, index) };
                let mut value = wire(bit);
                value["shortest"] = min_route
                    .as_ref()
                    .is_some_and(|route| route.includes(from, to))
                    .into();
                value["longest"] = max_route
                    .as_ref()
                    .is_some_and(|route| route.includes(from, to))
                    .into();
                value
            };
            let inputs: Vec<_> = inputs.into_iter().map(|bit| signal(bit, true)).collect();
            let outputs: Vec<_> = outputs.into_iter().map(|bit| signal(bit, false)).collect();
            serde_json::json!({"name":name,"inputs":inputs,"outputs":outputs})
        })
        .collect();
    Ok(serde_json::json!({
        "start":wire(query.start), "end":wire(query.end),
        "connected":min_route.is_some(), "cells":cells,
        "shortest":min_route.map(|route| route.total / 2),
        "longest":max_route.map(|route| route.total / 2)
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CriticalQuery {
    module: String,
}

#[derive(Serialize)]
struct Boundary<'a> {
    name: &'a str,
    pin: &'a str,
    index: usize,
    target: &'static str,
}

fn sequential(kind: &str) -> bool {
    if let Some(gate) = kind.strip_prefix("$_") {
        return ["DFF", "SDFF", "ADFF", "ALDFF", "DLATCH", "SR_", "FF_"]
            .iter()
            .any(|prefix| gate.starts_with(prefix));
    }
    matches!(
        kind,
        "$dff"
            | "$dffe"
            | "$dffsr"
            | "$dffsre"
            | "$adff"
            | "$adffe"
            | "$aldff"
            | "$aldffe"
            | "$sdff"
            | "$sdffe"
            | "$sdffce"
            | "$dlatch"
            | "$adlatch"
            | "$dlatchsr"
            | "$sr"
            | "$ff"
            | "$anyinit"
    )
}

fn reachable_vertices(edges: &[Vec<usize>], starts: impl IntoIterator<Item = usize>) -> Vec<bool> {
    let mut reached = vec![false; edges.len()];
    let mut stack: Vec<_> = starts.into_iter().collect();
    while let Some(vertex) = stack.pop() {
        if !std::mem::replace(&mut reached[vertex], true) {
            stack.extend(&edges[vertex]);
        }
    }
    reached
}

pub(super) fn critical(
    netlist: &Netlist,
    query: CriticalQuery,
) -> Result<serde_json::Value, String> {
    let module = netlist
        .modules
        .get(&query.module)
        .ok_or("Unknown netlist module")?;
    let graph = Graph::new(netlist, module);
    let mut topology = PathGraph::default();
    let mut wires = BTreeMap::new();
    let mut wire_index =
        |topology: &mut PathGraph, bit| *wires.entry(bit).or_insert_with(|| topology.vertex());
    let mut starts = BTreeMap::new();
    let mut ends = BTreeMap::new();
    for (&bit, endpoints) in &graph.endpoints {
        let wire = wire_index(&mut topology, bit);
        for (input, endpoints) in [(true, &endpoints.drivers), (false, &endpoints.sinks)] {
            for endpoint in endpoints {
                let target = match endpoint.kind {
                    None => "port",
                    Some(kind)
                        if sequential(kind)
                            && if input {
                                endpoint.pin == "Q"
                            } else {
                                endpoint.pin == "D"
                            } =>
                    {
                        "cell"
                    }
                    _ => continue,
                };
                let boundary = Boundary {
                    name: endpoint.name,
                    pin: endpoint.pin,
                    index: endpoint.index,
                    target,
                };
                let boundaries = if input { &mut starts } else { &mut ends };
                boundaries.entry(wire).or_insert(boundary);
            }
        }
    }

    let mut cells = BTreeMap::new();
    let mut opaque = false;
    for (&name, io) in &graph.cells {
        let kind = &module.cells[name].kind;
        if sequential(kind) {
            continue;
        }
        // Kept hierarchy, black boxes and memories have no combinational arc model here.
        if netlist.modules.contains_key(kind) || !kind.starts_with('$') || kind.starts_with("$mem")
        {
            opaque = true;
            continue;
        }
        let vertex = topology.vertex();
        cells.insert(vertex, name);
        for &bit in &io.inputs {
            let wire = wire_index(&mut topology, bit);
            topology.connect(wire, vertex);
        }
        for &bit in &io.outputs {
            let wire = wire_index(&mut topology, bit);
            topology.connect(vertex, wire);
        }
    }

    // An unrelated feedback loop must not invalidate a boundary-to-boundary path.
    let forward = reachable_vertices(&topology.next, starts.keys().copied());
    let backward = reachable_vertices(&topology.previous, ends.keys().copied());
    let relevant = |vertex: usize| forward[vertex] && backward[vertex];
    for (vertex, edges) in topology.next.iter_mut().enumerate() {
        edges.retain(|&other| relevant(vertex) && relevant(other));
    }
    for (vertex, edges) in topology.previous.iter_mut().enumerate() {
        edges.retain(|&other| relevant(vertex) && relevant(other));
    }

    let Some(distance) = longest(&topology.next, &topology.previous, starts.keys().copied()) else {
        return Ok(serde_json::json!({"status":"cycle","opaque":opaque}));
    };
    let Some((end, edges)) = ends
        .keys()
        .filter_map(|&end| distance[end].map(|n| (end, n)))
        .max_by_key(|&(end, n)| (n, std::cmp::Reverse(end)))
    else {
        return Ok(serde_json::json!({"status":"empty","opaque":opaque}));
    };

    let bits: BTreeMap<_, _> = wires
        .into_iter()
        .map(|(bit, vertex)| (vertex, bit))
        .collect();
    let signal = |vertex| {
        let bit = bits[&vertex];
        serde_json::json!({"bit":bit,"label":graph.label(bit)})
    };
    let predecessor = |vertex: usize| {
        topology.previous[vertex]
            .iter()
            .copied()
            .find(|&previous| distance[previous].map(|value| value + 1) == distance[vertex])
            .expect("reachable vertex has a predecessor on its longest path")
    };
    let mut route = Vec::with_capacity(edges / 2);
    let mut wire = end;
    while distance[wire] != Some(0) {
        let cell = predecessor(wire);
        let input = predecessor(cell);
        route.push(
            serde_json::json!({"name":cells[&cell],"input":signal(input),"output":signal(wire)}),
        );
        wire = input;
    }
    route.reverse();
    Ok(serde_json::json!({
        "status":"ready","opaque":opaque,"depth":edges / 2,"cells":route,
        "start":{"boundary":starts[&wire],"signal":signal(wire)},
        "end":{"boundary":ends[&end],"signal":signal(end)}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_register_to_register_depth_without_crossing_state() {
        let gate = |kind, pins: serde_json::Value| {
            let directions: BTreeMap<_, _> = pins
                .as_object()
                .unwrap()
                .keys()
                .map(|pin| {
                    (
                        pin,
                        if matches!(pin.as_str(), "Q" | "Y") {
                            "output"
                        } else {
                            "input"
                        },
                    )
                })
                .collect();
            json!({"type":kind,"connections":pins,"port_directions":directions})
        };
        let run = |feedback_input| {
            let netlist = serde_json::from_value(json!({"modules":{"top":{
                "ports":{"in":{"direction":"input","bits":[1]},"out":{"direction":"output","bits":[5]}},
                "cells":{
                    "r0":gate("$_DFF_P_",json!({"D":[1],"C":[9],"Q":[2]})),
                    "a":gate("$_AND_",json!({"A":[2],"B":[feedback_input],"Y":[3]})),
                    "b":gate("$_OR_",json!({"A":[3],"B":[1],"Y":[4]})),
                    "r1":gate("$_SDFF_PP0_",json!({"D":[4],"C":[3],"R":[3],"Q":[5]})),
                    "unrelated":gate("$_NOT_",json!({"A":[8],"Y":[8]}))
                }
            }}})).unwrap();
            critical(
                &netlist,
                CriticalQuery {
                    module: "top".into(),
                },
            )
            .unwrap()
        };
        let path = run(6);
        assert_eq!(path["depth"], 2);
        assert_eq!(path["start"]["boundary"]["name"], "r0");
        assert_eq!(path["start"]["boundary"]["pin"], "Q");
        assert_eq!(path["end"]["boundary"]["name"], "r1");
        assert_eq!(path["end"]["boundary"]["pin"], "D");
        assert_eq!(path["cells"][0]["name"], "a");
        assert_eq!(path["cells"][1]["name"], "b");
        assert_eq!(run(4)["status"], "cycle");
    }

    #[test]
    fn keeps_both_reconverging_branches_and_excludes_other_fanout() {
        let cell = |inputs: Vec<u64>, output| json!({"type":"gate","port_directions":{"A":"input","Y":"output"},"connections":{"A":inputs,"Y":[output]}});
        let netlist: Netlist = serde_json::from_value(json!({"modules":{"top":{"cells":{
            "split_a":cell(vec![1],2), "split_b":cell(vec![1],3),
            "join":cell(vec![2,3,5],4), "unrelated":cell(vec![1],6),
            "other_driver":cell(vec![7],5), "after":cell(vec![4],8)
        }}}}))
        .unwrap();
        let run = |start, end| {
            path(
                &netlist,
                PathQuery {
                    module: "top".into(),
                    start,
                    end,
                },
            )
            .unwrap()
        };
        let result = run(1, 4);
        assert_eq!(result["connected"], true);
        let cells = result["cells"].as_array().unwrap();
        assert_eq!(
            cells
                .iter()
                .map(|cell| cell["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["join", "split_a", "split_b"]
        );
        assert_eq!(
            cells[0]["inputs"],
            json!([{"bit":2,"label":"#2","shortest":true,"longest":true},{"bit":3,"label":"#3","shortest":true,"longest":true}])
        );
        assert_eq!(run(4, 1)["connected"], false);
    }

    #[test]
    fn measures_unequal_reconvergence_and_reports_feedback() {
        let cell = |inputs: Vec<u64>, output| json!({"type":"gate","port_directions":{"A":"input","Y":"output"},"connections":{"A":inputs,"Y":[output]}});
        let run = |feedback| {
            let mut cells = json!({"delay":cell(vec![1],2), "join":cell(vec![1,2],3),
                "unrelated":cell(vec![2],4)});
            if feedback {
                cells["feedback_a"] = cell(vec![2], 5);
                cells["feedback_b"] = cell(vec![5], 2);
            }
            let netlist =
                serde_json::from_value(json!({"modules":{"top":{"cells":cells}}})).unwrap();
            path(
                &netlist,
                PathQuery {
                    module: "top".into(),
                    start: 1,
                    end: 3,
                },
            )
            .unwrap()
        };
        let result = run(false);
        assert_eq!(result["shortest"], 1);
        assert_eq!(result["longest"], 2);
        let join = &result["cells"][1];
        assert_eq!(join["name"], "join");
        assert_eq!(
            join["inputs"],
            json!([
                {"bit":1,"label":"#1","shortest":true,"longest":false},
                {"bit":2,"label":"#2","shortest":false,"longest":true}
            ])
        );
        let cycle = run(true);
        assert_eq!(cycle["shortest"], 1);
        assert!(cycle["longest"].is_null());
    }

    #[test]
    fn traverses_both_directions_and_stops_on_feedback() {
        let cell = |input, output| json!({"type":"gate","port_directions":{"A":"input","Y":"output"},"connections":{"A":[input],"Y":[output]}});
        let netlist: Netlist = serde_json::from_value(json!({"modules":{"top":{
            "ports":{"in":{"direction":"input","bits":[1]},"out":{"direction":"output","bits":[4]}},
            "cells":{"a":cell(1,2),"b":cell(2,3),"c":cell(3,2),"d":cell(3,4)}
        }}}))
        .unwrap();
        let run = |depth| {
            expand(
                &netlist,
                Query {
                    module: "top".into(),
                    bit: 2,
                    depth,
                },
            )
            .unwrap()
        };
        let direct = run(1);
        assert_eq!(direct["downstream"][0]["name"], "b");
        assert_eq!(direct["downstream"][0]["children"], json!([]));
        let tree = run(3);
        assert_eq!(
            tree["upstream"][0]["children"][0]["children"][0]["name"],
            "in"
        );
        let branches = &tree["downstream"][0]["children"][0]["children"];
        assert_eq!(branches[0]["children"][0]["bit"], 2);
        assert_eq!(branches[0]["children"][0]["reference"], true);
        assert_eq!(branches[1]["children"][0]["children"][0]["name"], "out");
    }
}
