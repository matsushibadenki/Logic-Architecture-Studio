import { useEffect, useSyncExternalStore } from "react";
import { action, rpc } from "./store";
import type { Kind, Node, Snapshot } from "./types";
export type CycleInput = { reset: boolean; inputs: Record<string, string> };
export type CycleSample = {
  reset: boolean;
  outputs: Record<string, string>;
  registers: Record<string, string>;
};
export type FaninMode = "structural" | "selected";
export type TracePoint = {
  node: string;
  index: number;
  pre: boolean;
  via?: string | null;
};
type TraceScope = {
  definition: string | null;
  display_path: string;
  edges: string[];
  values: Record<string, string>;
  masks: Record<string, string>;
};
export type FaninHighlight = TracePoint & {
  scopes: Record<string, TraceScope>;
};
type ModulePortValues = {
  inputs: Record<string, string>;
  outputs: Record<string, string>;
};
export type Simulation = {
  id: string;
  revision: number;
  selected: number;
  radix: 10 | 16;
  fanin_mode: FaninMode;
  testbench_version: number | null;
  external?: {
    engine: "icarus" | "verilator";
    total: number;
    passed: number;
    success: boolean;
    artifact_directory: string;
    failures: {
      cycle: number;
      signal: string;
      expected: string;
      actual: string;
    }[];
  } | null;
  checks: {
    total: number;
    passed: number;
    failures: {
      cycle: number;
      signal: string;
      expected: string;
      actual: string;
    }[];
  } | null;
  cycles: CycleInput[];
  samples: CycleSample[];
  signals: {
    id: string;
    name: string;
    kind: Kind;
    width: number;
    signed?: boolean;
  }[];
  annotation: {
    highlight?: FaninHighlight;
    revision: number;
    values: Record<string, string>;
    register_d: Record<string, string>;
    module_ports?: Record<string, ModulePortValues>;
    register_ports?: Record<string, ModulePortValues>;
    register_scopes?: Record<string, Record<string, ModulePortValues>>;
    module_scopes?: Record<
      string,
      { boundary: Record<string, string>; ports?: ModulePortValues }
    >;
  } | null;
};
type Response = {
  changed: boolean;
  cursor: string;
  session?: Simulation | null;
};
let simulation: Simulation | null = null;
let cursor: string | null = null;
const listeners = new Set<() => void>();
let polling = false;
let pending = false;
let requestEpoch = 0;
function accept(result: Response) {
  if (!result.changed) return;
  cursor = result.cursor;
  simulation = result.session ?? null;
  listeners.forEach((listener) => listener());
}
async function refreshSimulation() {
  if (polling || pending) return;
  polling = true;
  try {
    const epoch = requestEpoch;
    const response = await rpc<Response>("simulation.state", { cursor });
    // A newer explicit selection must not be overwritten by an older poll.
    if (!pending && epoch === requestEpoch) accept(response);
  } catch {
    /* Connection status is owned by the main store. */
  } finally {
    polling = false;
  }
}
export async function simulate(method: string, args: Record<string, unknown>) {
  if (pending) return;
  pending = true;
  requestEpoch += 1;
  try {
    const result = await action<Response>(method, args);
    if (result) accept(result);
    return result?.session;
  } finally {
    pending = false;
  }
}
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
export function useSimulation(enabled = true) {
  const trace = useSyncExternalStore(subscribe, () =>
    enabled ? simulation : null,
  );
  useEffect(() => {
    if (!enabled) return;
    void refreshSimulation();
    const timer = setInterval(() => void refreshSimulation(), 800);
    return () => clearInterval(timer);
  }, [enabled]);
  return trace;
}
export function currentModuleAnnotation(
  trace: Simulation | null,
  snapshot: Snapshot,
) {
  if (
    trace?.revision !== snapshot.revision ||
    (trace.testbench_version != null &&
      trace.testbench_version !== snapshot.testbench?.version)
  )
    return undefined;
  return trace.annotation ?? undefined;
}

export function portSample(
  annotation: ReturnType<typeof currentModuleAnnotation>,
  scope: string | undefined,
  node: Node,
  port: string,
  output: boolean,
): string | undefined {
  if (!annotation || scope === undefined) return undefined;
  if (node.kind === "register") {
    const values = scope
      ? annotation.register_scopes?.[scope]?.[node.id]
      : annotation.register_ports?.[node.id];
    return values?.[output ? "outputs" : "inputs"][port];
  }
  if (node.kind === "module") {
    const values = scope
      ? annotation.module_scopes?.[`${scope}/${node.id}`]?.ports
      : annotation.module_ports?.[node.id];
    return values?.[output ? "outputs" : "inputs"][port];
  }
  return scope && (node.kind === "input" || node.kind === "output")
    ? annotation.module_scopes?.[scope]?.boundary[node.id]
    : undefined;
}

export function sampleValue(
  trace: Simulation,
  index: number,
  signal: Simulation["signals"][number],
) {
  if (signal.kind === "input") return trace.cycles[index].inputs[signal.name];
  return (
    signal.kind === "register"
      ? trace.samples[index].registers
      : trace.samples[index].outputs
  )[signal.name];
}
export { formatValue } from "./values";
