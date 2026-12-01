import type { translation } from "../i18n";
import type { Stimulus } from "../types";

export type RegressionSearch =
  | { status: "interface_changed" | "logic_unchanged" }
  | { status: "error"; error: string }
  | {
      status: "complete";
      trials: number;
      cycles: number;
      witness: {
        signal: string;
        expected: string;
        actual: string;
        rows: Stimulus[];
        can_append: boolean;
      } | null;
    };

export function GeneratedRegression({
  search,
  t,
  disabled,
  append,
}: {
  search: RegressionSearch;
  t: ReturnType<typeof translation>;
  disabled: boolean;
  append: (rows: Stimulus[]) => void;
}) {
  if (search.status === "logic_unchanged") return null;
  return (
    <section className="model-impact generated-regression">
      <h3>{t("modelRegression")}</h3>
      {search.status === "error" && <p role="alert">{search.error}</p>}
      {search.status === "interface_changed" && (
        <p>{t("modelRegressionInterface")}</p>
      )}
      {search.status === "complete" && (
        <>
          <p>
            {t("modelRegressionTrials")} {search.trials} ·{" "}
            {t("modelCyclesCompared")} {search.cycles}
          </p>
          {search.witness ? (
            <>
              <strong>{search.witness.signal}</strong>
              <p>
                {t("modelBaseline")} <code>{search.witness.expected}</code> →{" "}
                {t("modelCandidate")} <code>{search.witness.actual}</code>
              </p>
              <ol>
                {search.witness.rows.map((row, index) => (
                  <li key={index}>
                    <span>
                      {t("modelCycle")} {index + 1}
                      {row.reset && " · RESET"}
                    </span>
                    <code>
                      {Object.entries(row.inputs)
                        .map(([name, value]) => name + "=" + value)
                        .join(", ")}
                    </code>
                  </li>
                ))}
              </ol>
              <button
                type="button"
                disabled={disabled || !search.witness.can_append}
                onClick={() => {
                  if (search.witness) append(search.witness.rows);
                }}
              >
                {t("modelSaveRegression")}
              </button>
              {!search.witness.can_append && <p>{t("modelRegressionFull")}</p>}
            </>
          ) : (
            <p>
              {t(
                search.trials
                  ? "modelRegressionNoDifference"
                  : "modelRegressionNoTrials",
              )}
            </p>
          )}
        </>
      )}
    </section>
  );
}
