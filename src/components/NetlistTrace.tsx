import { useEffect, useState } from "react";
import { ArrowLeft, ChevronLeft, ChevronRight } from "lucide-react";
import type { translation } from "../i18n";
import { rpc } from "../store";
import { IconButton } from "./ui";
import { NetlistDiagram } from "./NetlistDiagram";
import { NetlistPath, type PathSignal } from "./NetlistPath";
import { NetlistCone } from "./NetlistCone";

export type TraceTarget =
  { target: "cell" | "port"; name: string } | { target: "net"; bit: number };

export type TraceRow = {
  pin: string;
  index: number;
  direction: string | null;
  bit?: number | string;
  net?: string | null;
  target?: "cell" | "port";
  name?: string;
  kind?: string | null;
};
type TracePage = {
  rows: TraceRow[];
  offset: number;
  limit: number;
  total: number;
  label?: { net?: string; kind?: string };
};

export function NetlistTrace({
  jobId,
  module,
  target,
  follow,
  openCritical,
  pathStart,
  setPathStart,
  back,
  t,
}: {
  jobId: string;
  module: string;
  target: TraceTarget;
  follow: (target: TraceTarget) => void;
  back: () => void;
  openCritical: () => void;
  pathStart?: PathSignal;
  setPathStart: (signal?: PathSignal) => void;
  t: ReturnType<typeof translation>;
}) {
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<TracePage>();
  const [error, setError] = useState("");
  const isNet = target.target === "net";
  const [expanded, setExpanded] = useState(false);
  const [pathEnd, setPathEnd] = useState<number>();

  useEffect(() => {
    let active = true;
    setError("");
    setPage(undefined);
    void rpc<TracePage>("synthesis.netlist", {
      id: jobId,
      trace: { module, ...target, offset },
    })
      .then((value) => {
        if (active) setPage(value);
      })
      .catch((reason) => {
        if (active) setError(String(reason));
      });
    return () => {
      active = false;
    };
  }, [jobId, module, target, offset]);

  const wireName = (bit: number, alias?: string | null) =>
    alias ? `${alias} · #${bit}` : `#${bit}`;
  const title =
    target.target === "net"
      ? wireName(target.bit, page?.label?.net)
      : target.name;

  return (
    <div className="netlist-browser">
      <div className="netlist-actions">
        <IconButton
          icon={ArrowLeft}
          label={t("netlistTraceBack")}
          onClick={back}
        />
        <strong>{t(isNet ? "netlistEndpoints" : "netlistPins")}</strong>
        <code>{title}</code>
        {page?.label?.kind && <code>{page.label.kind}</code>}
        <button onClick={openCritical}>{t("netlistCritical")}</button>
        {isNet && (
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}
          >
            {t("netlistExpand")}
          </button>
        )}
        {target.target === "net" && (
          <>
            <button onClick={() => {
              setPathStart({ bit: target.bit, label: title });
              setPathEnd(undefined);
            }}>{t("netlistPathStart")}</button>
            {pathStart && (
              <button disabled={pathStart.bit === target.bit}
                aria-pressed={pathEnd === target.bit}
                onClick={() => setPathEnd(pathEnd === target.bit ? undefined : target.bit)}>
                {t("netlistPathEnd")}
              </button>
            )}
          </>
        )}
        {pathStart && (
          <button title={t("netlistPathClear")} aria-label={`${t("netlistPathClear")} · ${pathStart.label}`}
            onClick={() => { setPathStart(undefined); setPathEnd(undefined); }}>
            <code>{pathStart.label}</code> ×
          </button>
        )}
      </div>
      {pathStart && pathEnd !== undefined && (
        <NetlistPath jobId={jobId} module={module} start={pathStart.bit} end={pathEnd} follow={follow} t={t} />
      )}
      {error && <p role="alert">{error}</p>}
      {pathEnd === undefined && expanded && target.target === "net" && (
        <NetlistCone jobId={jobId} module={module} bit={target.bit} t={t} />
      )}
      {pathEnd === undefined && page && (
        <>
          <div className="netlist-actions">
            <IconButton
              icon={ChevronLeft}
              label={t("netlistPrevious")}
              disabled={page.offset === 0}
              onClick={() => setOffset(Math.max(0, page.offset - page.limit))}
            />
            <IconButton
              icon={ChevronRight}
              label={t("netlistNext")}
              disabled={page.offset + page.limit >= page.total}
              onClick={() => setOffset(page.offset + page.limit)}
            />
            <output>
              {page.rows.length
                ? `${page.offset + 1}–${page.offset + page.rows.length} / ${page.total}`
                : t("netlistNoMatches")}
            </output>
          </div>
          {page.rows.length > 0 && (
            <NetlistDiagram
              target={target}
              title={title}
              kind={page.label?.kind}
              rows={page.rows}
              follow={follow}
              t={t}
            />
          )}
          <details>
            <summary>{t("netlistTraceTable")}</summary>
            <div className="netlist-table-scroll">
              <table aria-label={t(isNet ? "netlistEndpoints" : "netlistPins")}>
                <thead>
                  <tr>
                    {isNet && <th scope="col">{t("name")}</th>}
                    <th scope="col">{t("netlistPins")}</th>
                    <th scope="col">{t("netlistDirection")}</th>
                    <th scope="col">
                      {t(isNet ? "netlistEndpointType" : "netlistNet")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {page.rows.map((row) => {
                    const bit = row.bit;
                    const endpoint =
                      row.target && row.name
                        ? { target: row.target, name: row.name }
                        : null;
                    return (
                      <tr
                        key={JSON.stringify([
                          row.target,
                          row.name,
                          row.pin,
                          row.index,
                        ])}
                      >
                        {isNet && (
                          <td>
                            {endpoint && (
                              <button onClick={() => follow(endpoint)}>
                                <code>{row.name}</code>
                              </button>
                            )}
                          </td>
                        )}
                        <td>
                          <code>
                            {row.pin}[{row.index}]
                          </code>
                        </td>
                        <td>
                          {row.direction === "input"
                            ? t("inputs")
                            : row.direction === "output"
                              ? t("outputs")
                              : (row.direction ?? "—")}
                        </td>
                        <td>
                          {isNet ? (
                            row.target === "port" ? (
                              t("ports")
                            ) : (
                              <code>{row.kind}</code>
                            )
                          ) : typeof bit === "number" ? (
                            <button
                              onClick={() => follow({ target: "net", bit })}
                            >
                              <code>{wireName(bit, row.net)}</code>
                            </button>
                          ) : (
                            <code>{bit}</code>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </details>
        </>
      )}
    </div>
  );
}
