import { useEffect, useState } from "react";
import { Hammer, Play, RefreshCw } from "lucide-react";
import type { translation } from "../i18n";
import { rpc } from "../store";
import { IconButton } from "./ui";

type Status = {
  supported: boolean;
  enabled: boolean;
  docker: "ready" | "incompatible" | "disconnected";
  image: string;
  installed: boolean | null;
};

type Setup = {
  phase: "idle" | "starting" | "building" | "ready" | "failed";
  image: string | null;
  log: string;
  error: string | null;
};

export default function EdaPreferences({
  t,
}: {
  t: ReturnType<typeof translation>;
}) {
  const [status, setStatus] = useState<Status | null>(null);
  const [draft, setDraft] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState("");
  const [setup, setSetup] = useState<Setup | null>(null);
  const [launching, setLaunching] = useState(false);
  const recovering = setup?.phase === "starting" || setup?.phase === "building";
  const disabled = busy || launching || recovering;
  useEffect(() => {
    let active = true;
    void Promise.all([
      rpc<Status>("eda.settings.get"),
      rpc<Setup>("eda.setup.status"),
    ])
      .then(([value, recovery]) => {
        if (active) {
          setStatus(value);
          setSetup(recovery);
        }
      })
      .catch((reason) => {
        if (active) setError(String(reason));
      })
      .finally(() => {
        if (active) setBusy(false);
      });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (!recovering) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const recovery = await rpc<Setup>("eda.setup.status");
        if (!active) return;
        if (recovery.phase === "starting" || recovery.phase === "building") {
          setSetup(recovery);
          timer = setTimeout(() => void poll(), 400);
        } else {
          const value = await rpc<Status>("eda.settings.get");
          if (active) {
            setStatus(value);
            setSetup(recovery);
          }
        }
      } catch (reason) {
        if (active) {
          setError(String(reason));
          timer = setTimeout(() => void poll(), 1200);
        }
      }
    }
    void poll();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [recovering]);

  async function recover(action: "docker" | "image") {
    setLaunching(true);
    setError("");
    try {
      setSetup(await rpc<Setup>("eda.setup.start", { action }));
    } catch (reason) {
      setError(String(reason));
    } finally {
      setLaunching(false);
    }
  }

  async function update(save: boolean) {
    setBusy(true);
    setError("");
    try {
      if (save && draft !== null) {
        const saved = await rpc<{ enabled: boolean }>("eda.settings.set", {
          enabled: draft,
        });
        setStatus(
          (current) => current && { ...current, enabled: saved.enabled },
        );
        setDraft(null);
      }
      setStatus(await rpc<Status>("eda.settings.get"));
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section
      className="preferences-pane"
      role="tabpanel"
      id="eda-panel"
      aria-labelledby="eda-tab"
    >
      <header className="preferences-heading">
        <h1>{t("edaBackend")}</h1>
        <IconButton
          icon={RefreshCw}
          label={t("edaRefresh")}
          disabled={disabled}
          onClick={() => void update(false)}
        />
      </header>
      <div className="preferences-scroll" aria-busy={disabled}>
        {status?.supported ? (
          <>
            <div className="preference-language">
              <label htmlFor="eda-backend">{t("edaExecution")}</label>
              <select
                id="eda-backend"
                value={(draft ?? status.enabled) ? "guest" : "native"}
                disabled={disabled}
                onChange={(event) => setDraft(event.target.value === "guest")}
              >
                <option value="native">{t("edaNative")}</option>
                <option value="guest">Linux</option>
              </select>
            </div>
            <dl className="eda-preference-status" role="status">
              <dt>Docker</dt>
              <dd>
                {t(
                  status.docker === "ready"
                    ? "edaConnected"
                    : status.docker === "incompatible"
                      ? "edaIncompatible"
                      : "edaDisconnected",
                )}
              </dd>
              <dt>{t("edaImage")}</dt>
              <dd>
                <code>{status.image}</code>
                <br />
                {t(
                  status.installed === null
                    ? "edaUnknown"
                    : status.installed
                      ? "edaInstalled"
                      : "edaMissing",
                )}
              </dd>
            </dl>
          </>
        ) : status ? (
          <p>{t("edaUnavailable")}</p>
        ) : busy ? (
          <p>{t("loading")}</p>
        ) : null}
        {status?.supported && (
          <div className="eda-setup">
            {status.docker === "disconnected" &&
              setup?.phase !== "starting" && (
                <button
                  disabled={disabled}
                  onClick={() => void recover("docker")}
                >
                  <Play size={14} /> {t("edaStartDocker")}
                </button>
              )}
            {status.docker === "ready" &&
              status.installed === false &&
              setup?.phase !== "building" && (
                <button
                  disabled={disabled}
                  onClick={() => void recover("image")}
                >
                  <Hammer size={14} /> {t("edaBuildImage")}
                </button>
              )}
            {recovering && (
              <div role="status">
                <span>
                  {t(
                    setup?.phase === "starting"
                      ? "edaStartingDocker"
                      : "edaBuildingImage",
                  )}
                </span>
                <progress aria-label={t("edaSetupProgress")} />
              </div>
            )}
            {setup?.phase === "failed" && <p role="alert">{setup.error}</p>}
            {setup?.log && (
              <details open={recovering || setup.phase === "failed"}>
                <summary>{t("edaBuildLog")}</summary>
                <pre tabIndex={0}>{setup.log}</pre>
              </details>
            )}
          </div>
        )}
        {error && <p role="alert">{error}</p>}
      </div>
      <footer className="preferences-footer">
        <span />
        <button
          disabled={
            disabled ||
            !status?.supported ||
            draft === null ||
            draft === status.enabled
          }
          onClick={() => void update(true)}
        >
          {t("apply")}
        </button>
      </footer>
    </section>
  );
}
