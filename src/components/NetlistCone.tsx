import { useEffect, useState } from "react";
import type { translation } from "../i18n";
import { rpc } from "../store";

type Branch = {
  label: string;
  pin?: string;
  reference: boolean;
  children: Branch[];
};
type Expansion = {
  label: string;
  upstream: Branch[];
  downstream: Branch[];
  truncated: boolean;
};

function Branches({
  branches,
  path,
  selected,
  select,
  reference,
}: {
  branches: Branch[];
  path: string;
  selected: string;
  select: (path: string) => void;
  reference: string;
}) {
  if (!branches.length) return null;
  return (
    <ul>
      {branches.map((branch, index) => {
        const key = `${path}/${index}`;
        const highlighted =
          !selected ||
          key === selected ||
          key.startsWith(`${selected}/`) ||
          selected.startsWith(`${key}/`);
        return (
          <li key={key} data-highlight={highlighted}>
            <button
              type="button"
              aria-pressed={key === selected}
              onClick={() => select(key)}
              title={branch.label}
            >
              <code>{branch.label}</code>
              {branch.pin && <span>{branch.pin}</span>}
              {branch.reference && <span>{reference}</span>}
            </button>
            <Branches
              branches={branch.children}
              path={key}
              selected={selected}
              select={select}
              reference={reference}
            />
          </li>
        );
      })}
    </ul>
  );
}

export function NetlistCone({
  jobId,
  module,
  bit,
  t,
}: {
  jobId: string;
  module: string;
  bit: number;
  t: ReturnType<typeof translation>;
}) {
  const [depth, setDepth] = useState(2);
  const [selected, setSelected] = useState("");
  const [data, setData] = useState<Expansion>();
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    setData(undefined);
    setError("");
    void rpc<Expansion>("synthesis.netlist", {
      id: jobId,
      cone: { module, bit, depth },
    })
      .then((value) => {
        if (active) setData(value);
      })
      .catch((reason) => {
        if (active) setError(String(reason));
      });
    return () => {
      active = false;
    };
  }, [jobId, module, bit, depth]);

  return (
    <section className="netlist-cone" aria-label={t("netlistExpand")}>
      <div className="netlist-actions">
        <label htmlFor="netlist-depth">{t("netlistDepth")}</label>
        <select
          id="netlist-depth"
          value={depth}
          onChange={(event) => {
            setDepth(Number(event.target.value));
            setSelected("");
          }}
        >
          {[1, 2, 3, 4].map((value) => (
            <option key={value} value={value}>
              {value}
            </option>
          ))}
        </select>
        {data && (
          <button
            type="button"
            aria-pressed={!selected}
            onClick={() => setSelected("")}
          >
            <code>{data.label}</code>
          </button>
        )}
      </div>
      {error && <p role="alert">{error}</p>}
      {!data && !error && <p role="status">{t("loading")}</p>}
      {data && (
        <>
          {data.truncated && <p role="status">{t("netlistExpansionLimit")}</p>}
          <div className="netlist-cone-scroll" tabIndex={0}>
            {(["upstream", "downstream"] as const).map((flow) => (
              <div className={`netlist-cone-flow ${flow}`} key={flow}>
                <strong>
                  {flow === "upstream" ? "↑" : "↓"}{" "}
                  {t(
                    flow === "upstream"
                      ? "netlistUpstream"
                      : "netlistDownstream",
                  )}
                </strong>
                {data[flow].length ? (
                  <Branches
                    branches={data[flow]}
                    path={flow}
                    selected={selected}
                    select={setSelected}
                    reference={t("netlistReference")}
                  />
                ) : (
                  <span>—</span>
                )}
              </div>
            ))}
          </div>
        </>
      )}
    </section>
  );
}
