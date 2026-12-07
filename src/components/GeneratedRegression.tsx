import { FlaskConical, ListPlus } from "lucide-react";
import { ComparedValues } from "./ProposalReport";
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
      <h3>
        <FlaskConical size={16} aria-hidden="true" />
        {t("modelRegression")}
      </h3>
      {search.status === "error" && <p role="alert">{search.error}</p>}
      {search.status === "interface_changed" && (
        <p>{t("modelRegressionInterface")}</p>
      )}
      {search.status === "complete" && (
        <>
          <p className="comparison-metrics">
            <span>
              {t("modelRegressionTrials")} <b>{search.trials}</b>
            </span>
            <span>
              {t("modelCyclesCompared")} <b>{search.cycles}</b>
            </span>
          </p>
          {search.witness ? (
            <>
              <div className="regression-witness">
                <strong>
                  <code>{search.witness.signal}</code>
                </strong>
                <ComparedValues
                  before={search.witness.expected}
                  after={search.witness.actual}
                  beforeLabel={t("modelBaseline")}
                  afterLabel={t("modelCandidate")}
                />
              </div>
              <table className="regression-cycles">
                <thead>
                  <tr>
                    <th scope="col">{t("modelCycle")}</th>
                    <th scope="col">{t("inputs")}</th>
                  </tr>
                </thead>
                <tbody>
                  {search.witness.rows.map((row, index) => (
                    <tr key={index}>
                      <th scope="row">
                        {index + 1}
                        {row.reset && <span className="reset-tag">RESET</span>}
                      </th>
                      <td>
                        {Object.entries(row.inputs).map(([name, value]) => (
                          <code key={name}>
                            {name}
                            <span>=</span>
                            {value}
                          </code>
                        ))}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <button
                type="button"
                disabled={disabled || !search.witness.can_append}
                onClick={() => {
                  if (search.witness) append(search.witness.rows);
                }}
              >
                <ListPlus size={15} aria-hidden="true" />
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
