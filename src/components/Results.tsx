import { RtlImport } from "./RtlImport";
import { EdaJobStatus, useEdaJob } from "./EdaJob";
import { useEffect, useId, useState } from "react";
import {
  CheckCircle2,
  AlertCircle,
  Play,
  GitCompareArrows,
} from "lucide-react";
import { rpc } from "../store";
import { translation } from "../i18n";
import type { Snapshot } from "../types";
import { Hint, IconButton } from "./ui";
import { VerificationReport } from "./VerificationReport";
import { Simulation } from "./Simulation";
import { Netlist } from "./Netlist";
import { PatchDiff, type PatchPreview } from "./PatchDiff";

type FormalResult = {
  revision: number;
  status: "proved" | "counterexample" | "inconclusive";
  width: number;
  counterexample: Record<string, string> | null;
  artifact_directory: string;
  error: string | null;
  log: string;
};

type RtlResult = {
  backend: "icarus" | "verilator";
  revision: number;
  total: number;
  rtl_passed: number;
  contract_passed: number;
  success: boolean;
  stage: string;
  error?: string;
  log: string;
  failures: string[];
  rtl_failures?: string[];
  artifact_directory: string;
};
function RevisionComparison({
  revision,
  t,
}: {
  revision: number;
  t: ReturnType<typeof translation>;
}) {
  type Catalog = {
    revision: number;
    snapshots: { revision: number; label: string | null }[];
  };
  const comparisonId = useId();
  const [catalog, setCatalog] = useState<Catalog>();
  const [from, setFrom] = useState<number>();
  const [to, setTo] = useState(revision);
  const [preview, setPreview] = useState<PatchPreview>();
  const [message, setMessage] = useState("");
  const [loading, setLoading] = useState(false);
  useEffect(() => {
    let mounted = true;
    void rpc<Catalog>("revision.list_snapshots")
      .then((result) => {
        if (!mounted || result.revision !== revision) return;
        setCatalog(result);
        setFrom(result.snapshots[1]?.revision);
      })
      .catch((error) => {
        if (mounted) setMessage(String(error));
      });
    return () => {
      mounted = false;
    };
  }, [revision]);
  async function compare() {
    if (from === undefined) return;
    setLoading(true);
    setMessage("");
    setPreview(undefined);
    try {
      const result = await rpc<
        ({ available: true } & PatchPreview) | { available: false }
      >("revision.diff", {
        compact: true,
        expected_revision: revision,
        from_revision: from,
        to_revision: to,
      });
      if (result.available) setPreview(result);
      else setMessage(t("revisionSnapshotUnavailable"));
    } catch (error) {
      setMessage(String(error));
    } finally {
      setLoading(false);
    }
  }
  return (
    <section className="revision-comparison">
      {catalog && catalog.snapshots.length > 1 && (
        <div className="revision-comparison-controls">
          {(
            [
              ["revisionFrom", from, setFrom],
              ["revisionTo", to, setTo],
            ] as const
          ).map(([label, selected, set]) => (
            <div key={label}>
              <label htmlFor={`${comparisonId}-${label}`}>{t(label)}</label>
              <select
                id={`${comparisonId}-${label}`}
                value={selected}
                disabled={loading}
                onChange={(event) => {
                  set(Number(event.currentTarget.value));
                  setPreview(undefined);
                  setMessage("");
                }}
              >
                {catalog.snapshots.map(({ revision, label }) => (
                  <option key={revision} value={revision}>
                    r{String(revision).padStart(3, "0")}
                    {label ? ` · ${label}` : ""}
                  </option>
                ))}
              </select>
            </div>
          ))}
          <button
            type="button"
            disabled={loading || from === undefined || from === to}
            onClick={() => void compare()}
          >
            <GitCompareArrows size={14} />
            {t("compareRevisions")}
          </button>
        </div>
      )}
      {catalog?.snapshots.length === 1 && (
        <p>{t("revisionSnapshotUnavailable")}</p>
      )}
      {message && <p role="status">{message}</p>}
      {preview && <PatchDiff preview={preview} t={t} />}
    </section>
  );
}
export function Results({
  snapshot,
  busy,
}: {
  snapshot: Snapshot;
  busy: boolean;
}) {
  const t = translation(snapshot.locale);
  const [tab, setTab] = useState<
    "verification" | "history" | "tools" | "simulation"
  >("verification");
  const [tools, setTools] = useState<{ name: string; installed: boolean }[]>(
    [],
  );
  const [formal, setFormal] = useState<FormalResult | null>(null);
  const [rtl, setRtl] = useState<RtlResult | null>(null);
  const [synthesis, setSynthesis] = useState<{
    id: string;
    log: string;
    success: boolean;
  } | null>(null);
  const tabsId = useId();
  const panelProps = {
    role: "tabpanel",
    id: `${tabsId}-${tab}-panel`,
    "aria-labelledby": `${tabsId}-${tab}`,
    tabIndex: 0,
  };
  const job = useEdaJob();
  useEffect(() => {
    if (tab === "tools")
      void rpc<typeof tools>("tools.status")
        .then(setTools)
        .catch(() => setTools([]));
  }, [tab]);
  return (
    <div className="results-content">
      <div className="result-tabs" role="tablist" aria-label={t("results")}>
        {(["verification", "history", "simulation", "tools"] as const).map(
          (x, index, tabs) => (
            <button
              role="tab"
              id={`${tabsId}-${x}`}
              aria-controls={tab === x ? `${tabsId}-${x}-panel` : undefined}
              aria-selected={tab === x}
              tabIndex={tab === x ? 0 : -1}
              onKeyDown={(event) => {
                const next = {
                  ArrowRight: (index + 1) % tabs.length,
                  ArrowLeft: (index + tabs.length - 1) % tabs.length,
                  Home: 0,
                  End: tabs.length - 1,
                }[event.key];
                if (next === undefined) return;
                event.preventDefault();
                setTab(tabs[next]);
                document.getElementById(`${tabsId}-${tabs[next]}`)?.focus();
              }}
              key={x}
              onClick={() => setTab(x)}
            >
              {t(x)}
              {x === "verification" && snapshot.diagnostics.length ? (
                <span className="tab-count">{snapshot.diagnostics.length}</span>
              ) : null}
            </button>
          ),
        )}
      </div>
      {tab === "verification" && (
        <div {...panelProps}>
          <VerificationReport snapshot={snapshot} busy={busy} />
        </div>
      )}
      {tab === "history" ? (
        <div {...panelProps} className="history-list">
          {snapshot.revision > 0 && (
            <RevisionComparison
              key={snapshot.revision}
              revision={snapshot.revision}
              t={t}
            />
          )}
          {snapshot.history.length ? (
            [...snapshot.history].reverse().map((h) => (
              <div key={h.revision}>
                <code>r{String(h.revision).padStart(3, "0")}</code>
                <span>{h.label}</span>
                <small>{h.actor}</small>
              </div>
            ))
          ) : (
            <p className="muted">{t("noHistory")}</p>
          )}
        </div>
      ) : null}
      {tab === "tools" ? (
        <div {...panelProps} className="tool-list">
          <EdaJobStatus state={job} locale={snapshot.locale} />
          <RtlImport
            key={snapshot.revision}
            revision={snapshot.revision}
            t={t}
          />
          {tools.map((tool) => (
            <div key={tool.name}>
              <span
                className={`status-dot ${tool.installed ? "" : "unavailable"}`}
              />
              <code>{tool.name}</code>
              <span>{t(tool.installed ? "installed" : "missing")}</span>
              {["iverilog", "verilator"].includes(tool.name) ? (
                <IconButton
                  label={`${tool.name} · ${t("verifyRtl")}`}
                  icon={Play}
                  disabled={
                    !tool.installed ||
                    (tool.name === "iverilog" &&
                      !tools.some(
                        (entry) => entry.name === "vvp" && entry.installed,
                      )) ||
                    busy ||
                    job.busy
                  }
                  onClick={() => {
                    void job
                      .run<RtlResult>("verify.rtl", {
                        expected_revision: snapshot.revision,
                        engine:
                          tool.name === "verilator" ? "verilator" : "icarus",
                      })
                      .then((result) => {
                        if (result) setRtl(result);
                      });
                  }}
                />
              ) : null}
              {tool.name === "yosys" && (
                <IconButton
                  label={t("proveAlu")}
                  icon={CheckCircle2}
                  disabled={!tool.installed || busy || job.busy}
                  onClick={async () => {
                    const result = await job.run<FormalResult>(
                      "verify.formal",
                      {
                        expected_revision: snapshot.revision,
                      },
                    );
                    if (result) setFormal(result);
                  }}
                />
              )}
              {tool.name === "yosys" ? (
                <button
                  className="text-button"
                  disabled={!tool.installed || busy || job.busy}
                  onClick={async () => {
                    await job.run<{ log: string; success: boolean }>(
                      "synthesis.run",
                      { expected_revision: snapshot.revision },
                      (result, id) => setSynthesis({ id, ...result }),
                    );
                  }}
                >
                  {t("synthesize")}
                </button>
              ) : null}
            </div>
          ))}
          {formal && (
            <div className="rtl-test-result" role="status">
              <div className="rtl-test-summary">
                <strong>
                  {t(
                    formal.status === "proved"
                      ? "proved"
                      : formal.status === "counterexample"
                        ? "counterexample"
                        : "inconclusive",
                  )}
                </strong>
                <code>Yosys SAT · r{formal.revision}</code>
                {formal.revision !== snapshot.revision && (
                  <span className="stale">{t("stale")}</span>
                )}
                <Hint text={t("formalInfo")} />
              </div>
              <span>ALU · {formal.width} bit</span>
              {formal.counterexample && (
                <pre>
                  {Object.entries(formal.counterexample)
                    .map(([name, value]) => `${name} = ${value}`)
                    .join("\n")}
                </pre>
              )}
              <details>
                <summary>{t("details")}</summary>
                <code className="recovery-path">
                  {formal.artifact_directory}
                </code>
                <pre>
                  {[formal.error, formal.log].filter(Boolean).join("\n")}
                </pre>
              </details>
            </div>
          )}
          {rtl && (
            <div className="rtl-test-result" role="status">
              <div className="rtl-test-summary">
                {rtl.success ? (
                  <CheckCircle2 size={16} />
                ) : (
                  <AlertCircle size={16} />
                )}
                <strong>{t(rtl.success ? "passed" : "failed")}</strong>
                <code>
                  {rtl.backend === "verilator" ? "Verilator" : "Icarus"} · r
                  {rtl.revision}
                </code>
                {rtl.revision !== snapshot.revision && (
                  <span className="stale">{t("stale")}</span>
                )}
                <Hint text={t("rtlInfo")} />
              </div>
              <span>
                {t("rtlMatch")} {rtl.rtl_passed}/{rtl.total} ·{" "}
                {t("rtlContract")} {rtl.contract_passed}/{rtl.total}
              </span>
              <details>
                <summary>{t("details")}</summary>
                <code className="recovery-path">{rtl.artifact_directory}</code>
                <pre>
                  {[
                    rtl.error,
                    ...rtl.failures,
                    ...(rtl.rtl_failures ?? []),
                    rtl.log,
                  ]
                    .filter(Boolean)
                    .join("\n")}
                </pre>
              </details>
            </div>
          )}
          {synthesis?.success && (
            <Netlist key={synthesis.id} jobId={synthesis.id} t={t} />
          )}
          {synthesis?.log && <pre>{synthesis.log}</pre>}
        </div>
      ) : null}
      {tab === "simulation" ? (
        <div {...panelProps}>
          <Simulation snapshot={snapshot} busy={busy} />
        </div>
      ) : null}
    </div>
  );
}
