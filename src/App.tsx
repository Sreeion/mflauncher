import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { check as checkLauncherUpdate } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { LANGUAGES, t as translate, type Lang, type StringKey } from "./i18n";
import "./App.css";

interface Settings {
  server_url: string;
  instance_path: string;
  auto_update: boolean;
  mc_version: string;
  neo_version: string;
  loader: string;
  username: string;
  memory_mb: number;
  memory_min_mb: number;
  jvm_args: string;
  java_path: string;
  modpack_zip: string;
  lang: string;
  invite_code: string;
  auth_token: string;
}

interface FileChange {
  path: string;
  kind: string;
  size: number;
}

interface UpdateSummary {
  version: string;
  current_version: string;
  to_download: FileChange[];
  to_delete: string[];
  unchanged: number;
  up_to_date: boolean;
}

interface Progress {
  current: number;
  total: number;
  message: string;
}

interface NeoForgeStatus {
  installed_version: string | null;
  latest_version: string | null;
  root: string;
}

const DEFAULT_SETTINGS: Settings = {
  server_url: "",
  instance_path: "",
  auto_update: false,
  mc_version: "1.21.1",
  neo_version: "",
  loader: "neoforge",
  username: "Player",
  memory_mb: 8192,
  memory_min_mb: 0,
  jvm_args: "",
  java_path: "",
  modpack_zip: "",
  lang: "ru",
  invite_code: "",
  auth_token: "",
};

const LANG_KEY = "mflauncher-lang";

function loadLang(): Lang {
  const v = localStorage.getItem(LANG_KEY);
  return v === "en" ? "en" : "ru";
}

export default function App() {
  const [settings, setSettings] = useState<Settings>(DEFAULT_SETTINGS);
  const [summary, setSummary] = useState<UpdateSummary | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [busy, setBusy] = useState<
    "check" | "apply" | "install" | "import" | "launch" | "play" | null
  >(null);
  const [status, setStatus] = useState<string>("");
  const [error, setError] = useState<string>("");
  const [nfStatus, setNfStatus] = useState<NeoForgeStatus | null>(null);
  const [zipPath, setZipPath] = useState<string>("");
  const [loaded, setLoaded] = useState(false);
  const [eta, setEta] = useState<string | null>(null);
  const [tab, setTab] = useState<"play" | "settings">("play");
  const [gameRunning, setGameRunning] = useState(false);
  const [updateDismissed, setUpdateDismissed] = useState(false);
  const [initChecking, setInitChecking] = useState(false);
  const [lang, setLang] = useState<Lang>(loadLang);
  const progressBase = useRef<{ total: number; c0: number; t0: number } | null>(
    null
  );
  const rateRef = useRef(0);
  const etaHoldRef = useRef<{ text: string; until: number } | null>(null);

  const t = useCallback(
    (key: StringKey, vars?: Record<string, string | number>) =>
      translate(lang, key, vars),
    [lang]
  );

  function changeLang(l: Lang) {
    setLang(l);
    localStorage.setItem(LANG_KEY, l);
    // Сохраняем язык и в настройках бэкенда — он переведёт прогресс/ошибки
    setSettings((prev) => ({ ...prev, lang: l }));
  }

  function formatSize(bytes: number): string {
    if (bytes < 1024) return `${bytes} ${lang === "en" ? "B" : "Б"}`;
    if (bytes < 1024 * 1024)
      return `${(bytes / 1024).toFixed(1)} ${lang === "en" ? "KB" : "КБ"}`;
    return `${(bytes / 1024 / 1024).toFixed(1)} ${lang === "en" ? "MB" : "МБ"}`;
  }

  function formatEta(seconds: number): string {
    if (!isFinite(seconds) || seconds < 0) return "";
    const s = lang === "en" ? "sec" : "сек";
    const m = lang === "en" ? "min" : "мин";
    const h = lang === "en" ? "h" : "ч";
    if (seconds < 60) return `~${Math.max(1, Math.ceil(seconds))} ${s}`;
    if (seconds < 3600) return `~${Math.max(1, Math.round(seconds / 60))} ${m}`;
    const hh = Math.floor(seconds / 3600);
    const mm = Math.round((seconds % 3600) / 60);
    return `~${hh} ${h} ${mm} ${m}`;
  }

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then((s) => {
        const merged = { ...DEFAULT_SETTINGS, ...s };
        if (!merged.lang) merged.lang = "ru";
        setSettings(merged);
        setZipPath(merged.modpack_zip);
        setStatus("");
        setLoaded(true);
        // Авто-проверка обновлений при запуске (только для сборки с модами).
        // Кнопка «Играть» заблокирована, пока идёт проверка — максимум 30 сек.
        if (
          merged.server_url.trim() !== "" &&
          merged.instance_path.trim() !== "" &&
          merged.loader !== "vanilla" &&
          merged.auth_token.trim() !== ""
        ) {
          setInitChecking(true);
          const initTimer = setTimeout(() => setInitChecking(false), 30000);
          invoke<UpdateSummary>("check_updates")
            .then((r) => {
              setSummary(r);
              if (!r.up_to_date) setUpdateDismissed(false);
            })
            .catch(() => {})
            .finally(() => {
              clearTimeout(initTimer);
              setInitChecking(false);
            });
        }
      })
      .catch((e) => setError(String(e)));
    refreshNeoForgeStatus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Автосохранение дополнительных настроек
  useEffect(() => {
    if (!loaded) return;
    const timer = setTimeout(() => {
      invoke("save_settings", {
        settings: { ...settings, modpack_zip: zipPath },
      }).catch(() => {});
    }, 500);
    return () => clearTimeout(timer);
  }, [settings, zipPath, loaded]);

  const refreshNeoForgeStatus = useCallback(() => {
    invoke<NeoForgeStatus>("get_neoforge_status")
      .then(setNfStatus)
      .catch(() => setNfStatus(null));
  }, []);

  const isCancelErr = (e: unknown) =>
    /отмен|cancel/i.test(String(e));

  const cancelOp = useCallback(() => {
    invoke("cancel_operation").catch(() => {});
    setStatus(t("cancelling"));
  }, [t]);

  const checkSelfUpdate = useCallback(
    async (silent = false) => {
      try {
        const update = await checkLauncherUpdate();
        if (!update) {
          if (!silent) setStatus(t("launcher_up_to_date"));
          return;
        }
        const ok = window.confirm(
          t("launcher_update_confirm", { version: update.version }),
        );
        if (!ok) return;
        setStatus(t("launcher_downloading"));
        await update.downloadAndInstall();
        await relaunch();
      } catch (e) {
        if (!silent) setError(String(e));
      }
    },
    [t],
  );

  // Тихая проверка обновления самого лаунчера при запуске
  useEffect(() => {
    checkSelfUpdate(true);
  }, [checkSelfUpdate]);

  const [inviteInput, setInviteInput] = useState("");
  const [activating, setActivating] = useState(false);
  const activated = settings.auth_token.trim() !== "";

  async function activate() {
    const code = inviteInput.trim();
    if (!code) return;
    setActivating(true);
    setError("");
    try {
      await invoke("activate_invite", { code });
      const s = await invoke<Settings>("get_settings").catch(() => null);
      if (s) setSettings({ ...DEFAULT_SETTINGS, ...s });
      setInviteInput("");
      setStatus(t("activated"));
    } catch (e) {
      setError(String(e));
    } finally {
      setActivating(false);
    }
  }

  useEffect(() => {
    const unlisten = listen<Progress>("update-progress", (event) => {
      const p = event.payload;
      setProgress(p);
      setStatus(p.message);
      // База для оценки ETA: этап = уникальный total
      const now = Date.now();
      if (p.total > 0) {
        const b = progressBase.current;
        if (!b || b.total !== p.total) {
          progressBase.current = { total: p.total, c0: p.current, t0: now };
          rateRef.current = 0;
          setEta(null);
        } else {
          const dt = (now - b.t0) / 1000;
          const dc = p.current - b.c0;
          if (dt > 0.5 && dc > 0) {
            rateRef.current = dc / dt;
          }
        }
      } else {
        progressBase.current = null;
        rateRef.current = 0;
        setEta(null);
      }
    });

    // ETA обновляется каждые 500 мс независимо от событий —
    // проецируем прогресс по текущей скорости. Если значение
    // временно не вычисляется — держим предыдущее ~2 сек,
    // чтобы цифра не мигала.
    const timer = setInterval(() => {
      const b = progressBase.current;
      const rate = rateRef.current;
      let text: string | null = null;
      if (b && rate > 0) {
        const elapsed = (Date.now() - b.t0) / 1000;
        const projected = b.c0 + rate * elapsed;
        const remainItems = b.total - projected;
        text =
          remainItems <= 0
            ? formatEta(0)
            : formatEta(remainItems / rate) || null;
      }
      if (text) {
        etaHoldRef.current = { text, until: Date.now() + 2000 };
        setEta(text);
      } else if (etaHoldRef.current && Date.now() < etaHoldRef.current.until) {
        setEta(etaHoldRef.current.text);
      } else {
        etaHoldRef.current = null;
        setEta(null);
      }
    }, 500);

    return () => {
      clearInterval(timer);
      unlisten.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lang]);

  // Игра завершилась — убираем индикатор «Игра запущена»
  // и стираем последний статус («Запуск Minecraft...» и т.п.)
  useEffect(() => {
    const unlisten = listen("game-exit", () => {
      setGameRunning(false);
      setStatus("");
      setProgress(null);
      setEta(null);
      progressBase.current = null;
      rateRef.current = 0;
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Игра завершилась сразу после запуска — показываем ошибку с хвостом лога
  useEffect(() => {
    const unlisten = listen<string>("game-error", (event) => {
      setError(event.payload);
      setStatus("");
      setProgress(null);
      setEta(null);
      setGameRunning(false);
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  const quickPlay = useCallback(async () => {
    setBusy("play");
    setError("");
    setProgress(null);
    setEta(null);
    progressBase.current = null;
    rateRef.current = 0;
    etaHoldRef.current = null;
    setGameRunning(false);
    setStatus(t("preparing_launch"));
    try {
      await invoke("save_settings", {
        settings: { ...settings, modpack_zip: zipPath },
      });
      await invoke<string>("quick_play");
      setGameRunning(true);
      const s = await invoke<Settings>("get_settings").catch(() => null);
      if (s) {
        setSettings({ ...DEFAULT_SETTINGS, ...s });
        setZipPath(s.modpack_zip);
      }
      refreshNeoForgeStatus();
    } catch (e) {
      if (isCancelErr(e)) setStatus(t("cancelled"));
      else setError(String(e));
    } finally {
      setBusy(null);
      setProgress(null);
    }
  }, [refreshNeoForgeStatus, settings, zipPath, t]);

  const check = useCallback(async () => {
    setBusy("check");
    setError("");
    setProgress(null);
    try {
      const result = await invoke<UpdateSummary>("check_updates");
      setSummary(result);
      if (!result.up_to_date) setUpdateDismissed(false);
      setStatus(
        result.up_to_date
          ? t("build_uptodate")
          : t("update_available", {
              dl: result.to_download.length,
              del: result.to_delete.length,
            }),
      );
      return result;
    } catch (e) {
      setError(String(e));
      return null;
    } finally {
      setBusy(null);
    }
  }, [t]);

  const apply = useCallback(async () => {
    setBusy("apply");
    setError("");
    try {
      const result = await invoke<UpdateSummary>("apply_updates");
      setSummary(result);
      setStatus(t("build_uptodate"));
    } catch (e) {
      if (isCancelErr(e)) setStatus(t("cancelled"));
      else setError(String(e));
    } finally {
      setBusy(null);
      setProgress(null);
    }
  }, [t]);

  async function pickJava() {
    const selected = await open({
      multiple: false,
      filters: [{ name: "Java", extensions: ["exe"] }],
    });
    if (typeof selected === "string") {
      setSettings({ ...settings, java_path: selected });
    }
  }

  async function pickFolder() {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected === "string") {
      setSettings({ ...settings, instance_path: selected });
    }
  }

  async function saveSettings() {
    await invoke("save_settings", {
      settings: { ...settings, modpack_zip: zipPath },
    });
    refreshNeoForgeStatus();
  }

  const configured =
    settings.server_url.trim() !== "" &&
    settings.instance_path.trim() !== "" &&
    settings.auth_token.trim() !== "";
  const progressPercent =
    progress && progress.total > 0
      ? Math.round((progress.current / progress.total) * 100)
      : null;
  const isVanilla = settings.loader === "vanilla";

  return (
    <main className="container">
      <header className="header">
        <div className="brand">
          <span className="logo" aria-hidden>
            ◈
          </span>
          <span className="brand-name">MfLauncher</span>
        </div>
        <nav className="tabs">
          <button
            type="button"
            className={`tab ${tab === "play" ? "active" : ""}`}
            onClick={() => setTab("play")}
          >
            {t("tab_play")}
          </button>
          <button
            type="button"
            className={`tab ${tab === "settings" ? "active" : ""}`}
            onClick={() => setTab("settings")}
          >
            {t("tab_settings")}
          </button>
        </nav>
      </header>

      {tab === "play" ? (
        <>
          {/* Баннер об обновлении сборки */}
          {summary && !summary.up_to_date && !updateDismissed && (
            <section className="card update-banner">
              <div>
                <strong>{t("update_banner_title")}</strong>
                <p className="muted">
                  {t("update_banner_text", {
                    cur: summary.current_version || "—",
                    next: summary.version || "—",
                    dl: summary.to_download.length + summary.to_delete.length,
                  })}
                </p>
              </div>
              <div className="row">
                <button
                  type="button"
                  className="primary"
                  disabled={busy !== null}
                  onClick={apply}
                >
                  {busy === "apply" ? t("updating") : t("update_now")}
                </button>
                <button type="button" onClick={() => setUpdateDismissed(true)}>
                  {t("later")}
                </button>
              </div>
            </section>
          )}

          {/* Главный экран: версия, ник и одна кнопка */}
          <section className="card play-card">
            <div className="row" style={{ justifyContent: "center", gap: 16 }}>
              <label className="field" style={{ width: 220 }}>
                <span>{t("version")}</span>
                <select
                  value={isVanilla ? "vanilla" : "neoforge"}
                  onChange={(e) => {
                    const vanilla = e.target.value === "vanilla";
                    setSettings({
                      ...settings,
                      loader: vanilla ? "vanilla" : "neoforge",
                      mc_version: vanilla ? "26.4" : "1.21.1",
                    });
                  }}
                >
                  <option value="neoforge">{t("ver_mfsurv6")}</option>
                  <option value="vanilla">{t("ver_vanilla")}</option>
                </select>
              </label>
              <label className="field" style={{ flex: 1, maxWidth: 240 }}>
                <span>{t("nickname")}</span>
                <input
                  type="text"
                  placeholder={t("nickname_ph")}
                  value={settings.username}
                  onChange={(e) =>
                    setSettings({ ...settings, username: e.target.value })
                  }
                />
              </label>
            </div>
            {activated ? (
              <>
                <button
                  type="button"
                  className="play-button"
                  disabled={
                    busy !== null ||
                    initChecking ||
                    settings.username.trim() === ""
                  }
                  onClick={quickPlay}
                >
                  {busy === "play"
                    ? t("preparing")
                    : initChecking
                      ? t("initializing")
                      : `▶ ${t("play")}`}
                </button>
                {progressPercent !== null && (
                  <div className="progress">
                    <div
                      className="progress-bar"
                      style={{ width: `${progressPercent}%` }}
                    />
                  </div>
                )}
                {(progress?.message ?? (gameRunning ? t("game_running") : status)) && (
                  <p className="status">
                    {progress?.message ?? (gameRunning ? t("game_running") : status)}
                  </p>
                )}
                {progress && eta && <p className="eta">{eta}</p>}
                {busy !== null && (
                  <button
                    type="button"
                    className="cancel-button"
                    onClick={cancelOp}
                  >
                    ✖ {t("cancel")}
                  </button>
                )}
              </>
            ) : (
              <div className="invite-box">
                <p className="invite-hint">{t("invite_hint")}</p>
                <div className="row" style={{ justifyContent: "center", gap: 10 }}>
                  <input
                    type="text"
                    className="invite-input"
                    placeholder={t("invite_ph")}
                    value={inviteInput}
                    onChange={(e) => setInviteInput(e.target.value)}
                    onKeyDown={(e) => e.key === "Enter" && activate()}
                  />
                  <button
                    type="button"
                    className="play-button invite-button"
                    disabled={activating || inviteInput.trim() === ""}
                    onClick={activate}
                  >
                    {activating ? t("activating") : t("activate")}
                  </button>
                </div>
                {status && <p className="status">{status}</p>}
              </div>
            )}
          </section>

          {error && (
            <section className="card error">
              <h2>{t("error")}</h2>
              <p>{error}</p>
            </section>
          )}
        </>
      ) : (
        <section className="card">
          <h2>{t("tab_settings")}</h2>

          <div className="row" style={{ justifyContent: "flex-end" }}>
            <label className="field" style={{ width: 160, marginBottom: 0 }}>
              <span>{t("language")}</span>
              <select value={lang} onChange={(e) => changeLang(e.target.value as Lang)}>
                {LANGUAGES.map((l) => (
                  <option key={l.id} value={l.id}>
                    {l.label}
                  </option>
                ))}
              </select>
            </label>
          </div>

          <h3>{t("game_params")}</h3>
          <div className="row">
            <label className="field" style={{ flex: 1 }}>
              <span>
                {t("ram_min")}: {settings.memory_min_mb || settings.memory_mb}{" "}
                {lang === "en" ? "MB" : "МБ"}
              </span>
              <input
                type="range"
                min={1024}
                max={32768}
                step={512}
                value={settings.memory_min_mb || settings.memory_mb}
                onChange={(e) =>
                  setSettings({
                    ...settings,
                    memory_min_mb: parseInt(e.target.value) || 0,
                  })
                }
              />
            </label>
            <label className="field" style={{ flex: 1 }}>
              <span>
                {t("ram_max")}: {settings.memory_mb} {lang === "en" ? "MB" : "МБ"}
              </span>
              <input
                type="range"
                min={1024}
                max={32768}
                step={512}
                value={settings.memory_mb}
                onChange={(e) =>
                  setSettings({
                    ...settings,
                    memory_mb: parseInt(e.target.value) || 1024,
                  })
                }
              />
            </label>
          </div>
          <p className="muted" style={{ marginTop: -6, marginBottom: 12 }}>
            {t("ram_hint")}
          </p>
          <div className="row">
            <label className="field" style={{ flex: 1 }}>
              <span>{t("instances_dir")}</span>
              <input
                type="text"
                placeholder={t("instances_dir_ph")}
                value={settings.instance_path}
                onChange={(e) =>
                  setSettings({ ...settings, instance_path: e.target.value })
                }
              />
            </label>
            <button type="button" onClick={pickFolder}>
              {t("browse")}
            </button>
          </div>
          <label className="field">
            <span>{t("jvm_args")}</span>
            <input
              type="text"
              value={settings.jvm_args}
              onChange={(e) =>
                setSettings({ ...settings, jvm_args: e.target.value })
              }
            />
          </label>
          <div className="row">
            <label className="field" style={{ flex: 1 }}>
              <span>{t("java_path")}</span>
              <input
                type="text"
                placeholder={t("auto")}
                value={settings.java_path}
                onChange={(e) =>
                  setSettings({ ...settings, java_path: e.target.value })
                }
              />
            </label>
            <button type="button" onClick={pickJava}>
              {t("browse")}
            </button>
          </div>

          {!isVanilla && (
            <>
              <h3>{t("modpack")}</h3>
              <p className="muted" style={{ fontSize: 13 }}>
                {t("neoforge_status", {
                  v: nfStatus?.installed_version ?? "—",
                  root: nfStatus?.root ?? "—",
                })}
              </p>
            </>
          )}

          {!isVanilla && (
            <>
              <h3>{t("server_updates")}</h3>
              <label className="checkbox">
                <input
                  type="checkbox"
                  checked={settings.auto_update}
                  onChange={(e) =>
                    setSettings({ ...settings, auto_update: e.target.checked })
                  }
                />
                {t("auto_update")}
              </label>
              <div className="row actions">
                <button
                  type="button"
                  className="primary"
                  disabled={!configured || busy !== null || initChecking}
                  onClick={async () => {
                    await saveSettings();
                    await check();
                  }}
                >
                  {busy === "check" ? t("checking") : t("check_updates")}
                </button>
                <button
                  type="button"
                  disabled={!summary || summary.up_to_date || busy !== null}
                  onClick={apply}
                >
                  {busy === "apply" ? t("updating") : t("install_update")}
                </button>
                <button
                  type="button"
                  onClick={() => checkSelfUpdate(false)}
                >
                  {t("launcher_check")}
                </button>
              </div>

              {status && !gameRunning && <p className="status">{status}</p>}

              {summary && (
                <div>
                  <p className="muted">
                    {t("pack_version", {
                      v: summary.version || t("no_version"),
                    })}{" "}
                    —{" "}
                    {summary.up_to_date ? t("uptodate") : t("has_changes")}
                    {!summary.up_to_date && (
                      <>
                        {" "}
                        · {t("to_download")}: {summary.to_download.length} ·{" "}
                        {t("to_delete")}: {summary.to_delete.length}
                      </>
                    )}
                  </p>
                  <ul className="file-list">
                    {summary.to_download.map((f) => (
                      <li key={f.path}>
                        <span
                          className={`badge ${f.kind === "new" ? "new" : "changed"}`}
                        >
                          {f.kind === "new" ? t("badge_new") : t("badge_changed")}
                        </span>{" "}
                        {f.path}{" "}
                        <span className="muted">({formatSize(f.size)})</span>
                      </li>
                    ))}
                    {summary.to_delete.map((p) => (
                      <li key={p}>
                        <span className="badge delete">{t("badge_delete")}</span>{" "}
                        {p}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </>
          )}
        </section>
      )}
    </main>
  );
}
