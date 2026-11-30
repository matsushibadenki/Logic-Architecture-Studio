import { useEffect, useState } from "react";
import type { translation } from "../i18n";
import { rpc } from "../store";
import type { TraceTarget } from "./NetlistTrace";

export type PathSignal = { bit: number; label: string };

type RouteMode = "all" | "shortest" | "longest";
type RouteSignal = PathSignal & Record<Exclude<RouteMode, "all">, boolean>;

type SignalPath = {
  start: PathSignal;
  end: PathSignal;
  connected: boolean;
  shortest: number | null;
  longest: number | null;
  cells: { name: string; inputs: RouteSignal[]; outputs: RouteSignal[] }[];
};

export function NetlistPath({ jobId, module, start, end, follow, t }: {
  jobId: string;
  module: string;
  start: number;
  end: number;
  follow: (target: TraceTarget) => void;
  t: ReturnType<typeof translation>;
}) {
  const [data, setData] = useState<SignalPath>();
  const [error, setError] = useState("");
  const [mode, setMode] = useState<RouteMode>("all");

  useEffect(() => {
    let active = true;
    setData(undefined);
    setError("");
    void rpc<SignalPath>("synthesis.netlist", {
      id: jobId,
      path: { module, start, end },
    }).then((result) => {
      if (active) setData(result);
    }).catch((reason) => {
      if (active) setError(String(reason));
    });
    return () => { active = false; };
  }, [jobId, module, start, end]);

  const signals = (wires: PathSignal[]) => (
    <div className="netlist-path-signals">
      {wires.map(({ bit, label }) => (
        <button key={bit} onClick={() => follow({ target: "net", bit })} title={label}>
          <code>{label}</code>
        </button>
      ))}
    </div>
  );

  return (
    <section aria-label={t("netlistPathTitle")} className="netlist-path">
      {error && <p role="alert">{error}</p>}
      {!data && !error && <p role="status">{t("loading")}</p>}
      {data && (
        <>
          <div className="netlist-path-title">
            <code>{data.start.label}</code> → <code>{data.end.label}</code>
          </div>
          {!data.connected && <p role="status">{t("netlistPathEmpty")}</p>}
          {data.connected && (
            <>
              <div className="netlist-actions netlist-path-modes">
                <button aria-pressed={mode === "all"} onClick={() => setMode("all")}>
                  {t("netlistPathAll")}
                </button>
                {(["shortest", "longest"] as const).map((option) => (
                  <button key={option} aria-pressed={mode === option}
                    disabled={data[option] === null} onClick={() => setMode(option)}
                    title={data[option] === null ? t("netlistPathCycle") : t("netlistPathStageHelp")}>
                    {t(option === "shortest" ? "netlistPathShortest" : "netlistPathLongest")} · {data[option] ?? "—"}
                  </button>
                ))}
              </div>
              {data.longest === null && <p role="status">{t("netlistPathCycle")}</p>}
              <ul>
                {data.cells.map(({ name, inputs, outputs }) => {
                  const shownInputs = mode === "all" ? inputs : inputs.filter((signal) => signal[mode]);
                  const shownOutputs = mode === "all" ? outputs : outputs.filter((signal) => signal[mode]);
                  if (!shownInputs.length || !shownOutputs.length) return null;
                  return (
                    <li key={name}>
                      {signals(shownInputs)}
                      <button className="netlist-path-cell" title={name} onClick={() => follow({ target: "cell", name })}>
                        <code>{name}</code>
                      </button>
                      {signals(shownOutputs)}
                    </li>
                  );
                })}
              </ul>
            </>
          )}
        </>
      )}
    </section>
  );
}
