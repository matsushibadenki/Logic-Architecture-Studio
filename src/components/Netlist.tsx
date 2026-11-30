import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowDownToLine,
  ChevronLeft,
  ChevronRight,
  FileCode2,
  ListTree,
} from "lucide-react";
import type { translation } from "../i18n";
import { native, rpc } from "../store";
import { IconButton } from "./ui";
import { NetlistBrowser } from "./NetlistBrowser";

type Page = { source: string; offset: number; end: number; size: number };

export function Netlist({
  jobId,
  t,
}: {
  jobId: string;
  t: ReturnType<typeof translation>;
}) {
  const [listOpen, setListOpen] = useState(false);
  const [page, setPage] = useState<Page | null>(null);
  const [back, setBack] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState("");

  async function read(offset: number, nextBack: number[]) {
    setBusy(true);
    setError("");
    try {
      setPage(await rpc<Page>("synthesis.netlist", { id: jobId, offset }));
      setBack(nextBack);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function save() {
    setBusy(true);
    setSaved(false);
    setError("");
    try {
      setSaved(await invoke<boolean>("save_netlist", { jobId }));
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="netlist-result" aria-label={t("netlistTitle")}>
      <div className="netlist-actions">
        <IconButton
          icon={ListTree}
          label={t(listOpen ? "netlistCloseList" : "netlistOpenList")}
          disabled={busy}
          onClick={() => {
            setListOpen(!listOpen);
            setPage(null);
          }}
        />
        <IconButton
          icon={FileCode2}
          label={t(page ? "closeNetlist" : "openNetlist")}
          disabled={busy}
          onClick={() => {
            setListOpen(false);
            if (page) setPage(null);
            else void read(0, []);
          }}
        />
        {native && (
          <IconButton
            icon={ArrowDownToLine}
            label={t("saveNetlist")}
            disabled={busy}
            onClick={() => void save()}
          />
        )}
        <code>netlist.json</code>
        {saved && <span role="status">{t("netlistSaved")}</span>}
      </div>
      {error && <p role="alert">{error}</p>}
      {listOpen && <NetlistBrowser jobId={jobId} t={t} />}
      {page && (
        <>
          <div className="netlist-actions">
            <IconButton
              icon={ChevronLeft}
              label={t("netlistPrevious")}
              disabled={busy || !back.length}
              onClick={() =>
                void read(back[back.length - 1], back.slice(0, -1))
              }
            />
            <IconButton
              icon={ChevronRight}
              label={t("netlistNext")}
              disabled={busy || page.end >= page.size}
              onClick={() => void read(page.end, [...back, page.offset])}
            />
            <code>
              {page.offset + (page.end > page.offset ? 1 : 0)}–{page.end} /{" "}
              {page.size} B
            </code>
          </div>
          <pre tabIndex={0} aria-label={t("netlistTitle")}>
            {page.source}
          </pre>
        </>
      )}
    </section>
  );
}
