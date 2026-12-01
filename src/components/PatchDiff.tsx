import type { translation } from "../i18n";

import { summarizeNodeChanges, type EntityChange } from "./patchIntent";

export type PatchPreview = {
  revision: number;
  label: string;
  nodes: EntityChange[];
  edges: EntityChange[];
  from_revision?: number;
  document_name?: { before: string; after: string } | null;
  modules?: {
    name: string;
    instances?: number;
    status: "added" | "modified" | "removed";
    nodes: EntityChange[];
    edges: EntityChange[];
  }[];
  diagnostics: { code: string; node: string | null; message: string }[];
};
type Translate = ReturnType<typeof translation>;

export function PatchDiff({
  preview,
  t,
}: {
  preview: PatchPreview;
  t: Translate;
}) {
  const groups = [
    { name: t("mcpDiffNodes"), entries: preview.nodes },
    { name: t("mcpDiffWires"), entries: preview.edges },
    ...(preview.modules ?? []).flatMap((module) => [
      { name: `${module.name} · ${t("mcpDiffNodes")}`, entries: module.nodes },
      { name: `${module.name} · ${t("mcpDiffWires")}`, entries: module.edges },
    ]),
  ];
  const intent = [
    { module: null, changes: summarizeNodeChanges(preview.nodes) },
    ...(preview.modules ?? [])
      .filter((module) => module.status === "modified")
      .map((module) => ({ module: module.name, changes: summarizeNodeChanges(module.nodes) })),
  ].filter(({ changes }) => changes.length > 0);
  const signalType = ({ width, signed }: { width: number; signed: boolean }) =>
    `${width} bit · ${t(signed ? "diffIntentSigned" : "diffIntentUnsigned")}`;
  const revision = (value: number) => `r${String(value).padStart(3, "0")}`;
  const display = (value: unknown) =>
    value === undefined
      ? "—"
      : typeof value === "string"
        ? value
        : JSON.stringify(value);
  return (
    <div className="mcp-diff">
      <h3>
        {t("mcpPatchDiff")} ·{" "}
        {preview.from_revision === undefined
          ? revision(preview.revision)
          : `${revision(preview.from_revision)} → ${revision(preview.revision)}`}
      </h3>
      <p>{preview.label}</p>
      {intent.length > 0 && (
        <section aria-label={t("diffIntentHeading")}>
          <h4>{t("diffIntentHeading")}</h4>
          {intent.map(({ module, changes }) => (
            <ul className="patch-intent" key={module === null ? "root" : `module:${module}`}>
              {changes.map(({ change, nodes }) => (
                <li key={JSON.stringify(change)}>
                  {module && <code>{module} · </code>}
                  <strong>{t(change.field === "type" ? "diffIntentType" : "diffIntentKind")}</strong>{" "}
                  <code>
                    {change.field === "type" ? signalType(change.before) : change.before.toUpperCase()}
                    {" → "}
                    {change.field === "type" ? signalType(change.after) : change.after.toUpperCase()}
                  </code>
                  <div>{nodes.map(({ name }) => name).join(", ")}</div>
                </li>
              ))}
            </ul>
          ))}
        </section>
      )}
      {preview.document_name && (
        <p>
          <del>{preview.document_name.before}</del> →{" "}
          <ins>{preview.document_name.after}</ins>
        </p>
      )}
      {preview.modules?.map((module) => (
        <p key={module.name}>
          {t("modules")} · {module.name} ·{" "}
          {t(
            module.status === "added"
              ? "mcpDiffAdded"
              : module.status === "removed"
                ? "mcpDiffRemoved"
                : "mcpDiffChanged",
          )}
          {module.instances !== undefined && ` · ${t("affectedInstances")} ${module.instances}`}
        </p>
      ))}
      {!preview.document_name &&
        !preview.modules?.length &&
        groups.every(({ entries }) => entries.length === 0) && (
          <p>{t("mcpNoChanges")}</p>
        )}
      {groups
        .filter(({ entries }) => entries.length > 0)
        .map(({ name, entries }) => (
          <section key={name} aria-label={name}>
            <h4>
              {name} ({entries.length})
            </h4>
            {entries.map(({ id, before, after }) => (
              <div className="mcp-diff-entry" key={id}>
                <strong>
                  {id} ·{" "}
                  {t(
                    !before
                      ? "mcpDiffAdded"
                      : !after
                        ? "mcpDiffRemoved"
                        : "mcpDiffChanged",
                  )}
                </strong>
                <dl>
                  {[
                    ...new Set([
                      ...Object.keys(before ?? {}),
                      ...Object.keys(after ?? {}),
                    ]),
                  ]
                    .filter(
                      (field) =>
                        field !== "id" &&
                        JSON.stringify(before?.[field]) !==
                          JSON.stringify(after?.[field]),
                    )
                    .map((field) => (
                      <div key={field}>
                        <dt>{field}</dt>
                        <dd>
                          <del aria-label={t("mcpDiffBefore")}>
                            {display(before?.[field])}
                          </del>
                          <span aria-hidden="true"> → </span>
                          <ins aria-label={t("mcpDiffAfter")}>
                            {display(after?.[field])}
                          </ins>
                        </dd>
                      </div>
                    ))}
                </dl>
              </div>
            ))}
          </section>
        ))}
      {preview.diagnostics.length > 0 && (
        <details>
          <summary>
            {t("mcpPreviewDiagnostics")} ({preview.diagnostics.length})
          </summary>
          <ul>
            {preview.diagnostics.map(({ code, node, message }, index) => (
              <li key={index}>
                {node && `${node} · `}
                {code} · {message}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
