import type { translation } from "../i18n";
import type { TraceRow, TraceTarget } from "./NetlistTrace";

type Flow = "incoming" | "outgoing" | "both" | "unknown";
type Branch = {
  key: string;
  label: string;
  pin: string;
  flow: Flow;
  target?: TraceTarget;
};

function branches(target: TraceTarget, rows: TraceRow[]): Branch[] {
  return rows.map((row) => {
    const isNet = target.target === "net";
    const pin = `${row.pin}[${row.index}]`;
    const direction = row.direction;
    const input = direction === "input";
    // A module input drives its internal net and a module output receives it.
    const incoming = isNet ? input === (row.target === "port") : input;
    const flow =
      direction === "inout"
        ? "both"
        : direction === "input" || direction === "output"
          ? incoming
            ? "incoming"
            : "outgoing"
          : "unknown";
    return {
      key: JSON.stringify([row.target, row.name, pin]),
      label: isNet
        ? (row.name ?? pin)
        : typeof row.bit === "number"
          ? [row.net, `#${row.bit}`].filter(Boolean).join(" · ")
          : String(row.bit ?? "—"),
      pin:
        isNet && row.target === "port" && row.name === row.pin
          ? `[${row.index}]`
          : pin,
      flow,
      target: isNet
        ? row.target && row.name
          ? { target: row.target, name: row.name }
          : undefined
        : typeof row.bit === "number"
          ? { target: "net", bit: row.bit }
          : undefined,
    };
  });
}

export function NetlistDiagram({
  target,
  title,
  kind,
  rows,
  follow,
  t,
}: {
  target: TraceTarget;
  title: string;
  kind?: string;
  rows: TraceRow[];
  follow: (target: TraceTarget) => void;
  t: ReturnType<typeof translation>;
}) {
  const links = branches(target, rows);
  const left = links.filter((branch) => branch.flow === "incoming");
  const right = links.filter((branch) => branch.flow !== "incoming");
  const renderBranch = ({ key, label, pin, flow, target }: Branch) => {
    const content = (
      <>
        <code>{label}</code>
        <span>{pin}</span>
      </>
    );
    return (
      <li key={key} className={`netlist-diagram-branch ${flow}`}>
        {target ? (
          <button
            type="button"
            title={`${label} · ${pin}`}
            onClick={() => follow(target)}
          >
            {content}
          </button>
        ) : (
          <div title={`${label} · ${pin}`}>{content}</div>
        )}
      </li>
    );
  };

  return (
    <div
      className="netlist-diagram-scroll"
      tabIndex={0}
      role="region"
      aria-label={t("netlistDiagram")}
    >
      <div className="netlist-diagram">
        <ul className="netlist-diagram-branches left">
          {left.map(renderBranch)}
        </ul>
        <div
          className={`netlist-diagram-center ${target.target === "net" ? "net" : ""}`}
          title={title}
        >
          <span>
            {t(
              target.target === "net"
                ? "netlistNet"
                : target.target === "cell"
                  ? "netlistCells"
                  : "ports",
            )}
          </span>
          <code>{title}</code>
          {kind && <code>{kind}</code>}
        </div>
        <ul className="netlist-diagram-branches right">
          {right.map(renderBranch)}
        </ul>
      </div>
    </div>
  );
}
