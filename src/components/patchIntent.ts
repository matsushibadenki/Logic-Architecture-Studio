export type EntityChange = {
  id: string;
  before: Record<string, unknown> | null;
  after: Record<string, unknown> | null;
};

type TypeChange = {
  field: "type";
  before: { width: number; signed: boolean };
  after: { width: number; signed: boolean };
};

type KindChange = { field: "kind"; before: string; after: string };

export function summarizeNodeChanges(entries: EntityChange[]) {
  const groups = new Map<string, {
    change: TypeChange | KindChange;
    nodes: { id: string; name: string }[];
  }>();
  for (const { id, before, after } of entries) {
    if (!before || !after) continue;
    const changes: (TypeChange | KindChange)[] = [];
    const beforeSigned = before.signed === true;
    const afterSigned = after.signed === true;
    if (typeof before.width === "number" && typeof after.width === "number" &&
        (before.width !== after.width || beforeSigned !== afterSigned)) {
      changes.push({
        field: "type",
        before: { width: before.width, signed: beforeSigned },
        after: { width: after.width, signed: afterSigned },
      });
    }
    if (typeof before.kind === "string" && typeof after.kind === "string" &&
        before.kind !== after.kind) {
      changes.push({ field: "kind", before: before.kind, after: after.kind });
    }
    for (const change of changes) {
      const key = JSON.stringify(change);
      let group = groups.get(key);
      if (!group) {
        group = { change, nodes: [] };
        groups.set(key, group);
      }
      group.nodes.push({ id, name: typeof after.name === "string" ? after.name : id });
    }
  }
  return [...groups.values()];
}
