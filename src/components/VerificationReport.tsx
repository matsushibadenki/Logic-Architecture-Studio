import {
  AlertCircle,
  ArrowUpRight,
  CheckCircle2,
  Clock3,
  Play,
} from "lucide-react";
import { translation } from "../i18n";
import { action, select } from "../store";
import type { Snapshot } from "../types";
import { Hint } from "./ui";

const revisionLabel = (revision: number) =>
  `r${String(revision).padStart(3, "0")}`;

export function VerificationReport({
  snapshot,
  busy,
}: {
  snapshot: Snapshot;
  busy: boolean;
}) {
  const { report, revision, diagnostics } = snapshot;
  const t = translation(snapshot.locale);
  const failed = report ? report.total - report.passed : 0;
  const stale = report && report.revision !== revision;
  const StatusIcon = !report ? Clock3 : failed ? AlertCircle : CheckCircle2;
  const details = report?.failure_details;
  return (
    <section className="verification-content" aria-label={t("behavioral")}>
      <header className="verification-heading">
        <div className="verification-status" role="status">
          <StatusIcon
            size={22}
            aria-hidden="true"
            className={
              stale || !report ? "muted" : failed ? "warning" : "success"
            }
          />
          <div>
            <h3>{t(!report ? "notRun" : failed ? "failed" : "passed")}</h3>
            <small>{t("behavioral")} · Rust</small>
          </div>
        </div>
        {report && (
          <div className="verification-score">
            <span>{t("passedVectors")}</span>
            <strong>
              {report.passed.toLocaleString(snapshot.locale)} /{" "}
              {report.total.toLocaleString(snapshot.locale)}
            </strong>
          </div>
        )}
        <div className="verification-actions">
          <button
            type="button"
            className="primary"
            disabled={busy}
            onClick={() =>
              void action("verify.run_tests", { expected_revision: revision })
            }
          >
            <Play size={14} aria-hidden="true" />
            {t("runAluTests")}
          </button>
          <Hint text={t("contract")} />
        </div>
      </header>
      <div className={`verification-revision${stale ? " outdated" : ""}`}>
        {stale && (
          <strong>
            <Clock3 size={13} />
            {t("stale")}
          </strong>
        )}
        {report && (
          <span>
            {t("testedRevision")} <code>{revisionLabel(report.revision)}</code>
          </span>
        )}
        {(!report || stale) && (
          <span>
            {t("currentCircuitRevision")} <code>{revisionLabel(revision)}</code>
          </span>
        )}
      </div>
      {report && failed > 0 && (
        <section className="verification-failures">
          <h4>
            {t("failedVectors")}{" "}
            <span>
              {details?.length ?? report.failures.length} / {failed}
            </span>
          </h4>
          {details?.length ? (
            <div
              className="verification-table-scroll"
              tabIndex={0}
              role="region"
              aria-label={t("failedVectors")}
            >
              <table role="table" aria-label={t("failedVectors")}>
                <thead role="rowgroup">
                  <tr role="row">
                    {(
                      [
                        "vectorIndex",
                        "verificationSignal",
                        "expectedValue",
                        "actualValue",
                      ] as const
                    ).map((key) => (
                      <th key={key} role="columnheader" scope="col">
                        {t(key)}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody role="rowgroup">
                  {details.flatMap(({ vector, outputs }) =>
                    outputs.map(({ signal, expected, actual }) => (
                      <tr role="row" key={`${vector}:${signal}`}>
                        <td role="cell">
                          <span
                            aria-hidden="true"
                            className="compact-value-label"
                          >
                            #
                          </span>
                          {vector}
                        </td>
                        <td role="cell">{signal}</td>
                        <td role="cell">
                          <span
                            aria-hidden="true"
                            className="compact-value-label"
                          >
                            {t("expectedValue")}
                          </span>
                          <span>{expected}</span>
                        </td>
                        <td role="cell">
                          <span
                            aria-hidden="true"
                            className="compact-value-label"
                          >
                            {t("actualValue")}
                          </span>
                          <span>{actual}</span>
                        </td>
                      </tr>
                    )),
                  )}
                </tbody>
              </table>
            </div>
          ) : (
            <ul className="legacy-failures">
              {report.failures.map((text, i) => (
                <li key={i}>{text}</li>
              ))}
            </ul>
          )}
        </section>
      )}
      {diagnostics.length > 0 && (
        <section className="verification-diagnostics">
          <h4>
            {t("circuitDiagnostics")}{" "}
            <span>
              {revisionLabel(revision)} · {diagnostics.length}
            </span>
          </h4>
          <ul>
            {diagnostics.map(({ code, node, message }, i) => (
              <li key={`${code}:${node}:${i}`}>
                {node ? (
                  <button type="button" onClick={() => void select(node)}>
                    <AlertCircle size={14} />
                    <span>{message}</span>
                    <ArrowUpRight size={14} />
                  </button>
                ) : (
                  <span>
                    <AlertCircle size={14} />
                    {message}
                  </span>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
    </section>
  );
}
