import { useEffect, useMemo, useState } from "react";
import { CircuitCanvas } from "./Canvas";
import { Inspector } from "./Inspector";
import { Library } from "./Sidebar";
import { ModuleVerificationEvidence } from "./VerificationEvidence";
import { action, rpc } from "../store";
import { translation } from "../i18n";
import {
  ports,
  inputRequired,
  type ModuleDefinition,
  type Operation,
  type Snapshot,
} from "../types";

type ModuleLocation = {
  definition: string;
  instance?: string;
};

export function ModuleEditor({
  root,
  initial,
  back,
}: {
  root: Snapshot;
  initial: ModuleLocation;
  back: () => void;
}) {
  const [path, setPath] = useState([initial]);
  const [selection, select] = useState<string[]>([]);
  const library = root.document.modules;
  const name = path.at(-1)!.definition;
  const instances = path.map(({ instance }, index) => {
    if (instance === undefined) return undefined;
    const nodes =
      index === 0
        ? root.document.nodes
        : library?.[path[index - 1].definition]?.nodes;
    return nodes?.find((node) => node.id === instance);
  });
  const scope = instances.every(
    (node, index) =>
      node?.config?.type === "module" &&
      node.config.definition === path[index].definition,
  )
    ? path.map(({ instance }) => `/${instance}`).join("")
    : undefined;
  const definition = library?.[name];
  const resolvedScope = instances.some(
    (node) =>
      node?.config?.type === "module" && node.config.width_override != null,
  )
    ? scope
    : undefined;
  const revision = root.revision;
  const [resolved, setResolved] = useState<{
    scope: string;
    revision: number;
    graph: ModuleDefinition;
  }>();
  useEffect(() => {
    if (!resolvedScope) return;
    let active = true;
    void rpc<ModuleDefinition>("module.instance_graph", {
      expected_revision: revision,
      path: resolvedScope.slice(1).split("/"),
    }).then(
      (graph) => {
        if (active) setResolved({ scope: resolvedScope, revision, graph });
      },
      () => {
        if (active) setResolved(undefined);
      },
    );
    return () => {
      active = false;
    };
  }, [resolvedScope, revision]);
  const instanceGraph =
    resolved &&
    resolved.scope === resolvedScope &&
    resolved.revision === revision
      ? resolved.graph
      : undefined;
  const graph = useMemo(
    () => definition && { ...definition, name, modules: library },
    [definition, name, library],
  );
  const diagnostics = useMemo(() => {
    if (!graph) return [];
    const connected = new Set(
      graph.edges.map((edge) => `${edge.to}.${edge.port}`),
    );
    return graph.nodes.flatMap((node) =>
      ports(node)
        .filter(
          ([port]) =>
            inputRequired(node, port) && !connected.has(`${node.id}.${port}`),
        )
        .map(([port]) => ({
          code: "unconnected",
          node: node.id,
          message: port,
        })),
    );
  }, [graph]);
  const t = translation(root.locale);

  function navigate(next: ModuleLocation[]) {
    select([]);
    setPath(next);
  }
  const edit = (operations: Operation[], _label: string) =>
    action("module.edit", {
      expected_revision: root.revision,
      definition: name,
      operations,
    });

  const ids = selection.filter((id) =>
    graph?.nodes.some((node) => node.id === id),
  );
  const snapshot = graph && {
    ...root,
    document: graph,
    diagnostics,
    selection: ids,
    selected: ids.at(-1) ?? null,
  };
  return (
    <main className="module-editor">
      <header>
        <nav className="module-editor-breadcrumb" aria-label={t("modules")}>
          <button onClick={back}>{root.document.name}</button>
          {path.map((item, index) => {
            const label = instances[index]?.name ?? item.definition;
            return (
              <span key={index}>
                {" / "}
                {index === path.length - 1 ? (
                  <strong aria-current="location" title={item.definition}>
                    {label}
                  </strong>
                ) : (
                  <button onClick={() => navigate(path.slice(0, index + 1))}>
                    {label}
                  </button>
                )}
              </span>
            );
          })}
          <span className="toolbar-spacer" />
          <button
            disabled={!root.can_undo}
            onClick={() =>
              void action("design.undo", { expected_revision: root.revision })
            }
          >
            {t("undo")}
          </button>
          <button
            disabled={!root.can_redo}
            onClick={() =>
              void action("design.redo", { expected_revision: root.revision })
            }
          >
            {t("redo")}
          </button>
        </nav>
        <ModuleVerificationEvidence
          path={scope}
          revision={root.revision}
          stimulusVersion={root.testbench?.version}
          t={t}
        />
      </header>
      {snapshot ? (
        <div className="module-editor-columns">
          <aside aria-label={t("library")}>
            <Library snapshot={snapshot} edit={edit} scoped />
          </aside>
          <CircuitCanvas
            key={path
              .map((entry) => entry.instance ?? entry.definition)
              .join("/")}
            snapshot={
              instanceGraph
                ? {
                    ...snapshot,
                    document: { ...snapshot.document, ...instanceGraph },
                  }
                : snapshot
            }
            definition={name}
            instancePath={scope}
            edit={edit}
            select={select}
            openModule={(definition, instance) =>
              navigate([...path, { definition, instance }])
            }
          />
          <aside aria-label={t("inspector")}>
            <Inspector
              snapshot={snapshot}
              edit={edit}
              scoped
              instancePath={scope}
              effectiveNode={instanceGraph?.nodes.find(
                (node) => node.id === snapshot.selected,
              )}
            />
          </aside>
        </div>
      ) : (
        <p role="status">{t("moduleUnavailable")}</p>
      )}
    </main>
  );
}
