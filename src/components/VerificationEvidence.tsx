import { useEffect, useState } from "react";
import type { translation } from "../i18n";
import { rpc } from "../store";

type Translate = ReturnType<typeof translation>;
type Version = { revision: number; testbench_version: number };
type Counts = { passed: number; total: number };
type Summary = {
  engine: "rust" | "icarus" | "verilator";
  target: "flattened" | "hierarchical" | null;
  cycles: number;
  assertions: Counts;
  agreement: Counts | null;
};
type Instance = {
  definition: string;
  display_path: string;
  width: number | null;
};

export type Evidence = Version & {
  summary: Summary;
  instances: Record<string, Instance>;
};

type InstanceEvidence = Version & {
  path: string;
  records: { instance: Instance; summary: Summary }[];
};

const engine = {
  rust: "Rust",
  icarus: "Icarus Verilog",
  verilator: "Verilator",
};

function versionLabel(version: Version, t: Translate) {
  return `r${version.revision} · ${t("stimulusVersion")} ${version.testbench_version}`;
}

function widthLabel(instance: Instance) {
  return instance.width == null
    ? instance.definition
    : `${instance.definition} · WIDTH=${instance.width}`;
}

function RunSummary({ run, t }: { run: Summary; t: Translate }) {
  const scope =
    run.target === "hierarchical" ? "rtlHierarchical" : "rtlFlattened";
  return (
    <div className="verification-run">
      <strong>
        {engine[run.engine]}
        {run.target && ` · ${t(scope)}`}
      </strong>
      <span>
        {t("modelCycle")} {run.cycles}
      </span>
      <span>
        {run.assertions.total
          ? `${t("checks")} ${run.assertions.passed}/${run.assertions.total}`
          : t("noChecks")}
      </span>
      {run.agreement && (
        <span>
          {t("rustComparison")} {run.agreement.passed}/{run.agreement.total}
        </span>
      )}
    </div>
  );
}

export function ProposalEvidence({
  evidence,
  t,
}: {
  evidence: Evidence;
  t: Translate;
}) {
  const instances = Object.entries(evidence.instances);
  return (
    <details className="verification-evidence">
      <summary>
        {t("verificationEvidence")} · {versionLabel(evidence, t)}
      </summary>
      <RunSummary run={evidence.summary} t={t} />
      {instances.length > 0 && (
        <ul className="verification-instances">
          {instances.map(([path, instance]) => (
            <li key={path}>
              <code>{instance.display_path}</code> · {widthLabel(instance)}
            </li>
          ))}
        </ul>
      )}
    </details>
  );
}

export function ModuleVerificationEvidence({
  path,
  revision,
  stimulusVersion,
  t,
}: {
  path?: string;
  revision: number;
  stimulusVersion?: number;
  t: Translate;
}) {
  const [result, setResult] = useState<InstanceEvidence>();
  useEffect(() => {
    if (!path || stimulusVersion === undefined) return;
    let active = true;
    let pending = false;
    async function poll() {
      if (pending) return;
      pending = true;
      try {
        const next = await rpc<InstanceEvidence>("simulation.evidence", {
          path,
        });
        if (active) setResult(next);
      } catch {
        if (active) setResult(undefined);
      } finally {
        pending = false;
      }
    }
    void poll();
    const timer = setInterval(poll, 800);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [path, revision, stimulusVersion]);
  if (
    !result?.records.length ||
    result.path !== path ||
    result.revision !== revision ||
    result.testbench_version !== stimulusVersion
  )
    return null;
  return (
    <details className="verification-evidence module-verification">
      <summary>
        {t("verificationEvidence")} · {widthLabel(result.records[0].instance)} ·{" "}
        {versionLabel(result, t)}
      </summary>
      {result.records.map(({ summary }) => (
        <RunSummary
          key={`${summary.engine}-${summary.target}`}
          run={summary}
          t={t}
        />
      ))}
    </details>
  );
}
