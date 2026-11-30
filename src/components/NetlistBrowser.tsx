import { useEffect, useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import type { translation } from "../i18n";
import { rpc } from "../store";
import { IconButton } from "./ui";
import { NetlistCritical } from "./NetlistCritical";
import { NetlistTrace, type TraceTarget } from "./NetlistTrace";

type Scope = "modules" | "ports" | "cells";
type Row = {
  name: string;
  ports?: number;
  cells?: number;
  direction?: string;
  width?: number;
  kind?: string;
};
type Listing = { rows: Row[]; total: number; offset: number; limit: number };

export function NetlistBrowser({
  jobId,
  t,
}: {
  jobId: string;
  t: ReturnType<typeof translation>;
}) {
  const [scope, setScope] = useState<Scope>("modules");
  const [module, setModule] = useState<string>();
  const [name, setName] = useState("");
  const [kind, setKind] = useState("");
  const [offset, setOffset] = useState(0);
  const [result, setResult] = useState<Listing>();
  const [error, setError] = useState("");
  const [trace, setTrace] = useState<TraceTarget[]>([]);
  const target = trace.at(-1);
  const [showCritical, setShowCritical] = useState(false);
  const [pathStart, setPathStart] = useState<{ bit: number; label: string }>();

  useEffect(() => {
    let active = true;
    setResult(undefined);
    setError("");
    const timer = setTimeout(() => {
      void rpc<Listing>("synthesis.netlist", {
        id: jobId,
        list: { scope, module, name, kind, offset },
      })
        .then((response) => {
          if (active) setResult(response);
        })
        .catch((reason) => {
          if (active) setError(String(reason));
        });
    }, 150);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [jobId, scope, module, name, kind, offset]);

  function show(next: Scope) {
    setScope(next);
    setName("");
    setKind("");
    setOffset(0);
  }

  function follow(next: TraceTarget) {
    setShowCritical(false);
    setTrace((history) => [...history, next]);
  }

  if (module && showCritical) {
    return <NetlistCritical jobId={jobId} module={module} follow={follow}
      back={() => setShowCritical(false)} t={t} />;
  }

  if (module && target) {
    return (
      <NetlistTrace
        key={trace.length}
        jobId={jobId}
        module={module}
        target={target}
        follow={follow}
        openCritical={() => setShowCritical(true)}
        pathStart={pathStart}
        setPathStart={setPathStart}
        back={() => setTrace((history) => history.slice(0, -1))}
        t={t}
      />
    );
  }

  return (
    <div className="netlist-browser">
      <div className="netlist-actions">
        <button
          aria-pressed={scope === "modules"}
          onClick={() => show("modules")}
        >
          {t("modules")}
        </button>
        <button
          aria-pressed={scope === "ports"}
          disabled={!module}
          onClick={() => show("ports")}
        >
          {t("ports")}
        </button>
        <button
          aria-pressed={scope === "cells"}
          disabled={!module}
          onClick={() => show("cells")}
        >
          {t("netlistCells")}
        </button>
        {scope !== "modules" && (
          <>
            <code>{module}</code>
            <button onClick={() => setShowCritical(true)}>{t("netlistCritical")}</button>
          </>
        )}
      </div>
      <div className="netlist-actions">
        <input
          type="search"
          aria-label={t("netlistNameFilter")}
          placeholder={t("netlistNameFilter")}
          value={name}
          onChange={(event) => {
            setName(event.target.value);
            setOffset(0);
          }}
        />
        {scope === "cells" && (
          <input
            type="search"
            aria-label={t("netlistKindFilter")}
            placeholder={t("netlistKindFilter")}
            value={kind}
            onChange={(event) => {
              setKind(event.target.value);
              setOffset(0);
            }}
          />
        )}
      </div>
      {error && <p role="alert">{error}</p>}
      {result && (
        <>
          <div className="netlist-actions">
            <IconButton
              icon={ChevronLeft}
              label={t("netlistPrevious")}
              disabled={result.offset === 0}
              onClick={() =>
                setOffset(Math.max(0, result.offset - result.limit))
              }
            />
            <IconButton
              icon={ChevronRight}
              label={t("netlistNext")}
              disabled={result.offset + result.limit >= result.total}
              onClick={() => setOffset(result.offset + result.limit)}
            />
            <output>
              {result.rows.length
                ? `${result.offset + 1}–${result.offset + result.rows.length} / ${result.total}`
                : t("netlistNoMatches")}
            </output>
          </div>
          {result.rows.length > 0 && (
            <div className="netlist-table-scroll">
              <table aria-label={t(scope === "cells" ? "netlistCells" : scope)}>
                <thead>
                  <tr>
                    <th scope="col">{t("name")}</th>
                    {scope === "modules" ? (
                      <>
                        <th scope="col">{t("ports")}</th>
                        <th scope="col">{t("netlistCells")}</th>
                      </>
                    ) : scope === "ports" ? (
                      <>
                        <th scope="col">{t("netlistDirection")}</th>
                        <th scope="col">{t("width")}</th>
                      </>
                    ) : (
                      <th scope="col">{t("netlistKindFilter")}</th>
                    )}
                  </tr>
                </thead>
                <tbody>
                  {result.rows.map((row) => (
                    <tr key={row.name}>
                      <td>
                        {scope === "modules" ? (
                          <button
                            onClick={() => {
                              if (row.name !== module) setPathStart(undefined);
                              setModule(row.name);
                              show("ports");
                            }}
                          >
                            <code>{row.name}</code>
                          </button>
                        ) : (
                          <button
                            onClick={() =>
                              follow({
                                target: scope === "cells" ? "cell" : "port",
                                name: row.name,
                              })
                            }
                          >
                            <code>{row.name}</code>
                          </button>
                        )}
                      </td>
                      {scope === "modules" ? (
                        <>
                          <td>{row.ports}</td>
                          <td>{row.cells}</td>
                        </>
                      ) : scope === "ports" ? (
                        <>
                          <td>
                            {row.direction === "input"
                              ? t("inputs")
                              : row.direction === "output"
                                ? t("outputs")
                                : row.direction}
                          </td>
                          <td>{row.width}</td>
                        </>
                      ) : (
                        <td>
                          <code>{row.kind}</code>
                        </td>
                      )}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </>
      )}
    </div>
  );
}
