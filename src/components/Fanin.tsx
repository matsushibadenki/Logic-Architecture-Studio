import { useEffect, useState } from "react";
import { ArrowLeft, Scan, StepBack, Waypoints } from "lucide-react";
import { action, rpc } from "../store";
import { translation } from "../i18n";
import type { Snapshot } from "../types";
import { IconButton } from "./ui";

import {
  simulate,
  type TracePoint as Point,
  type FaninHighlight,
  type FaninMode,
} from "../simulation";
type Row = {
  id: string;
  name: string;
  value: string;
  previous: string | null;
  delta: string | null;
  origin: Point | null;
  mux_choice: { selector: number; port: string } | null;
  reset: boolean;
};

export function Fanin({
  snapshot,
  traceId,
  signal,
  index,
  radix,
  highlight,
  mode,
  busy,
}: {
  snapshot: Snapshot;
  traceId: string;
  signal: string;
  index: number;
  radix: number;
  highlight?: FaninHighlight;
  mode: FaninMode;
  busy: boolean;
}) {
  const t = translation(snapshot.locale);
  const [history, setHistory] = useState<Point[]>([
    { node: signal, index, pre: false },
  ]);
  const point = history[history.length - 1];
  const [rows, setRows] = useState<Row[]>([]);
  const [error, setError] = useState("");
  const [page, setPage] = useState(0);

  useEffect(() => {
    let active = true;
    setRows([]);
    setPage(0);
    setError("");
    void rpc<{ rows: Row[] }>("simulation.fanin", {
      expected_revision: snapshot.revision,
      trace_id: traceId,
      ...point,
    })
      .then((result) => {
        if (active) setRows(result.rows);
      })
      .catch((reason) => {
        if (active) setError(String(reason));
      });
    return () => {
      active = false;
    };
  }, [traceId, point, radix, mode, snapshot.revision]);

  const visible = new Set(snapshot.document.nodes.map((n) => n.id));
  const ids = rows.map((row) => row.id).filter((id) => visible.has(id));
  const active =
    highlight?.node === point.node &&
    highlight.index === point.index &&
    highlight.pre === point.pre &&
    (highlight.via ?? null) === (point.via ?? null);
  const mark = (target: Point | null) =>
    simulate("simulation.highlight_fanin", {
      expected_revision: snapshot.revision,
      trace_id: traceId,
      cursor_index: index,
      ...(target ?? { node: null }),
    });
  async function navigate(next: Point[]) {
    if (active && !(await mark(next[next.length - 1]))) return;
    setHistory(next);
  }
  return (
    <section className="fanin">
      <div className="trace-toolbar">
        {history.length > 1 && (
          <IconButton
            icon={ArrowLeft}
            label={t("netlistTraceBack")}
            onClick={() => void navigate(history.slice(0, -1))}
          />
        )}
        <strong>
          {t("faninSignal")} · {rows[0]?.name ?? point.node}
        </strong>
        <span>
          {t("sample")} {point.index + 1}
          {point.pre && ` · ${t("faninPre")}`}
        </span>
        <select aria-label={t("faninMode")} title={t("faninMode")} value={mode} disabled={busy}
          onChange={(event) => void simulate("simulation.set_fanin_mode", {
            expected_revision: snapshot.revision, trace_id: traceId, cursor_index: index, mode: event.target.value,
          })}>
          <option value="structural">{t("faninAll")}</option>
          <option value="selected">{t("faninSelected")}</option>
        </select>
        <IconButton
          icon={Waypoints}
          label={t(active ? "faninClear" : "faninHighlight")}
          disabled={!rows.length}
          active={active}
          onClick={() => void mark(active ? null : point)}
        />
        <IconButton
          icon={Scan}
          label={t("faninSelect")}
          disabled={!ids.length || ids.length > 512}
          onClick={() =>
            void action("view.select_nodes", {
              expected_revision: snapshot.revision,
              ids,
            })
          }
        />
      </div>
      {error && <p role="alert">{error}</p>}
      {rows.length > 0 && (
        <div className="cycle-trace">
          <table>
            <thead>
              <tr>
                {(["name", "value", "faninPrevious", "faninMask"] as const).map(
                  (k) => (
                    <th key={k}>{t(k)}</th>
                  ),
                )}
              </tr>
            </thead>
            <tbody>
              {rows.slice(page * 32, (page + 1) * 32).map((row) => (
                <tr key={row.id}>
                  <th scope="row">
                    {row.name} {row.reset && "RST"}
                    {row.mux_choice && <code className="mux-choice">
                      sel={row.mux_choice.selector} → {row.mux_choice.port}
                    </code>}
                    {row.origin && (
                      <IconButton
                        icon={StepBack}
                        label={t("faninDriver")}
                        onClick={() => void navigate([...history, row.origin!])}
                      />
                    )}
                  </th>
                  <td>{row.value}</td>
                  <td>{row.previous ?? "—"}</td>
                  <td>{row.delta ?? "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {rows.length > 32 && (
            <div className="trace-toolbar">
              <button disabled={!page} onClick={() => setPage(page - 1)}>
                ‹
              </button>
              <output>
                {page + 1} / {Math.ceil(rows.length / 32)}
              </output>
              <button
                disabled={(page + 1) * 32 >= rows.length}
                onClick={() => setPage(page + 1)}
              >
                ›
              </button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
