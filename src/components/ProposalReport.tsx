import { ArrowRight, CircleCheck, CircleX, TriangleAlert } from "lucide-react";
import type { translation } from "../i18n";
import { ProposalEvidence, type Evidence } from "./VerificationEvidence";

type Translate = ReturnType<typeof translation>;

export type CheckResult =
  | { error: string }
  | {
      evidence?: Evidence;
      report: {
        passed: number;
        total: number;
        failures: {
          cycle: number;
          signal: string;
          expected: string;
          actual: string;
        }[];
      };
    };

export function ComparedValues({
  before,
  after,
  beforeLabel,
  afterLabel,
}: {
  before: string;
  after: string;
  beforeLabel: string;
  afterLabel: string;
}) {
  return (
    <dl className="compared-values">
      <div>
        <dt>{beforeLabel}</dt>
        <dd>{before}</dd>
      </div>
      <div>
        <dt>{afterLabel}</dt>
        <dd>
          <ArrowRight aria-hidden="true" size={14} />
          {after}
        </dd>
      </div>
    </dl>
  );
}

export function ProposalReport({
  result,
  title,
  t,
}: {
  result: CheckResult;
  title: string;
  t: Translate;
}) {
  const report = "report" in result ? result.report : null;
  const passed = report !== null && report.passed === report.total;
  const Icon = report ? (passed ? CircleCheck : CircleX) : TriangleAlert;
  return (
    <section className="proposal-report">
      <header>
        <h3>{title}</h3>
        <Icon
          size={17}
          aria-hidden="true"
          className={passed ? "success" : "warning"}
        />
      </header>
      {"error" in result ? (
        <p role="alert">{result.error}</p>
      ) : (
        <>
          <p className="report-score">
            <strong>
              {result.report.passed}
              <small>/{result.report.total}</small>
            </strong>
            <span>{t("modelPassed")}</span>
          </p>
          {result.evidence && (
            <ProposalEvidence evidence={result.evidence} t={t} />
          )}
          {result.report.failures.length > 0 && (
            <ul className="proposal-failures">
              {result.report.failures.map((f) => (
                <li key={f.cycle + ":" + f.signal}>
                  <div>
                    <code>{f.signal}</code>
                    <span>
                      {t("modelCycle")} {f.cycle + 1}
                    </span>
                  </div>
                  <ComparedValues
                    before={f.expected}
                    after={f.actual}
                    beforeLabel={t("modelExpected")}
                    afterLabel={t("modelActual")}
                  />
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}
