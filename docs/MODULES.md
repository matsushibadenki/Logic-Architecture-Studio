# Reusable modules — semantics and verification

Implemented 2026-11-16. Rust owns the saved module library and graph. Native GPU rendering and WebView panels consume the same typed state and commands.

## Workflow

1. Select processing nodes in the canvas or hierarchy list. Modifier-click adds/removes selections.
2. Use the group icon. The library offers an optional HDL identifier field; the toolbar chooses a unique name automatically.
3. Click a definition in the module library to instantiate it again. Instance register state is independent.
4. Group existing instances with other nodes to create a larger module. The inspector tree reveals nested definitions.
5. Double-click a module to edit its shared definition. Double-click a child to enter it. Use the breadcrumbs to return to a parent or the top-level circuit. Desktop opens a module editor window. The inspector also has an Open module button for the selected module.
6. Expand a selected instance one level when you need to edit that copy separately. Regroup under a new definition name afterward.

Top-level input/output nodes remain outside a group so external signal names and saved stimulus columns stay valid. Incoming connections from the same external output share one input boundary. Outgoing signals and unused selected outputs become module outputs. Unconnected input ports are exposed for later wiring. Width and signedness belong to each port, including modules with heterogeneous outputs.

Definitions are stored as shared snapshots in `Document.modules`. Editing replaces one definition in a revision-checked transaction. All its instances use the replacement. Port names, order, widths and signedness are fixed during internal editing. A module node references a definition and caches its typed interface; validation requires that cache to match exactly. Edges use `source_port`, defaulting to `y` for legacy circuits. Group/place/expand are revision-checked atomic changes with Undo/Redo and durable persistence. Module changes are included in native and WebView deltas.

## Width parameter

Select a module instance and enter one of its existing port widths in **Default WIDTH** to enable the shared parameter. Node and operand widths equal to that default follow `WIDTH`. The MUX selector port keeps its fixed width. Concat output width is the sum of its operand widths. Start with inner definitions before enabling `WIDTH` on a wrapper. A child with the same default inherits its parent's value unless the child has an explicit override.

Set **Instance WIDTH** to 1–64 bits before wiring the instance. An empty field uses the inherited or default value. Rust checks both the connected ports and the specialized internal circuit, including constant values and slice bounds. A `set_module_width` patch operation can resize an instance together with adjacent nodes or wires in one atomic edit. The nested editor shows effective widths at the ports. The Inspector labels the shared definition width when it differs from the effective internal node width.

## Execution and boundaries

Verilog export preserves named instances, typed ports and nested connections. The exporter emits each referenced default definition once and each used width override as a concrete `las_width_<bits>_<definition>` module. Edit specialized logic through the shared schematic definition. Clock and synchronous reset pass through definitions that contain registers, including through nested instances. Simulation, stimulus execution and full-node external HDL comparisons elaborate the hierarchy into independently scoped primitive nodes. VCD/traces expose elaborated internal signals, and module ports display the selected sample on the canvas and in the Inspector.

Recursive references, invalid interfaces, multiple drivers, incompatible widths/signedness and flattened combinational cycles are rejected. Limits are 64 definitions, 16 inputs and 16 outputs per definition, 16 nested instances, 2,000 expanded nodes and 8,000 expanded connections. A grouping selection is limited to 512 processing nodes.

## Verification

- Hierarchical Verilog export was run with Icarus on a two-level signed pipeline. Both outputs matched Rust across all seven saved cycles, including reset and overflow. Yosys synthesis selected the exported top module and kept the nested definition in the JSON netlist.

- Core module tests: combinational equivalence before/after grouping, nesting and expansion; repeated definitions; JSON round trip; invalid/recursive definitions; stale revisions and Undo; signed sequential/reset equivalence; independent register values with distinct inputs; expansion of module output-to-input feedback.
- Service test `modules_persist_and_replay_in_native_delta`: exact native delta replay, Rust evaluation and workspace reopen.
- Renderer retained tests: multiple typed output anchors and labels, equivalence with fresh projection; all 13 retained tests pass, including obstacle routing and preview/commit behavior.
- Web synchronization: library delta replay and recursive sequential detection pass (9 tests pass; optional external delta fixture test remains skipped).
- Actual installed Icarus and Verilator: `nested_modules_preserve_signed_pipeline_in_both_simulators` passes signed negative inputs/expectations, register/reset behavior, all-node comparison against Rust, VCD generation and external trace installation.
- `npm run bundle` and `cargo clippy --workspace --all-targets --locked -- -D warnings` pass. Existing dependency `block` emits a future-compatibility notice.

### Live UI checks

macOS native app, isolated `/tmp/las-routing-work` workspace, 1440 × 900 window; WebView development UI at `http://127.0.0.1:1427/`, controlled through CUA. Browser plugin skill was unavailable; CUA's documented browser/Playwright API was used.

Verified: OR → `LogicCell`; group with NOT → `LogicAssembly`; place a second copy; expand it back into NOT plus `LogicCell`; Undo restores the instance; modifier-select both copies and group → `DualAssembly`. Restart restores all three definitions and the three-level structure. Native inspector disclosure rows show the nested OR. Native library name-field clipping found during QA was fixed and visually rechecked.

The two `DualAssembly` outputs were individually connected to XNOR inputs through keyboard-accessible WebView ports. Native rendering shows separate output anchors and distinct orthogonal routes. Browser errors/warnings were empty after reconnecting following the deliberate service restart. No framework error overlay was present. Native pointer-port automation did not establish a connection in this environment; named-port editing was verified through WebView controls and native projection tests instead.

![Native nested module, library, inspector and two output connections](images/modules-native.jpg)

This validates module workflows and their integration with the renderer. It does not establish large hierarchical-design performance, all-platform pointer behavior or multi-monitor panel behavior.
