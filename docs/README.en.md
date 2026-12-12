# Logic Architecture Studio

Use [Design AI](MODELS.md) for model-generated circuit proposals or connect Codex and Google Antigravity through [MCP](MCP.md#codex-and-google-antigravity).

A working Tauri 2 / Rust EDA foundation with a shared command service for the GUI and a stdio MCP bridge. UI languages: English, Japanese, Simplified Chinese.

Run `npm ci`, then `npm run desktop`. For browser development, run `npm run core` and `npm run dev` in separate terminals. Use `LAS_WORKSPACE` to select the directory. macOS is the current development target; IPC uses Unix sockets.

Implemented: 1–64-bit signed and unsigned combinational and sequential circuits, nested parameterized modules, reviewed edits to LAS-generated Verilog, atomic patches, revision checks, persistent Undo/Redo, Verilog generation, signal evaluation, 320-vector independent ALU tests, isolated candidate comparisons, docking/floating panel code, and UNGE-based rich nodes/native GPU rendering. The desktop main editor uses Rust-owned native GPU rendering and gestures, with dockable/floating WebView panels; browser development retains SVG. Large frame buffers never cross the JavaScript bridge.

The default ALU contract is `op=0: ADD`, `1: AND`, `2/3: XOR`. The built-in experiment intentionally mutates ADD→SUB and XOR→OR to demonstrate rejection of incorrect candidates. This is behavioral testing, not formal verification or measured architecture optimization.

Yosys synthesis exposes netlist connections and logic depth. Cell area, timing and power analysis, OpenROAD integration and FPGA programming are planned. Design AI uses an internal MCP client to compare proposals within a request and time budget. External clients can use stdio or authenticated local Streamable HTTP.

See [roadmap](../ROADMAP.md), [architecture](ARCHITECTURE.md), [MCP setup](MCP.md), and [UNGE attribution](../THIRD_PARTY_NOTICES.md). Run `npm run check` for the web build, Rust formatting, workspace tests, WebView replay of Rust deltas and Clippy. GPU and socket integration tests are explicitly marked ignored and can be selected with `-- --ignored`.

Native and WebView sync transfer changed entities. Position commits append/fsync `.logic/workspace.wal`, periodically compacting into `.logic/workspace.json`. Restart replays moves and Undo/Redo; filesystem backups need both files. Use application export for the current circuit. See [2,000-node live measurements](NATIVE-PERFORMANCE.md).

Current/history/candidate circuits share immutable Arc snapshots; checkpoints use buffered output with checked flush and fsync. See [140 sequential moves and checkpoint measurements](HISTORY-PERFORMANCE.md).

Indexed moves copy/compare changed 32-entity blocks and retain unchanged circuit data; stale post-commit frames are suppressed. See [normal move latency](SPARSE-MOVE-PERFORMANCE.md).

Startup recovery previews valid current/previous checkpoints or resets only damaged panel layout. Original files are archived before explicit restoration; circuit restore excludes later journal moves, while layout reset preserves them. See [recovery behavior and verification](RECOVERY.md).

The macOS folder button opens another workspace and remembers the selection. Missing remembered folders open a selection screen rather than creating replacement data. See [workspace selection](WORKSPACES.md).

Generated RTL can be tested in Icarus or Verilator against Rust and an independent vector contract, from Toolchain or MCP `verify.rtl`. See [RTL verification](RTL-VERIFICATION.md).

## Sample cursor and VCD

Select a table row or waveform cursor to annotate all native canvas nodes and wires. Decimal/hex display and post-edge register Q/settled D share a Rust-owned cursor across docked and floating panels. Saving a changed stimulus table clears canvas annotations for the previous run. Rerun to select samples, trace fan-in or export VCD. Rust uses signed and unsigned two-state values and synthetic 1 ns samples. External simulators preserve their own VCD event timing. Out-of-range inputs and width-mismatched connections are rejected; arithmetic wrap is explicit in the inspector. See [semantics and validation](RTL-VERIFICATION.md#sample-cursor-and-vcd).

Use Shift/⌘/Ctrl-click to add/remove nodes from the selection, or left-drag empty canvas space to box-select (up to 512 nodes). Drag a selected node to move the group; one Undo restores the entire move. Right/middle-drag pans the canvas. Port labels use 24 world units, twice the previous native size.

Nodes move freely by default. Hold Option/Alt when starting the drag to snap the grabbed node’s top-left to the visible dots (24 world units, 120 in overview). Group moves preserve relative positions. Clicking alone does not snap; a snapped drag that leaves the node in place creates no Undo entry.

## Preferences

Open the separate Preferences window with the toolbar gear. The Appearance tab on the left contains language (English, Japanese, Simplified Chinese) and colors for each node kind. Choose a color or enter `#RRGGBB`, then Apply. Individual/all-color reset and Discard changes are available.

Preferences are saved in the current workspace and restored on restart. Colors update nodes, ports, outgoing wires, overview symbols, library and inspector without changing the circuit revision or Undo history.

## Reusable modules

Select processing nodes and use **Create module from selection**. Shift/⌘/Ctrl-click also works in the hierarchy list. For a custom HDL identifier, enter a module name in the library and use its adjacent group button. Boundary ports are inferred with their width and signedness; top-level Input/Output nodes stay outside.

Click a module in the library to place an independent instance. Group instances together with other nodes to build nested modules. Inspect the recursive tree in the inspector, or use **Expand module into nodes** to edit one instance without changing its definition or other instances; regroup under a new name afterward. Undo/Redo and restart persistence include the library and nested structure.

Verilog export preserves reachable module definitions and named instances. Full-node simulation comparisons use the elaborated circuit. Limits: 64 definitions, 16 ports per side, 16 nesting levels, 2,000 expanded nodes / 8,000 edges. See [module semantics and QA](MODULES.md).

## Two-bit ripple counter

Import the [circuit JSON](../examples/ripple-counter-2bit.json), then load the [stimulus CSV](../examples/ripple-counter-2bit-stimuli.csv) from **Results → Evaluate → Stimulus table**. Run it with Rust or Icarus Verilog. Each flip-flop feeds its Q̅ back to D, and the low bit's Q̅ clocks the high bit. The count wraps `00 → 01 → 10 → 11 → 00`. Rows 11 and 13 assert preset and clear with CLK held low, and rows 12 and 14 check that the new value holds after release.
