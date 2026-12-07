import {
  Cable,
  Check,
  FlaskConical,
  GitBranch,
  ListPlus,
  Send,
  SquareActivity,
} from "lucide-react";
import {
  ComparedValues,
  ProposalReport,
  type CheckResult,
} from "./ProposalReport";
import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { translation } from "../i18n";
import { native, rpc, refresh, useStudio } from "../store";
import { PatchDiff, type PatchPreview } from "./PatchDiff";
import {
  GeneratedRegression,
  type RegressionSearch,
} from "./GeneratedRegression";
import type { Operation, Stimulus } from "../types";
import { Hint } from "./ui";

type Provider = "open_ai" | "gemini" | "local";
type Proposal = {
  patch: Record<string, unknown> & {
    expected_revision: number;
    operations: Operation[];
  };
  preview: PatchPreview;
};

type Comparison = {
  revision: number;
  testbench_version: number;
  baseline: CheckResult;
  candidate: CheckResult;
  generated_regression: RegressionSearch | null;
  output_impact: {
    cycles: number;
    signals: number;
    changes: {
      signal: string;
      first_cycle: number;
      before: string | null;
      after: string | null;
      changed_cycles: number;
      without_expectation: number;
      suggested_expectation: { cycle: number; expected: string } | null;
    }[];
  } | null;
};

type Exploration = {
  used: number;
  budget: number;
  stop: "attempts" | "time";
  candidates: (Proposal & { comparison: Comparison })[];
  rejected: { attempt: number; error: string }[];
};

export default function ModelPreferences({
  t,
  revision,
}: {
  t: ReturnType<typeof translation>;
  revision: number;
}) {
  const { busy, snapshot } = useStudio();
  const bench = snapshot?.testbench;
  const hasAssertions = bench?.rows.some(
    (row) => Object.keys(row.expected).length,
  );
  const [provider, setProvider] = useState<Provider>("local");
  const [endpoint, setEndpoint] = useState("http://127.0.0.1:11434/v1");
  const [model, setModel] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [instruction, setInstruction] = useState("");
  const [proposal, setProposal] = useState<Proposal>();
  const [budget, setBudget] = useState(3);
  const [exploration, setExploration] = useState<Exploration>();
  const [pending, setPending] = useState<"explore" | "proposal" | null>(null);
  const [error, setError] = useState("");
  const [applying, setApplying] = useState(false);
  const [checking, setChecking] = useState(false);
  const [comparison, setComparison] = useState<Comparison>();
  const staleDesign = proposal && revision !== proposal.patch.expected_revision;
  const staleStimuli =
    comparison && comparison.testbench_version !== bench?.version;

  const currentComparison =
    comparison?.revision === revision &&
    comparison.testbench_version === bench?.version
      ? comparison
      : undefined;

  async function checkProposal() {
    if (!proposal || !bench) return;
    setChecking(true);
    setError("");
    try {
      const checked = await rpc<Comparison>("design.check_proposal", {
        patch: proposal.patch,
        expected_version: bench.version,
      });
      setComparison(checked);
      setExploration(
        (previous) =>
          previous && {
            ...previous,
            candidates: previous.candidates.map((candidate) =>
              candidate.patch === proposal.patch
                ? { ...candidate, comparison: checked }
                : candidate,
            ),
          },
      );
    } catch (failure) {
      setError(String(failure));
    } finally {
      setChecking(false);
    }
  }

  async function saveExpectation(
    signal: string,
    cycle: number,
    expected: string,
  ) {
    if (
      !currentComparison ||
      !bench ||
      !bench.rows[cycle] ||
      Object.hasOwn(bench.rows[cycle].expected, signal)
    )
      return;
    const rows = bench.rows.map((row, index) =>
      index === cycle
        ? { ...row, expected: { ...row.expected, [signal]: expected } }
        : row,
    );
    await saveRows(rows);
  }

  async function saveRows(rows: Stimulus[]) {
    if (!currentComparison) return;
    setChecking(true);
    setError("");
    try {
      await rpc("testbench.set", {
        expected_revision: currentComparison.revision,
        expected_version: currentComparison.testbench_version,
        rows,
      });
      await refresh();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setChecking(false);
    }
  }

  async function generate(explore: boolean) {
    setPending(explore ? "explore" : "proposal");
    setError("");
    setProposal(undefined);
    setComparison(undefined);
    setExploration(undefined);
    try {
      const request = {
        provider,
        endpoint: provider === "local" ? endpoint : undefined,
        model,
        apiKey,
        instruction,
      };
      if (explore) {
        setExploration(
          await invoke<Exploration>("model_explore", {
            request,
            attempts: budget,
          }),
        );
      } else {
        setProposal(await invoke<Proposal>("model_propose", { request }));
      }
    } catch (failure) {
      setError(String(failure));
    } finally {
      setPending(null);
    }
  }

  return (
    <section
      className="preferences-pane"
      role="tabpanel"
      id="models-panel"
      aria-labelledby="models-tab"
    >
      <header className="preferences-heading">
        <h1>{t("modelTitle")}</h1>
        <Hint text={t("modelHint")} />
      </header>
      <div className="preferences-scroll">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            const submitter = (event.nativeEvent as SubmitEvent).submitter;
            void generate(submitter?.getAttribute("value") === "explore");
          }}
        >
          <fieldset
            className="model-fields"
            disabled={!!pending || applying || checking || !native}
            onChange={() => {
              setProposal(undefined);
              setExploration(undefined);
            }}
          >
            <section className="model-connection">
              <h2>
                <Cable size={16} aria-hidden="true" />
                {t("modelConnection")}
              </h2>
              <div className="model-connection-grid">
                <label>
                  {t("modelProvider")}
                  <select
                    value={provider}
                    onChange={(event) => {
                      setProvider(event.target.value as Provider);
                      setApiKey("");
                      setModel("");
                    }}
                  >
                    <option value="local">{t("modelLocal")}</option>
                    <option value="open_ai">OpenAI</option>
                    <option value="gemini">Google Gemini</option>
                  </select>
                </label>
                <label>
                  {t("modelId")}
                  <input
                    value={model}
                    maxLength={256}
                    onChange={(event) => setModel(event.target.value)}
                    required
                  />
                </label>
                {provider === "local" && (
                  <label>
                    {t("modelEndpoint")}
                    <input
                      type="url"
                      value={endpoint}
                      onChange={(event) => setEndpoint(event.target.value)}
                      required
                    />
                  </label>
                )}
                <label>
                  {provider === "local" ? t("modelOptionalKey") : "API key"}
                  <input
                    type="password"
                    autoComplete="off"
                    value={apiKey}
                    onChange={(event) => setApiKey(event.target.value)}
                    required={provider !== "local"}
                  />
                </label>
              </div>
            </section>
            <label>
              {t("modelInstruction")}
              <textarea
                rows={4}
                maxLength={4000}
                value={instruction}
                onChange={(event) => setInstruction(event.target.value)}
                required
              />
            </label>
            <div className="model-actions">
              <button className="primary" type="submit">
                <Send size={15} aria-hidden="true" />
                {t(pending === "proposal" ? "modelGenerating" : "modelSend")}
              </button>
              <div className="model-explore-controls">
                <label>
                  {t("modelBudget")}
                  <select
                    value={budget}
                    onChange={(event) => setBudget(Number(event.target.value))}
                  >
                    <option value={2}>2</option>
                    <option value={3}>3</option>
                    <option value={4}>4</option>
                  </select>
                </label>
                <button type="submit" value="explore" disabled={!hasAssertions}>
                  <GitBranch size={15} aria-hidden="true" />
                  {t(
                    pending === "explore" ? "modelGenerating" : "modelExplore",
                  )}
                </button>
                <Hint
                  text={t(
                    hasAssertions
                      ? "modelExploreHint"
                      : "modelCheckNeedsStimuli",
                  )}
                />
              </div>
            </div>
          </fieldset>
        </form>
        {!native && <p>{t("modelDesktop")}</p>}
        {error && <p role="alert">{error}</p>}
        {exploration && (
          <section
            className="model-preview model-candidates"
            aria-label={t("modelExploreResults")}
          >
            <p role="status">
              {t(
                exploration.stop === "time"
                  ? "modelStoppedTime"
                  : "modelStoppedBudget",
              )}
              {" · "}
              {exploration.used}/{exploration.budget}
            </p>
            {exploration.candidates.map((candidate, index) => {
              const {
                candidate: result,
                output_impact,
                generated_regression,
              } = candidate.comparison;
              const outOfDate =
                candidate.comparison.revision !== revision ||
                candidate.comparison.testbench_version !== bench?.version;
              const differs =
                !!output_impact?.changes.length ||
                (generated_regression?.status === "complete" &&
                  !!generated_regression.witness);
              return (
                <button
                  key={index}
                  aria-pressed={proposal?.patch === candidate.patch}
                  disabled={applying || checking}
                  onClick={() => {
                    setProposal(candidate);
                    setComparison(candidate.comparison);
                  }}
                >
                  <span>{candidate.preview.label}</span>
                  <span className="candidate-status">
                    {outOfDate ? (
                      t("stale")
                    ) : (
                      <>
                        {differs && (
                          <strong>{t("modelOutputDifference")}</strong>
                        )}
                        {"report" in result
                          ? `${result.report.passed}/${result.report.total}`
                          : t("modelCannotCompare")}
                      </>
                    )}
                  </span>
                </button>
              );
            })}
            {exploration.rejected.map(({ attempt, error }) => (
              <p key={attempt}>
                {t("modelRejected")} {attempt} · {error}
              </p>
            ))}
          </section>
        )}
        {proposal && (
          <div className="model-preview">
            <PatchDiff preview={proposal.preview} t={t} />
            {staleDesign ? (
              <p className="review-notice" role="status">
                {t("modelStale")}
              </p>
            ) : (
              staleStimuli && (
                <p className="review-notice" role="status">
                  {t("modelStaleStimuli")}
                </p>
              )
            )}
            <button
              type="button"
              disabled={
                checking ||
                applying ||
                staleDesign ||
                !hasAssertions ||
                (!!exploration && !staleStimuli)
              }
              onClick={() => void checkProposal()}
            >
              <FlaskConical size={15} aria-hidden="true" />
              {t(checking ? "modelChecking" : "modelCheck")}
            </button>
            {!hasAssertions && <p>{t("modelCheckNeedsStimuli")}</p>}
            {currentComparison && (
              <div className="proposal-comparison" aria-live="polite">
                <div className="proposal-scores">
                  <ProposalReport
                    title={t("modelBaseline")}
                    result={currentComparison.baseline}
                    t={t}
                  />
                  <ProposalReport
                    title={t("modelCandidate")}
                    result={currentComparison.candidate}
                    t={t}
                  />
                </div>
                {currentComparison.output_impact && (
                  <section className="model-impact">
                    <h3>
                      <SquareActivity size={16} aria-hidden="true" />
                      {t("modelOutputImpact")}
                    </h3>
                    <p className="comparison-metrics">
                      <span>
                        {t("modelChangedOutputs")}{" "}
                        <b>
                          {currentComparison.output_impact.changes.length}/
                          {currentComparison.output_impact.signals}
                        </b>
                      </span>
                      <span>
                        {t("modelCyclesCompared")}{" "}
                        <b>{currentComparison.output_impact.cycles}</b>
                      </span>
                    </p>
                    <ul>
                      {currentComparison.output_impact.changes.map((change) => (
                        <li key={change.signal}>
                          <strong>{change.signal}</strong>
                          <span>
                            {t("modelFirstChange")} {change.first_cycle + 1}
                          </span>
                          <ComparedValues
                            before={change.before ?? "—"}
                            after={change.after ?? "—"}
                            beforeLabel={t("modelBaseline")}
                            afterLabel={t("modelCandidate")}
                          />
                          <span>
                            {t("modelChangedCycles")} {change.changed_cycles}
                            {" · "}
                            {t("modelWithoutExpectation")}{" "}
                            {change.without_expectation}
                          </span>
                          {change.suggested_expectation && (
                            <button
                              type="button"
                              disabled={checking || applying || busy}
                              onClick={() => {
                                const sample = change.suggested_expectation;
                                if (sample)
                                  void saveExpectation(
                                    change.signal,
                                    sample.cycle,
                                    sample.expected,
                                  );
                              }}
                            >
                              <ListPlus size={15} aria-hidden="true" />
                              {t("modelAddBaselineExpectation")} ·{" "}
                              {t("modelCycle")}{" "}
                              {change.suggested_expectation.cycle + 1} ·{" "}
                              {change.suggested_expectation.expected}
                            </button>
                          )}
                        </li>
                      ))}
                    </ul>
                  </section>
                )}
                {currentComparison.generated_regression && bench && (
                  <GeneratedRegression
                    search={currentComparison.generated_regression}
                    t={t}
                    disabled={checking || applying || busy}
                    append={(rows) => void saveRows([...bench.rows, ...rows])}
                  />
                )}
              </div>
            )}
            <button
              className="primary"
              disabled={
                busy ||
                applying ||
                checking ||
                staleDesign ||
                staleStimuli ||
                !proposal.patch.operations.length
              }
              onClick={async () => {
                setApplying(true);
                setError("");
                try {
                  if (comparison) {
                    await rpc("view.command", {
                      method: "design.apply_patch",
                      args: proposal.patch,
                      expected_testbench_version: comparison.testbench_version,
                    });
                  } else {
                    await rpc("design.apply_patch", proposal.patch);
                  }
                  setExploration(undefined);
                  setProposal(undefined);
                  await refresh();
                } catch (failure) {
                  setError(String(failure));
                } finally {
                  setApplying(false);
                }
              }}
            >
              <Check size={15} aria-hidden="true" />
              {t("modelApply")}
            </button>
          </div>
        )}
      </div>
    </section>
  );
}
