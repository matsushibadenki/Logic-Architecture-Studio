import { useEffect, useState } from "react";
import { ArrowLeft } from "lucide-react";
import type { translation } from "../i18n";
import { rpc } from "../store";
import type { PathSignal } from "./NetlistPath";
import type { TraceTarget } from "./NetlistTrace";
import { IconButton } from "./ui";

type Boundary = {
  name: string;
  pin: string;
  index: number;
  target: "cell" | "port";
};

type Endpoint = { boundary: Boundary; signal: PathSignal };

type CriticalPath = { opaque: boolean } & (
  | { status: "empty" | "cycle" }
  | {
      status: "ready";
      depth: number;
      start: Endpoint;
      end: Endpoint;
      cells: { name: string; input: PathSignal; output: PathSignal }[];
    }
);

export function NetlistCritical({ jobId, module, follow, back, t }: {
  jobId: string;
  module: string;
  follow: (target: TraceTarget) => void;
  back: () => void;
  t: ReturnType<typeof translation>;
}) {
  const [data, setData] = useState<CriticalPath>();
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    void rpc<CriticalPath>("synthesis.netlist", { id: jobId, critical: { module } })
      .then((result) => { if (active) setData(result); })
      .catch((reason) => { if (active) setError(String(reason)); });
    return () => { active = false; };
  }, [jobId, module]);

  const signalButton = ({ bit, label }: PathSignal) => (
    <button title={label} onClick={() => follow({ target: "net", bit })}>
      <code>{label}</code>
    </button>
  );

  const boundaryButton = ({ boundary, signal }: Endpoint) => {
    const { target, name, pin, index } = boundary;
    const label = target === "port" ? `${name}[${index}]` : `${name} · ${pin}[${index}]`;
    return (
      <button title={`${label} · ${signal.label}`} onClick={() => follow({ target, name })}>
        <code>{label} · #{signal.bit}</code>
      </button>
    );
  };

  return (
    <section className="netlist-browser" aria-label={t("netlistCritical")}>
      <div className="netlist-actions">
        <IconButton icon={ArrowLeft} label={t("netlistTraceBack")} onClick={back} />
        <strong>{t("netlistCritical")}</strong>
        <code>{module}</code>
      </div>
      {error && <p role="alert">{error}</p>}
      {!data && !error && <p role="status">{t("loading")}</p>}
      {data?.opaque && <p role="status">{t("netlistCriticalOpaque")}</p>}
      {data?.status === "empty" && <p role="status">{t("netlistCriticalEmpty")}</p>}
      {data?.status === "cycle" && <p role="status">{t("netlistCriticalCycle")}</p>}
      {data?.status === "ready" && (
        <div className="netlist-path">
          <div className="netlist-actions netlist-path-title">
            <strong title={t("netlistPathStageHelp")}>{t("netlistCriticalDepth")} · {data.depth}</strong>
            {boundaryButton(data.start)} → {boundaryButton(data.end)}
          </div>
          <ul>
            {data.cells.map(({ name, input, output }) => (
              <li key={name}>
                <div className="netlist-path-signals">{signalButton(input)}</div>
                <button className="netlist-path-cell" title={name}
                  onClick={() => follow({ target: "cell", name })}><code>{name}</code></button>
                <div className="netlist-path-signals">{signalButton(output)}</div>
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
