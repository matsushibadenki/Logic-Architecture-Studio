import { useRef, useState } from "react";
import { Upload } from "lucide-react";
import type { translation } from "../i18n";
import { action, rpc } from "../store";
import { PatchDiff, type PatchPreview } from "./PatchDiff";
import { IconButton } from "./ui";

type Candidate = { scope: string; id: string; old: string; options: string[] };
type Match = { scope: string; id: string; name: string };
type Preview = { change_count: number; preview: PatchPreview };
type Response = Preview | { candidates: Candidate[] };

export function RtlImport({
  revision,
  t,
}: {
  revision: number;
  t: ReturnType<typeof translation>;
}) {
  const fileInput = useRef<HTMLInputElement>(null);
  const [review, setReview] = useState<{
    source: string;
    candidates: Candidate[];
  }>();
  const [names, setNames] = useState<string[]>([]);
  const [proposal, setProposal] = useState<
    Preview & { source: string; matches: Match[] }
  >();
  const [message, setMessage] = useState("");
  const [loading, setLoading] = useState(false);

  function close() {
    setReview(undefined);
    setProposal(undefined);
    setMessage("");
  }
  async function preview(input: File | string, matches: Match[]) {
    setLoading(true);
    setMessage("");
    setProposal(undefined);
    if (typeof input !== "string") setReview(undefined);
    try {
      const source = typeof input === "string" ? input : await input.text();
      const result = await rpc<Response>("rtl.preview_import", {
        expected_revision: revision,
        source,
        matches,
      });
      if ("candidates" in result) {
        setReview({ source, candidates: result.candidates });
        setNames(result.candidates.map(() => ""));
      } else {
        setProposal({ ...result, source, matches });
      }
    } catch (error) {
      setMessage(String(error));
    } finally {
      setLoading(false);
    }
  }
  async function apply() {
    if (!proposal) return;
    setLoading(true);
    try {
      if (
        await action("rtl.apply_import", {
          expected_revision: proposal.preview.revision,
          source: proposal.source,
          matches: proposal.matches,
        })
      )
        close();
    } finally {
      setLoading(false);
    }
  }
  const chosen = new Set(
    review?.candidates.map(({ scope }, i) => JSON.stringify([scope, names[i]])),
  );
  return (
    <div className="rtl-import">
      <input
        ref={fileInput}
        type="file"
        hidden
        accept=".v,text/plain"
        onChange={(event) => {
          const file = event.target.files?.[0];
          event.target.value = "";
          if (file) void preview(file, []);
        }}
      />
      <IconButton
        icon={Upload}
        label={t("rtlImport")}
        disabled={loading}
        onClick={() => fileInput.current?.click()}
      />
      {review && (
        <fieldset disabled={loading} className="hdl-matches">
          <legend>{t("hdlMatches")}</legend>
          {review.candidates.map(({ scope, id, old, options }, i) => (
            <label key={JSON.stringify([scope, id])}>
              <code>
                {scope}.{old}
              </code>
              <select
                value={names[i]}
                onChange={(e) => {
                  const value = e.target.value;
                  setNames((current) =>
                    current.map((name, j) => (i === j ? value : name)),
                  );
                  setProposal(undefined);
                  setMessage("");
                }}
              >
                <option value="">{t("hdlNewName")}</option>
                {options.map((name) => (
                  <option
                    key={name}
                    value={name}
                    disabled={
                      name !== names[i] &&
                      chosen.has(JSON.stringify([scope, name]))
                    }
                  >
                    {name}
                  </option>
                ))}
              </select>
            </label>
          ))}
          {!proposal && (
            <button
              disabled={names.some((name) => !name)}
              onClick={() =>
                void preview(
                  review.source,
                  review.candidates.map(({ scope, id }, i) => ({
                    scope,
                    id,
                    name: names[i],
                  })),
                )
              }
            >
              {t("hdlReview")}
            </button>
          )}
        </fieldset>
      )}
      {message && <p role="alert">{message}</p>}
      {proposal && (
        <>
          <PatchDiff preview={proposal.preview} t={t} />
          <button
            disabled={loading || !proposal.change_count}
            onClick={() => void apply()}
          >
            {t("apply")}
          </button>
        </>
      )}
      {(review || proposal) && (
        <button disabled={loading} onClick={close}>
          {t("close")}
        </button>
      )}
    </div>
  );
}
