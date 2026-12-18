use serde::{Deserialize, Serialize};
use serde_json::json;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{LazyLock, RwLock};
use futures_util::StreamExt;
use tauri::{AppHandle, Emitter, Manager};

/// Язык интерфейса: "ru" (по умолчанию) или "en".
/// Синхронизируется с настройками при каждом load_settings/save_settings.
static UI_LANG: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new("ru".to_string()));

fn ui_lang() -> String {
    UI_LANG.read().map(|l| l.clone()).unwrap_or_else(|_| "ru".into())
}

fn set_ui_lang(lang: &str) {
    if let Ok(mut l) = UI_LANG.write() {
        *l = if lang.trim() == "en" { "en".into() } else { "ru".into() };
    }
}

/// Выбор строки по языку интерфейса.
fn tr(ru: &str, en: &str) -> String {
    if ui_lang() == "en" {
        en.to_string()
    } else {
        ru.to_string()
    }
}

const MANAGED_DIRS: &[&str] = &[
    "mods",
    "config",
    "kubejs",
    "defaultconfigs",
    "resourcepacks",
    "shaderpacks",
];

const SNAPSHOT_FILE: &str = "applied_manifest.json";
const NEOFORGE_MAVEN_METADATA: &str =
    "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml";
const LIBRARIES_BASE: &str = "https://libraries.minecraft.net";
const RESOURCES_BASE: &str = "https://resources.download.minecraft.net";
/// Сколько файлов качаем одновременно (обновления сборки и ассеты)
const DOWNLOAD_CONCURRENCY: usize = 16;
const DEFAULT_MC_VERSION: &str = "1.21.1";
const DEFAULT_VANILLA_VERSION: &str = "26.4";
const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
/// Adoptium API: последний GA-сбор JRE для Windows x64
const ADOPTIUM_JRE_URL: &str =
    "https://api.adoptium.net/v3/binary/latest/{ver}/ga/windows/x64/jre/hotspot/normal/eclipse";
/// Сборка по умолчанию для первого запуска (тестовая).
const DEFAULT_MODPACK_ZIP: &str =
    r"C:\Users\shishka\Desktop\LauncherMf\Sborka\mfsurv6-betatest.zip";

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Settings {
    server_url: String,
    instance_path: String,
    auto_update: bool,
    mc_version: String,
    neo_version: String, // пусто = последняя доступная
    /// "neoforge" (по умолчанию) или "vanilla" — чистый Minecraft без модов
    loader: String,
    username: String,
    memory_mb: u32,
    /// Минимальная память (Xms); 0 = как максимум (memory_mb)
    memory_min_mb: u32,
    jvm_args: String,
    /// Путь к своему java.exe/javaw.exe (пусто = авто)
    java_path: String,
    modpack_zip: String,
    /// Язык интерфейса: "ru" или "en"
    lang: String,
    /// Введённый инвайт-код
    invite_code: String,
    /// Токен устройства, выданный сервером после активации кода
    auth_token: String,
}

impl Settings {
    fn mc_version(&self) -> &str {
        if self.mc_version.trim().is_empty() {
            DEFAULT_MC_VERSION
        } else {
            self.mc_version.trim()
        }
    }

    fn is_vanilla(&self) -> bool {
        self.loader.trim() == "vanilla"
    }

    fn username(&self) -> &str {
        if self.username.trim().is_empty() {
            "Player"
        } else {
            self.username.trim()
        }
    }

    fn memory_mb(&self) -> u32 {
        if self.memory_mb == 0 {
            4096
        } else {
            self.memory_mb
        }
    }

    fn memory_min_mb(&self) -> u32 {
        if self.memory_min_mb == 0 {
            self.memory_mb()
        } else {
            self.memory_min_mb
        }
    }
}

#[derive(Deserialize)]
struct ManifestFile {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    version: String,
    files: Vec<ManifestFile>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Snapshot {
    version: String,
    files: Vec<String>,
}

#[derive(Serialize)]
struct FileChange {
    path: String,
    kind: String, // "new" | "changed"
    size: u64,
}

#[derive(Serialize)]
struct UpdateSummary {
    version: String,
    /// Текущая установленная версия сборки (из снимка, "" если неизвестно)
    current_version: String,
    to_download: Vec<FileChange>,
    to_delete: Vec<String>,
    unchanged: usize,
    up_to_date: bool,
}

// ---------- Настройки и снимки ----------

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| tr(&format!("Не удалось получить папку данных: {e}"), &format!("Failed to get data directory: {e}")))?;
    // Миграция со старого идентификатора com.shishka.mflauncher
    if !dir.exists() {
        if let Some(parent) = dir.parent() {
            let old = parent.join("com.shishka.mflauncher");
            if old.is_dir() {
                let _ = std::fs::rename(&old, &dir);
            }
        }
    }
    Ok(dir)
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("settings.json"))
}

fn snapshot_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join(SNAPSHOT_FILE))
}

/// Дефолтные настройки для первого запуска (settings.json ещё нет)
fn default_settings() -> Settings {
    Settings {
        server_url: "https://mf-dist.sreeionreal.workers.dev".to_string(),
        mc_version: DEFAULT_MC_VERSION.to_string(),
        loader: "neoforge".to_string(),
        username: "Player".to_string(),
        memory_mb: 8192,
        lang: "ru".to_string(),
        ..Settings::default()
    }
}

fn load_settings(app: &AppHandle) -> Result<Settings, String> {
    let path = settings_path(app)?;
    if !path.exists() {
        // Создаём settings.json с дефолтами при первом запуске
        let settings = default_settings();
        let _ = save_settings_file(app, &settings);
        return Ok(settings);
    }
    let data = std::fs::read_to_string(&path)
        .map_err(|e| tr(&format!("Не удалось прочитать настройки: {e}"), &format!("Failed to read settings: {e}")))?;
    let mut settings: Settings =
        serde_json::from_str(&data).map_err(|e| tr(&format!("Повреждён файл настроек: {e}"), &format!("Settings file is corrupted: {e}")))?;
    // Пути в настройках могли ссылаться на старый идентификатор
    settings.instance_path = settings
        .instance_path
        .replace("com.shishka.mflauncher", ".mflauncher");
    // Если путь указывает на конкретный инстанс (mc-*/vanilla-*/mfsurv6),
    // поднимаемся до контейнера instances — подпапка восстановится в instance_dir()
    let p = Path::new(settings.instance_path.trim());
    if p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.starts_with("mc-") || n.starts_with("vanilla-") || n == "mfsurv6"
    }) {
        if let Some(parent) = p.parent() {
            settings.instance_path = parent.display().to_string();
        }
    }
    set_ui_lang(&settings.lang);
    sync_auth(&settings);
    Ok(settings)
}

fn save_settings_file(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    set_ui_lang(&settings.lang);
    let path = settings_path(app)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&path, data).map_err(|e| tr(&format!("Не удалось сохранить настройки: {e}"), &format!("Failed to save settings: {e}")))
}

fn load_snapshot(app: &AppHandle) -> Snapshot {
    let Ok(path) = snapshot_path(app) else {
        return Snapshot {
            version: String::new(),
            files: Vec::new(),
        };
    };
    if !path.exists() {
        return Snapshot {
            version: String::new(),
            files: Vec::new(),
        };
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or(Snapshot {
            version: String::new(),
            files: Vec::new(),
        })
}

fn save_snapshot(app: &AppHandle, manifest: &Manifest) -> Result<(), String> {
    let path = snapshot_path(app)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let snapshot = Snapshot {
        version: manifest.version.clone(),
        files: manifest.files.iter().map(|f| f.path.clone()).collect(),
    };
    let data = serde_json::to_string_pretty(&snapshot).map_err(|e| e.to_string())?;
    std::fs::write(&path, data).map_err(|e| tr(&format!("Не удалось сохранить снимок: {e}"), &format!("Failed to save snapshot: {e}")))
}

// ---------- Синхронизация сборки ----------

fn normalize_rel_path(path: &str) -> Option<String> {
    let p = path.replace('\\', "/");
    let trimmed = p.trim_matches('/');
    if trimmed.is_empty()
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn is_managed(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|d| MANAGED_DIRS.contains(&d))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| tr(&format!("Не удалось открыть файл: {e}"), &format!("Failed to open file: {e}")))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).map_err(|e| tr(&format!("Ошибка чтения файла: {e}"), &format!("File read error: {e}")))?;
    Ok(format!("{:x}", hasher.finalize()))
}

async fn fetch_manifest(client: &reqwest::Client, base: &str) -> Result<Manifest, String> {
    let url = format!("{}/manifest.json", base.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| tr(&format!("Не удалось загрузить manifest.json: {e}"), &format!("Failed to download manifest.json: {e}")))?;
    if !resp.status().is_success() {
        return Err(tr(&format!("Сервер вернул {} для manifest.json", resp.status()), &format!("Server returned {} for manifest.json", resp.status())));
    }
    resp.json::<Manifest>()
        .await
        .map_err(|e| tr(&format!("Некорректный manifest.json: {e}"), &format!("Invalid manifest.json: {e}")))
}

// ---------- Кэш хешей файлов ----------
// Чтобы не пересчитывать SHA-256 всех файлов при каждой проверке
// обновлений: если размер и mtime не менялись — хеш берём из кэша.

#[derive(Serialize, Deserialize, Clone)]
struct HashCacheEntry {
    size: u64,
    /// mtime в миллисекундах от UNIX-эпохи
    mtime: u64,
    sha256: String,
}

fn hash_cache_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("hash_cache.json"))
}

fn load_hash_cache(app: &AppHandle) -> HashMap<String, HashCacheEntry> {
    hash_cache_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default()
}

fn save_hash_cache(app: &AppHandle, cache: &HashMap<String, HashCacheEntry>) {
    if let Ok(path) = hash_cache_path(app) {
        if let Ok(data) = serde_json::to_string(cache) {
            let _ = std::fs::write(path, data);
        }
    }
}

fn file_mtime_millis(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn build_summary(
    app: &AppHandle,
    manifest: &Manifest,
    instance: &Path,
) -> Result<UpdateSummary, String> {
    let snapshot = load_snapshot(app);
    let instance_key = instance.display().to_string();
    let mut cache = load_hash_cache(app);
    let mut cache_dirty = false;
    let new_paths: HashSet<String> = manifest
        .files
        .iter()
        .map(|f| f.path.clone())
        .collect();

    let mut to_download = Vec::new();
    let mut unchanged = 0usize;

    for file in &manifest.files {
        let Some(rel) = normalize_rel_path(&file.path) else {
            continue;
        };
        if !is_managed(&rel) {
            continue;
        }
        let local = instance.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let meta = std::fs::metadata(&local).ok().filter(|m| m.is_file() && m.len() == file.size);
        let matches_manifest = match meta {
            Some(meta) => {
                let mtime = file_mtime_millis(&meta);
                let key = format!("{instance_key}|{rel}");
                // Хеш из кэша, если размер и mtime не менялись
                let local_hash = match cache.get(&key) {
                    Some(e) if e.size == meta.len() && e.mtime == mtime => {
                        Some(e.sha256.clone())
                    }
                    _ => sha256_file(&local).ok().map(|h| {
                        cache.insert(
                            key,
                            HashCacheEntry {
                                size: meta.len(),
                                mtime,
                                sha256: h.clone(),
                            },
                        );
                        cache_dirty = true;
                        h
                    }),
                };
                local_hash
                    .map(|h| h.eq_ignore_ascii_case(&file.sha256))
                    .unwrap_or(false)
            }
            None => false,
        };

        if matches_manifest {
            unchanged += 1;
        } else {
            let kind = if local.exists() { "changed" } else { "new" };
            to_download.push(FileChange {
                path: file.path.clone(),
                kind: kind.to_string(),
                size: file.size,
            });
        }
    }

    if cache_dirty {
        save_hash_cache(app, &cache);
    }

    // Удаляем только те файлы, которые лаунчер ставил раньше (есть в снимке),
    // но которых больше нет в новой сборке.
    let mut to_delete = Vec::new();
    for old in &snapshot.files {
        if !new_paths.contains(old) && is_managed(old) {
            let local = instance.join(old.replace('/', std::path::MAIN_SEPARATOR_STR));
            if local.exists() {
                to_delete.push(old.clone());
            }
        }
    }

    Ok(UpdateSummary {
        version: manifest.version.clone(),
        current_version: snapshot.version.clone(),
        up_to_date: to_download.is_empty() && to_delete.is_empty(),
        to_download,
        to_delete,
        unchanged,
    })
}

/// Percent-encode пути для URL: кодирует каждый сегмент,
/// оставляя только unreserved символы (пробелы, '+' и т.д. ломают запрос).
fn url_encode_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for b in seg.bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        out.push(b as char)
                    }
                    _ => out.push_str(&format!("%{b:02X}")),
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// HTTP-клиент с таймаутами: без них зависшее соединение вешает
/// скачивание навсегда. Total-таймаут 10 мин — на случай больших jar'ов.
fn http_client() -> reqwest::Client {
    // Заголовки авторизации для сервера обновлений (Worker)
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(guard) = AUTH_TOKEN.read() {
        if let Some(token) = guard.as_ref() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(token) {
                headers.insert("X-Auth-Token", v);
            }
        }
    }
    if let Ok(v) = reqwest::header::HeaderValue::from_str(device_id()) {
        headers.insert("X-Device-Id", v);
    }
    reqwest::Client::builder()
        .user_agent("MfLauncher/0.1")
        .default_headers(headers)
        // HTTP/1.1: надёжнее через прокси/антивирусный TLS-перехват,
        // h2 иногда подвисает на таких соединениях
        .http1_only()
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn emit_progress(app: &AppHandle, current: usize, total: usize, message: &str) {
    let _ = app.emit(
        "update-progress",
        serde_json::json!({
            "current": current,
            "total": total,
            "message": message,
        }),
    );
}

// ---------- HWID и авторизация ----------

/// Стабильный ID устройства: SHA-256 от MachineGuid + UUID системы + серийника тома.
static DEVICE_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// Токен активации из settings — http_client подставляет его в заголовки
static AUTH_TOKEN: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

fn sha256_hex(data: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn device_id() -> &'static str {
    DEVICE_ID.get_or_init(|| {
        let mut parts: Vec<String> = Vec::new();
        // MachineGuid — уникальный ID установки Windows
        if let Some(out) = run_capture(
            "reg",
            &[
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ],
        ) {
            if let Some(v) = out
                .lines()
                .find(|l| l.contains("MachineGuid"))
                .and_then(|l| l.split_whitespace().last())
            {
                parts.push(v.to_string());
            }
        }
        // UUID материнской платы/системы
        if let Some(uuid) = run_capture(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_ComputerSystemProduct).UUID",
            ],
        ) {
            parts.push(uuid);
        }
        // Серийный номер системного тома
        if let Some(vol) = run_capture("cmd", &["/c", "vol", "C:"]) {
            parts.push(vol);
        }
        sha256_hex(&parts.join("|"))
    })
}

fn sync_auth(settings: &Settings) {
    let token = if settings.auth_token.trim().is_empty() {
        None
    } else {
        Some(settings.auth_token.trim().to_string())
    };
    if let Ok(mut guard) = AUTH_TOKEN.write() {
        *guard = token;
    }
}

#[tauri::command]
async fn activate_invite(app: AppHandle, code: String) -> Result<(), String> {
    let mut settings = load_settings(&app)?;
    if settings.server_url.trim().is_empty() {
        return Err(tr("Не указан URL сервера", "Server URL is not set"));
    }
    let client = http_client();
    let url = format!("{}/activate", settings.server_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "code": code.trim(),
            "hwid": device_id(),
        }))
        .send()
        .await
        .map_err(|e| tr(&format!("Не удалось связаться с сервером: {e}"), &format!("Failed to reach server: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let raw = resp.text().await.unwrap_or_default();
        let err = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
            .unwrap_or_else(|| {
                tr(
                    &format!("Ошибка сервера {status}: {}", &raw[..raw.len().min(200)]),
                    &format!("Server error {status}: {}", &raw[..raw.len().min(200)]),
                )
            });
        return Err(match err.as_str() {
            "invalid_code" => tr("Неверный инвайт-код", "Invalid invite code"),
            "bound_other_device" => tr(
                "Код уже привязан к другому устройству",
                "Code is already bound to another device",
            ),
            "missing_fields" | "bad_request" => tr("Некорректный запрос", "Bad request"),
            _ => err,
        });
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| tr(&format!("Некорректный ответ сервера: {e}"), &format!("Invalid server response: {e}")))?;
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| tr("Сервер не вернул токен", "Server did not return a token"))?
        .to_string();
    settings.invite_code = code.trim().to_string();
    settings.auth_token = token;
    save_settings_file(&app, &settings)?;
    sync_auth(&settings);
    Ok(())
}

// ---------- Отмена операций ----------

static CANCEL_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn reset_cancel() {
    CANCEL_REQUESTED.store(false, std::sync::atomic::Ordering::Relaxed);
}

fn check_cancel() -> Result<(), String> {
    if CANCEL_REQUESTED.load(std::sync::atomic::Ordering::Relaxed) {
        Err(tr("Загрузка отменена", "Download cancelled"))
    } else {
        Ok(())
    }
}

#[tauri::command]
fn cancel_operation() {
    CANCEL_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Папка конкретного инстанса. `instance_path` может указывать либо на сам
/// инстанс (если внутри есть versions/ или mods/), либо на контейнер
/// «instances», внутри которого каждая версия лежит в своей папке mc-*.
fn instance_dir(settings: &Settings) -> PathBuf {
    let base = PathBuf::from(settings.instance_path.trim());
    if base.join("versions").is_dir() || base.join("mods").is_dir() {
        return base;
    }
    // Инстанс сборки Mf Surv 6 называется просто mfsurv6,
    // ваниль — vanilla-<версия>
    let name = if settings.is_vanilla() {
        format!("vanilla-{}", settings.mc_version())
    } else {
        "mfsurv6".to_string()
    };
    base.join(name)
}

fn require_instance(settings: &Settings) -> Result<(PathBuf, PathBuf), String> {
    if settings.instance_path.is_empty() {
        return Err(tr("Не указана папка инстансов в настройках", "Instances folder is not set in settings"));
    }
    let base = PathBuf::from(settings.instance_path.trim());
    // Папки инстансов может не быть (первый запуск / очистка) — создаём
    std::fs::create_dir_all(&base).map_err(|e| {
        tr(
            &format!("Не удалось создать папку инстансов: {e}"),
            &format!("Failed to create instances folder: {e}"),
        )
    })?;
    let instance = instance_dir(settings);
    // Миграция: старый инстанс mc-<ver> переименовываем в mfsurv6
    if !instance.exists() && !settings.is_vanilla() {
        let legacy = base.join(format!("mc-{}", settings.mc_version()));
        if legacy.is_dir() {
            let _ = std::fs::rename(&legacy, &instance);
        }
    }
    std::fs::create_dir_all(&instance)
        .map_err(|e| tr(&format!("Не удалось создать папку инстанса: {e}"), &format!("Failed to create instance folder: {e}")))?;
    Ok((instance.clone(), minecraft_root(&instance)))
}

/// Определяет корень .minecraft по пути инстанса:
/// - если внутри есть папка versions/ — это корень;
/// - если инстанс лежит в versions/<name> — корень на два уровня выше;
/// - иначе поднимаемся вверх до папки, содержащей versions/.
fn minecraft_root(instance: &Path) -> PathBuf {
    if instance.join("versions").is_dir() {
        return instance.to_path_buf();
    }
    if instance
        .parent()
        .is_some_and(|p| p.file_name().is_some_and(|n| n == "versions"))
    {
        if let Some(root) = instance.parent().and_then(|p| p.parent()) {
            return root.to_path_buf();
        }
    }
    for ancestor in instance.ancestors() {
        if ancestor.join("versions").is_dir() {
            return ancestor.to_path_buf();
        }
    }
    instance.to_path_buf()
}

// ---------- Команды синхронизации ----------

#[tauri::command]
fn get_settings(app: AppHandle) -> Result<Settings, String> {
    load_settings(&app)
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    save_settings_file(&app, &settings)
}

#[tauri::command]
async fn check_updates(app: AppHandle) -> Result<UpdateSummary, String> {
    let settings = load_settings(&app)?;
    if settings.server_url.is_empty() {
        return Err(tr("Не указан URL сервера в настройках", "Server URL is not set in settings"));
    }
    let (instance, _) = require_instance(&settings)?;

    let client = http_client();
    let manifest = fetch_manifest(&client, &settings.server_url).await?;
    build_summary(&app, &manifest, &instance)
}

#[tauri::command]
async fn apply_updates(app: AppHandle) -> Result<UpdateSummary, String> {
    reset_cancel();
    let settings = load_settings(&app)?;
    if settings.server_url.is_empty() {
        return Err(tr("Не указан URL сервера в настройках", "Server URL is not set in settings"));
    }
    let (instance, _) = require_instance(&settings)?;

    let client = http_client();
    let manifest = fetch_manifest(&client, &settings.server_url).await?;
    let summary = build_summary(&app, &manifest, &instance)?;

    if summary.up_to_date {
        emit_progress(&app, 0, 0, &tr("Сборка актуальна, обновлений нет", "Pack is up to date, no updates"));
        return Ok(summary);
    }

    let base = settings.server_url.trim_end_matches('/').to_string();
    let total = summary.to_download.len() + summary.to_delete.len();

    // Готовим задачи скачивания
    struct DlTask {
        url: String,
        local: PathBuf,
        sha256: String,
        label: String,
    }
    let mut tasks = Vec::new();
    for change in &summary.to_download {
        let file = manifest
            .files
            .iter()
            .find(|f| f.path == change.path)
            .ok_or_else(|| tr(&format!("Файл {} пропал из манифеста", change.path), &format!("File {} disappeared from the manifest", change.path)))?;
        let rel = normalize_rel_path(&file.path)
            .ok_or_else(|| tr(&format!("Недопустимый путь в манифесте: {}", file.path), &format!("Invalid path in manifest: {}", file.path)))?;
        if !is_managed(&rel) {
            continue;
        }
        let local = instance.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        tasks.push(DlTask {
            url: format!("{base}/{}", url_encode_path(&rel)),
            local,
            sha256: file.sha256.clone(),
            label: rel,
        });
    }

    // Скачиваем параллельно (8 потоков) — последовательная загрузка
    // тысяч мелких файлов слишком медленная
    let client = std::sync::Arc::new(client);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let results: Vec<Result<(), String>> = futures_util::stream::iter(tasks.into_iter().map(|t| {
        let client = client.clone();
        let done = done.clone();
        let app = app.clone();
        async move {
            check_cancel()?;
            let label = t.label.clone();
            emit_progress(&app, done.load(std::sync::atomic::Ordering::Relaxed), total, &tr(&format!("Скачивание: {label}"), &format!("Downloading: {label}")));
            let resp = client
                .get(&t.url)
                .send()
                .await
                .map_err(|e| tr(&format!("Не удалось скачать {label}: {e}"), &format!("Failed to download {label}: {e}")))?;
            if !resp.status().is_success() {
                return Err(tr(&format!("Сервер вернул {} для {label}", resp.status()), &format!("Server returned {} for {label}", resp.status())));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| tr(&format!("Ошибка чтения {label}: {e}"), &format!("Read error for {label}: {e}")))?;

            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let hash = format!("{:x}", hasher.finalize());
            if !hash.eq_ignore_ascii_case(&t.sha256) {
                return Err(tr(&format!("Хеш не совпал для {label} — файл повреждён или подменён"), &format!("Hash mismatch for {label} — file is corrupted or tampered")));
            }

            if let Some(parent) = t.local.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let tmp = t.local.with_extension("part");
            std::fs::write(&tmp, &bytes).map_err(|e| tr(&format!("Не удалось записать {label}: {e}"), &format!("Failed to write {label}: {e}")))?;
            std::fs::rename(&tmp, &t.local).or_else(|_| {
                std::fs::copy(&tmp, &t.local).map(|_| std::fs::remove_file(&tmp).unwrap_or(()))
            })
            .map_err(|e| tr(&format!("Не удалось установить {label}: {e}"), &format!("Failed to install {label}: {e}")))?;

            done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }
    }))
    .buffer_unordered(DOWNLOAD_CONCURRENCY)
    .collect()
    .await;

    // Если были ошибки — возвращаем первую (частично скачанные файлы
    // просто докачаются при следующем запуске)
    if let Some(Err(e)) = results.into_iter().find(|r| r.is_err()) {
        return Err(e);
    }
    let done_count = done.load(std::sync::atomic::Ordering::Relaxed);
    let mut deleted = 0usize;

    // Удаление файлов, исчезнувших из сборки
    for old in &summary.to_delete {
        check_cancel()?;
        let local = instance.join(old.replace('/', std::path::MAIN_SEPARATOR_STR));
        emit_progress(&app, done_count + deleted, total, &tr(&format!("Удаление: {old}"), &format!("Removing: {old}")));
        if local.exists() {
            std::fs::remove_file(&local).map_err(|e| tr(&format!("Не удалось удалить {old}: {e}"), &format!("Failed to delete {old}: {e}")))?;
        }
        deleted += 1;
    }

    save_snapshot(&app, &manifest)?;
    emit_progress(&app, done_count + deleted, total, &tr("Обновление завершено", "Update finished"));
    // Помечаем summary актуальным — фронт скроет плашку обновления
    let mut summary = summary;
    summary.up_to_date = true;
    summary.to_download.clear();
    summary.to_delete.clear();
    Ok(summary)
}

// ---------- NeoForge ----------

/// Префикс версий NeoForge (loader) для версии Minecraft.
/// 1.21.1 -> "21.1.", 1.21 -> "21.0.", 1.20.4 -> "20.4."
fn loader_prefix(mc_version: &str) -> String {
    let parts: Vec<&str> = mc_version.split('.').collect();
    if parts.len() >= 2 {
        if parts.len() >= 3 {
            format!("{}.{}.", parts[1], parts[2])
        } else {
            format!("{}.0.", parts[1])
        }
    } else {
        format!("{mc_version}.")
    }
}

fn parse_version_nums(s: &str) -> Option<Vec<u32>> {
    s.split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect()
}

fn parse_latest_neoforge_version(metadata_xml: &str, prefix: &str) -> Option<String> {
    let mut best: Option<Vec<u32>> = None;
    for part in metadata_xml.split("<version>").skip(1) {
        let Some(ver) = part.split("</version>").next() else {
            continue;
        };
        let ver = ver.trim();
        if !ver.starts_with(prefix) {
            continue;
        }
        let Some(nums) = parse_version_nums(ver) else {
            continue;
        };
        if best.as_ref().is_none_or(|b| nums > *b) {
            best = Some(nums);
        }
    }
    best.map(|nums| {
        nums.iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(".")
    })
}

async fn fetch_latest_neoforge_version(
    client: &reqwest::Client,
    mc_version: &str,
) -> Result<String, String> {
    let resp = client
        .get(NEOFORGE_MAVEN_METADATA)
        .send()
        .await
        .map_err(|e| tr(&format!("Не удалось получить список версий NeoForge: {e}"), &format!("Failed to get NeoForge version list: {e}")))?;
    if !resp.status().is_success() {
        return Err(tr(&format!("Maven NeoForged вернул {}", resp.status()), &format!("NeoForged Maven returned {}", resp.status())));
    }
    let xml = resp
        .text()
        .await
        .map_err(|e| tr(&format!("Ошибка чтения метаданных: {e}"), &format!("Metadata read error: {e}")))?;
    let prefix = loader_prefix(mc_version);
    parse_latest_neoforge_version(&xml, &prefix).ok_or_else(|| {
        tr(&format!("Не найдена версия NeoForge для Minecraft {mc_version}"), &format!("NeoForge version for Minecraft {mc_version} not found"))
    })
}

/// Ищет установленную версию NeoForge для данной версии Minecraft:
/// читает versions/neoforge-*/<name>.json и проверяет inheritsFrom.
fn find_installed_neoforge(root: &Path, mc_version: &str) -> Option<String> {
    let versions_dir = root.join("versions");
    let entries = std::fs::read_dir(&versions_dir).ok()?;
    let mut best: Option<(Vec<u32>, String)> = None;
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("neoforge-") {
            continue;
        }
        let json_path = entry.path().join(format!("{name}.json"));
        let Ok(data) = std::fs::read_to_string(&json_path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) else {
            continue;
        };
        let inherits = json
            .get("inheritsFrom")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if inherits != mc_version {
            continue;
        }
        let loader_ver = name.trim_start_matches("neoforge-");
        let Some(nums) = parse_version_nums(loader_ver) else {
            continue;
        };
        if best.as_ref().is_none_or(|(b, _)| nums > *b) {
            best = Some((nums, name.to_string()));
        }
    }
    best.map(|(_, name)| name.trim_start_matches("neoforge-").to_string())
}

fn check_java() -> Result<String, String> {
    let output = Command::new("java")
        .arg("-version")
        .output()
        .map_err(|_| tr("Java не найдена. Установите JDK/JRE 21+ и добавьте java в PATH", "Java not found. Install JDK/JRE 21+ and add java to PATH"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = format!("{stderr}{stdout}");
    let version = text.split('"').nth(1).map(|s| s.to_string()).unwrap_or_else(|| tr("неизвестная", "unknown"));
    Ok(version)
}

#[derive(Serialize)]
struct NeoForgeStatus {
    installed_version: Option<String>,
    latest_version: Option<String>,
    root: String,
}

async fn neoforge_status_for(
    _app: &AppHandle,
    settings: &Settings,
) -> Result<NeoForgeStatus, String> {
    let mc = settings.mc_version().to_string();
    let (_, root) = require_instance(settings)?;
    let client = http_client();
    let latest_version = if settings.neo_version.trim().is_empty() {
        fetch_latest_neoforge_version(&client, &mc).await.ok()
    } else {
        Some(settings.neo_version.trim().to_string())
    };
    Ok(NeoForgeStatus {
        installed_version: find_installed_neoforge(&root, &mc),
        latest_version,
        root: root.display().to_string(),
    })
}

#[tauri::command]
async fn get_neoforge_status(app: AppHandle) -> Result<NeoForgeStatus, String> {
    let settings = load_settings(&app)?;
    neoforge_status_for(&app, &settings).await
}

async fn install_neoforge_for(
    app: &AppHandle,
    settings: &Settings,
) -> Result<NeoForgeStatus, String> {
    let mc = settings.mc_version().to_string();
    let (_, root) = require_instance(settings)?;

    emit_progress(app, 0, 4, &tr("Проверка Java...", "Checking Java..."));
    let java_version = check_java()?;
    emit_progress(app, 1, 4, &tr(&format!("Найдена Java {java_version}"), &format!("Found Java {java_version}")));

    let client = http_client();
    let nf_version = if settings.neo_version.trim().is_empty() {
        fetch_latest_neoforge_version(&client, &mc).await?
    } else {
        settings.neo_version.trim().to_string()
    };
    let version_dir_name = format!("neoforge-{nf_version}");
    let installed_dir = root.join("versions").join(&version_dir_name);
    if installed_dir
        .join(format!("{version_dir_name}.json"))
        .exists()
    {
        emit_progress(app, 4, 4, &tr(&format!("NeoForge {nf_version} уже установлен"), &format!("NeoForge {nf_version} is already installed")));
        return neoforge_status_for(app, settings).await;
    }
    emit_progress(
        app,
        2,
        4,
        &tr(&format!("NeoForge {nf_version} для MC {mc}"), &format!("NeoForge {nf_version} for MC {mc}")),
    );

    let installer_url = format!(
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/{nf_version}/neoforge-{nf_version}-installer.jar"
    );
    let cache_dir = data_dir(app)?.join("neoforge");
    std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let installer_path = cache_dir.join(format!("neoforge-{nf_version}-installer.jar"));

    emit_progress(app, 2, 4, &tr("Скачивание инсталлера NeoForge...", "Downloading NeoForge installer..."));
    check_cancel()?;
    let resp = client
        .get(&installer_url)
        .send()
        .await
        .map_err(|e| tr(&format!("Не удалось скачать инсталлер: {e}"), &format!("Failed to download installer: {e}")))?;
    if !resp.status().is_success() {
        return Err(tr(
            &format!("Maven вернул {} для инсталлера {}", resp.status(), nf_version),
            &format!("Maven returned {} for installer {}", resp.status(), nf_version),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| tr(&format!("Ошибка загрузки инсталлера: {e}"), &format!("Installer download error: {e}")))?;
    std::fs::write(&installer_path, &bytes).map_err(|e| e.to_string())?;
    emit_progress(app, 3, 4, &tr("Запуск инсталлера NeoForge...", "Running NeoForge installer..."));

    // Инсталлеру нужен launcher_profiles.json в корне .minecraft
    let profiles = root.join("launcher_profiles.json");
    if !profiles.exists() {
        std::fs::write(&profiles, "{\"profiles\":{}}").map_err(|e| e.to_string())?;
    }

    let mut child = Command::new("java")
        .arg("-jar")
        .arg(&installer_path)
        .arg("--installClient")
        .arg(&root)
        .current_dir(&root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| tr(&format!("Не удалось запустить java: {e}"), &format!("Failed to launch java: {e}")))?;

    let (tx, rx) = mpsc::channel::<String>();
    let mut streams: Vec<Box<dyn Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        streams.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        streams.push(Box::new(err));
    }
    for stream in streams {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);

    let mut last_lines: Vec<String> = Vec::new();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(line) => {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() {
                    emit_progress(app, 3, 4, &trimmed);
                    last_lines.push(trimmed);
                    if last_lines.len() > 30 {
                        last_lines.remove(0);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                let tail = last_lines.join("\n");
                return Err(tr(
                    &format!("Инсталлер NeoForge завершился с ошибкой ({status}).\n{tail}"),
                    &format!("NeoForge installer failed ({status}).\n{tail}"),
                ));
            }
            break;
        }
    }
    while let Ok(line) = rx.try_recv() {
        let trimmed = line.trim().to_string();
        if !trimmed.is_empty() {
            emit_progress(app, 3, 4, &trimmed);
        }
    }

    if !installed_dir
        .join(format!("{version_dir_name}.json"))
        .exists()
    {
        return Err(tr(
            &format!("Инсталлер отработал, но версия {version_dir_name} не найдена в versions/"),
            &format!("Installer finished but version {version_dir_name} was not found in versions/"),
        ));
    }

    emit_progress(app, 4, 4, &tr(&format!("NeoForge {nf_version} установлен"), &format!("NeoForge {nf_version} installed")));
    neoforge_status_for(app, settings).await
}

#[tauri::command]
async fn install_neoforge(app: AppHandle) -> Result<NeoForgeStatus, String> {
    let settings = load_settings(&app)?;
    install_neoforge_for(&app, &settings).await
}

// ---------- Импорт сборки из zip ----------

async fn extract_zip_to(app: &AppHandle, zip: &Path, dest_dir: &Path) -> Result<usize, String> {
    let app_clone = app.clone();
    let dest_owned = dest_dir.to_path_buf();
    let zip_owned = zip.to_path_buf();
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<usize, String> {
        let file = std::fs::File::open(&zip_owned)
            .map_err(|e| tr(&format!("Не удалось открыть архив: {e}"), &format!("Failed to open archive: {e}")))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| tr(&format!("Некорректный zip-архив: {e}"), &format!("Invalid zip archive: {e}")))?;

        let total = archive.len();
        let mut extracted = 0usize;

        for i in 0..archive.len() {
            check_cancel()?;
            let mut entry = archive
                .by_index(i)
                .map_err(|e| tr(&format!("Ошибка чтения архива: {e}"), &format!("Archive read error: {e}")))?;
            let name = entry.name().to_string();
            if name.contains("..") || name.starts_with('/') || name.starts_with('\\') {
                continue;
            }
            let rel = Path::new(&name);
            let dest = dest_owned.join(rel);

            if entry.is_dir() {
                std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
                continue;
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }

            // Файл >64 МБ пишем потоково через временный файл
            let tmp = dest.with_extension("part");
            {
                let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            }
            std::fs::rename(&tmp, &dest).or_else(|_| {
                std::fs::copy(&tmp, &dest).map(|_| std::fs::remove_file(&tmp).unwrap_or(()))
            })
            .map_err(|e| tr(&format!("Не удалось распаковать {name}: {e}"), &format!("Failed to extract {name}: {e}")))?;

            extracted += 1;
            if extracted % 100 == 0 || extracted == total {
                emit_progress(
                    &app_clone,
                    extracted,
                    total,
                    &tr(&format!("Распаковка: {name}"), &format!("Extracting: {name}")),
                );
            }
        }
        Ok(extracted)
    })
    .await
    .map_err(|e| tr(&format!("Задача распаковки прервана: {e}"), &format!("Extraction task interrupted: {e}")))??;
    Ok(result)
}

#[tauri::command]
async fn import_modpack(app: AppHandle, zip_path: String) -> Result<usize, String> {
    reset_cancel();
    let settings = load_settings(&app)?;
    let (instance, _) = require_instance(&settings)?;
    let zip = PathBuf::from(&zip_path);
    if !zip.is_file() {
        return Err(tr(&format!("Файл не найден: {}", zip.display()), &format!("File not found: {}", zip.display())));
    }
    extract_zip_to(&app, &zip, &instance).await
}

// ---------- Запуск игры ----------

#[derive(Clone)]
struct LibRef {
    name: String,
    /// Относительный путь jar внутри .minecraft (libraries/...)
    artifact_path: Option<String>,
    artifact_url: Option<String>,
    artifact_size: Option<u64>,
    artifact_sha1: Option<String>,
    /// (имя классификатора, путь, url, size, sha1) для natives
    natives: Option<(String, String, String, Option<u64>, Option<String>)>,
}

fn os_name_lower() -> String {
    std::env::consts::OS.to_string().to_lowercase()
}

fn os_arch_normalized() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64".to_string(),
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

fn current_os_key() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "osx",
        _ => "linux",
    }
}

fn rule_os_matches(os: &serde_json::Value) -> bool {
    if let Some(name) = os.get("name").and_then(|v| v.as_str()) {
        let want = name.to_lowercase();
        let actual = os_name_lower();
        let ok = match want.as_str() {
            "windows" => actual.contains("win"),
            "osx" => actual.contains("mac"),
            "linux" => actual.contains("linux") || actual.contains("nix"),
            other => actual.contains(other),
        };
        if !ok {
            return false;
        }
    }
    if let Some(arch) = os.get("arch").and_then(|v| v.as_str()) {
        let want = arch.to_lowercase();
        let actual = os_arch_normalized();
        let ok = match want.as_str() {
            "x86_64" => actual == "x86_64",
            "x86" => actual.starts_with("x86"),
            "arm64" | "aarch64" => actual == "arm64" || actual == "aarch64",
            "arm32" | "arm" => actual.starts_with("arm"),
            other => actual == other,
        };
        if !ok {
            return false;
        }
    }
    if let Some(version_pat) = os.get("version").and_then(|v| v.as_str()) {
        // Упрощённая проверка: паттерны вида "10\." трактуем как contains
        let pat = version_pat.replace("\\.", ".").replace('^', "");
        let ver = os_version_string();
        if !pat.is_empty() && !ver.contains(&pat) {
            return false;
        }
    }
    true
}

fn os_version_string() -> String {
    // os.version на Windows всегда "10.0" (включая Windows 11) — этого
    // достаточно для правил вида "^10\.". На Unix читаем osrelease.
    #[cfg(windows)]
    {
        "10.0".to_string()
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

fn feature_map() -> HashMap<String, bool> {
    HashMap::from([
        ("is_demo_user".to_string(), false),
        ("has_custom_resolution".to_string(), true),
        ("has_quick_plays_support".to_string(), false),
        ("is_quick_play_singleplayer".to_string(), false),
        ("is_quick_play_multiplayer".to_string(), false),
        ("is_quick_play_realms".to_string(), false),
        ("has_telemetry".to_string(), false),
        ("has_broadcast_radio".to_string(), false),
        ("uses_auth".to_string(), false),
        ("has_local_server".to_string(), false),
    ])
}

fn rule_matches(rule: &serde_json::Value, features: &HashMap<String, bool>) -> bool {
    if let Some(os) = rule.get("os") {
        if !rule_os_matches(os) {
            return false;
        }
    }
    if let Some(feats) = rule.get("features").and_then(|v| v.as_object()) {
        for (k, v) in feats {
            let want = v.as_bool().unwrap_or(false);
            if features.get(k).copied().unwrap_or(false) != want {
                return false;
            }
        }
    }
    true
}

fn arg_allowed(arg: &serde_json::Value, features: &HashMap<String, bool>) -> bool {
    let Some(rules) = arg.get("rules").and_then(|v| v.as_array()) else {
        return true;
    };
    if rules.is_empty() {
        return true;
    }
    let mut result = false;
    for rule in rules {
        if rule_matches(rule, features) {
            result = rule.get("action").and_then(|a| a.as_str()) == Some("allow");
        }
    }
    result
}

fn arg_values(arg: &serde_json::Value, features: &HashMap<String, bool>) -> Vec<String> {
    // Обычная строка — аргумент без условий
    if let Some(s) = arg.as_str() {
        return vec![s.to_string()];
    }
    if !arg_allowed(arg, features) {
        return Vec::new();
    }
    match arg.get("value") {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

fn lib_rules_pass(lib: &serde_json::Value, features: &HashMap<String, bool>) -> bool {
    match lib.get("rules") {
        Some(serde_json::Value::Array(rules)) => {
            let mut result = false;
            for rule in rules {
                if rule_matches(rule, features) {
                    result = rule.get("action").and_then(|a| a.as_str()) == Some("allow");
                }
            }
            result
        }
        _ => true,
    }
}

/// Парсит запись libraries[] -> LibRef
fn parse_library(lib: &serde_json::Value, features: &HashMap<String, bool>) -> Option<LibRef> {
    if !lib_rules_pass(lib, features) {
        return None;
    }
    let name = lib.get("name")?.as_str()?.to_string();
    let downloads = lib.get("downloads");

    let (artifact_path, artifact_url, artifact_size, artifact_sha1) =
        if let Some(art) = downloads.and_then(|d| d.get("artifact")) {
            (
                art.get("path").and_then(|v| v.as_str()).map(|s| s.to_string()),
                art.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()),
                art.get("size").and_then(|v| v.as_u64()),
                art.get("sha1").and_then(|v| v.as_str()).map(|s| s.to_string()),
            )
        } else {
            // Синтезируем путь из координат group:artifact:version
            let parts: Vec<&str> = name.split(':').collect();
            if parts.len() < 3 {
                return None;
            }
            let group_path = parts[0].replace('.', "/");
            let file = format!("{}-{}.jar", parts[1], parts[2]);
            (
                Some(format!("{group_path}/{}/{}/{file}", parts[1], parts[2])),
                Some(format!(
                    "{LIBRARIES_BASE}/{}/{}/{}/{file}",
                    group_path, parts[1], parts[2]
                )),
                None,
                None,
            )
        };

    // natives: {"windows": "natives-windows"} и т.п.
    let os_key = current_os_key();
    let mut natives = None;
    if let Some(nat_map) = lib.get("natives").and_then(|v| v.as_object()) {
        // значение может содержать ${arch} — подставляем
        if let Some(classifier_tmpl) = nat_map.get(os_key).and_then(|v| v.as_str()) {
            let classifier = classifier_tmpl.replace("${arch}", "64");
            if let Some(cl) = downloads
                .and_then(|d| d.get("classifiers"))
                .and_then(|c| c.get(&classifier))
            {
                natives = Some((
                    classifier,
                    cl.get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    cl.get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    cl.get("size").and_then(|v| v.as_u64()),
                    cl.get("sha1").and_then(|v| v.as_str()).map(|s| s.to_string()),
                ));
            }
        }
    }

    Some(LibRef {
        name,
        artifact_path,
        artifact_url,
        artifact_size,
        artifact_sha1,
        natives,
    })
}

/// Загружает version json и рекурсивно мержит inheritsFrom.
fn load_version_json(root: &Path, id: &str, depth: u8) -> Result<serde_json::Value, String> {
    if depth > 8 {
        return Err(tr("Слишком глубокая цепочка inheritsFrom", "inheritsFrom chain is too deep"));
    }
    let path = root
        .join("versions")
        .join(id)
        .join(format!("{id}.json"));
    let data = std::fs::read_to_string(&path)
        .map_err(|e| tr(&format!("Не удалось прочитать {}: {e}", path.display()), &format!("Failed to read {}: {e}", path.display())))?;
    let mut json: serde_json::Value =
        serde_json::from_str(&data).map_err(|e| tr(&format!("Некорректный json версии: {e}"), &format!("Invalid version json: {e}")))?;

    if let Some(parent_id) = json
        .get("inheritsFrom")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
    {
        let parent = load_version_json(root, &parent_id, depth + 1)?;
        json = merge_version_json(json, parent);
    }
    Ok(json)
}

fn merge_version_json(child: serde_json::Value, parent: serde_json::Value) -> serde_json::Value {
    let mut merged = parent.clone();
    if let (Some(m), Some(c)) = (merged.as_object_mut(), child.as_object()) {
        for (k, v) in c {
            match k.as_str() {
                "inheritsFrom" => {}
                "libraries" => {
                    // child libraries первыми, без дублей по имени
                    let mut libs: Vec<serde_json::Value> = Vec::new();
                    let mut seen = HashSet::new();
                    let parent_libs = m.get("libraries").cloned().unwrap_or(json!([]));
                    for source in [v.clone(), parent_libs] {
                        if let Some(arr) = source.as_array() {
                            for lib in arr {
                                let name = lib
                                    .get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                if seen.insert(name) {
                                    libs.push(lib.clone());
                                }
                            }
                        }
                    }
                    m.insert("libraries".into(), serde_json::Value::Array(libs));
                }
                "arguments" => {
                    // jvm/game мержим конкатенацией: child + parent,
                    // иначе у NeoForge теряются ванильные аргументы
                    let mut args = m
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    if let Some(cargs) = v.as_object() {
                        for (ak, av) in cargs {
                            let merged_val = match (args.get(ak), av) {
                                (Some(pv), serde_json::Value::Array(ca)) => {
                                    let mut combined: Vec<serde_json::Value> = ca.clone();
                                    if let Some(pa) = pv.as_array() {
                                        combined.extend(pa.iter().cloned());
                                    } else if let Some(ps) = pv.as_str() {
                                        combined.push(json!(ps));
                                    }
                                    serde_json::Value::Array(combined)
                                }
                                _ => av.clone(),
                            };
                            args[ak] = merged_val;
                        }
                    }
                    m.insert("arguments".into(), args);
                }
                _ => {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
    }
    merged
}

/// Скачивает файл, если его нет или размер не совпадает. Проверяет sha1 после загрузки.
async fn ensure_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: Option<u64>,
    expected_sha1: Option<&str>,
) -> Result<bool, String> {
    if let Ok(meta) = std::fs::metadata(dest) {
        if meta.is_file() {
            let size_ok = expected_size.map(|s| meta.len() == s).unwrap_or(true);
            if size_ok {
                return Ok(false);
            }
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| tr(&format!("Не удалось скачать {}: {e}", dest.display()), &format!("Failed to download {}: {e}", dest.display())))?;
    if !resp.status().is_success() {
        return Err(tr(&format!("Сервер вернул {} для {}", resp.status(), url), &format!("Server returned {} for {}", resp.status(), url)));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| tr(&format!("Ошибка загрузки {}: {e}", dest.display()), &format!("Download error for {}: {e}", dest.display())))?;
    if let Some(size) = expected_size {
        if bytes.len() as u64 != size {
            return Err(tr(&format!("Неверный размер файла {}", dest.display()), &format!("Wrong file size {}", dest.display())));
        }
    }
    if let Some(sha1_expected) = expected_sha1 {
        let mut hasher = Sha1::new();
        hasher.update(&bytes);
        let hash = format!("{:x}", hasher.finalize());
        if !hash.eq_ignore_ascii_case(sha1_expected) {
            return Err(tr(&format!("SHA1 не совпал для {}", dest.display()), &format!("SHA1 mismatch for {}", dest.display())));
        }
    }
    let tmp = dest.with_extension("part");
    std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).or_else(|_| {
        std::fs::copy(&tmp, dest).map(|_| std::fs::remove_file(&tmp).unwrap_or(()))
    })
    .map_err(|e| tr(&format!("Не удалось записать {}: {e}", dest.display()), &format!("Failed to write {}: {e}", dest.display())))?;
    Ok(true)
}

fn extract_natives(jar_path: &Path, natives_dir: &Path) -> Result<(), String> {
    let file = std::fs::File::open(jar_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(natives_dir).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name.contains("..") {
            continue;
        }
        let dest = natives_dir.join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Офлайн-UUID из имени (стиль vanilla offline)
fn offline_uuid(name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("OfflinePlayer:{name}").as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x30; // version 3
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11],
        bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn substitute_placeholders(
    arg: &str,
    vars: &HashMap<String, String>,
) -> String {
    let mut out = arg.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

/// Гарантирует наличие version json и client jar ванильной версии
/// (versions/<id>/<id>.json + <id>.jar) в корне .minecraft.
async fn ensure_vanilla_version(
    app: &AppHandle,
    settings: &Settings,
) -> Result<(), String> {
    let mc = settings.mc_version().to_string();
    let (_, root) = require_instance(settings)?;
    let version_dir = root.join("versions").join(&mc);
    let json_path = version_dir.join(format!("{mc}.json"));
    let jar_path = version_dir.join(format!("{mc}.jar"));

    let client = http_client();

    // 1. Version json с Mojang
    if !json_path.is_file() {
        emit_progress(app, 0, 0, &tr(&format!("Поиск версии {mc} на сервере Mojang..."), &format!("Looking up version {mc} on Mojang servers...")));
        let manifest: serde_json::Value = client
            .get(VERSION_MANIFEST_URL)
            .send()
            .await
            .map_err(|e| tr(&format!("Не удалось получить манифест версий: {e}"), &format!("Failed to fetch version manifest: {e}")))?
            .json()
            .await
            .map_err(|e| tr(&format!("Некорректный манифест версий: {e}"), &format!("Invalid version manifest: {e}")))?;
        let entry = manifest
            .get("versions")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|v| {
                    v.get("id").and_then(|i| i.as_str()) == Some(mc.as_str())
                })
            })
            .ok_or_else(|| tr(&format!("Версия {mc} не найдена в манифесте Mojang"), &format!("Version {mc} not found in Mojang manifest")))?;
        let url = entry
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or(tr("В манифесте нет url версии", "No version url in manifest"))?;
        emit_progress(app, 0, 0, &tr(&format!("Скачивание {mc}.json..."), &format!("Downloading {mc}.json...")));
        ensure_file(&client, url, &json_path, None, None).await?;
    }

    // 2. Client jar
    if !jar_path.is_file() {
        emit_progress(app, 0, 0, &tr(&format!("Скачивание клиента {mc}..."), &format!("Downloading {mc} client...")));
        let data = std::fs::read_to_string(&json_path)
            .map_err(|e| tr(&format!("Не удалось прочитать {mc}.json: {e}"), &format!("Failed to read {mc}.json: {e}")))?;
        let json: serde_json::Value = serde_json::from_str(&data)
            .map_err(|e| tr(&format!("Некорректный {mc}.json: {e}"), &format!("Invalid {mc}.json: {e}")))?;
        let dl = json
            .get("downloads")
            .and_then(|d| d.get("client"))
            .ok_or(tr("В version json нет downloads.client", "No downloads.client in version json"))?;
        let url = dl
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or(tr("В downloads.client нет url", "No url in downloads.client"))?;
        let sha1 = dl.get("sha1").and_then(|v| v.as_str());
        let size = dl.get("size").and_then(|v| v.as_u64());
        ensure_file(&client, url, &jar_path, size, sha1).await?;
    }

    Ok(())
}

/// Распаковывает JRE-архив Adoptium: у всех записей срезается первый
/// компонент пути (верхняя папка вида jdk-25.0.x+y-jre/).
fn extract_jre_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().replace('\\', "/");
        // У Temurin-архивов все файлы лежат в корневой папке jdk-<ver>-jre/ — срезаем её
        let rel = match name.split_once('/') {
            Some((first, rest)) if first.starts_with("jdk") => rest,
            _ => name.as_str(),
        };
        if rel.is_empty() || rel.contains("..") {
            continue;
        }
        let out = dest.join(rel);
        if name.ends_with('/') {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out_file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Скачивает и распаковывает JRE (Temurin) в data_dir/runtime/jdk.
/// Нужен для версий Minecraft, собранных под более новую Java, чем системная.
async fn ensure_java_runtime(app: &AppHandle) -> Result<PathBuf, String> {
    let jdk_dir = data_dir(app)?.join("runtime").join("jdk");
    let java_exe = jdk_dir.join("bin").join("java.exe");
    if java_exe.is_file() {
        return Ok(java_exe);
    }

    let client = http_client();
    let zip_path = data_dir(app)?
        .join("runtime")
        .join("jre-download.zip");
    std::fs::create_dir_all(zip_path.parent().unwrap()).map_err(|e| e.to_string())?;

    // Пробуем свежие LTS/текущие релизы: 26.x требует Java 25+
    for ver in ["25", "21"] {
        let url = ADOPTIUM_JRE_URL.replace("{ver}", ver);
        emit_progress(app, 0, 0, &tr(&format!("Скачивание Java Runtime {ver}..."), &format!("Downloading Java Runtime {ver}...")));
        let resp = match client.get(&url).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| tr(&format!("Ошибка загрузки Java Runtime: {e}"), &format!("Java Runtime download error: {e}")))?;
        std::fs::write(&zip_path, &bytes).map_err(|e| e.to_string())?;
        emit_progress(app, 0, 0, &tr(&format!("Распаковка Java Runtime {ver}..."), &format!("Extracting Java Runtime {ver}...")));
        let _ = std::fs::remove_dir_all(&jdk_dir);
        extract_jre_zip(&zip_path, &jdk_dir)?;
        let _ = std::fs::remove_file(&zip_path);
        if java_exe.is_file() {
            return Ok(java_exe);
        }
    }
    Err(tr("Не удалось скачать Java Runtime с Adoptium", "Failed to download Java Runtime from Adoptium"))
}

async fn launch_game_for(app: &AppHandle, settings: &Settings) -> Result<String, String> {
    let mc = settings.mc_version().to_string();
    let (instance, root) = require_instance(settings)?;

    let version_id = if settings.is_vanilla() {
        emit_progress(app, 0, 0, &tr(&format!("Версия: {mc} (vanilla)"), &format!("Version: {mc} (vanilla)")));
        mc.clone()
    } else {
        emit_progress(app, 0, 0, &tr("Поиск установленной версии...", "Looking up installed version..."));
        let installed = find_installed_neoforge(&root, &mc).ok_or_else(|| {
            tr(&format!("NeoForge для Minecraft {mc} не установлен. Установите его сначала."), &format!("NeoForge for Minecraft {mc} is not installed. Install it first."))
        })?;
        let id = format!("neoforge-{installed}");
        emit_progress(app, 0, 0, &tr(&format!("Версия: {id}"), &format!("Version: {id}")));
        id
    };

    let client = http_client();
    let features = feature_map();

    // 1. Загружаем и мержим version json
    let version_json = load_version_json(&root, &version_id, 0)?;
    let main_class = version_json
        .get("mainClass")
        .and_then(|v| v.as_str())
        .ok_or(tr("В version json нет mainClass", "No mainClass in version json"))?
        .to_string();

    // 2. Собираем classpath: libraries + jars версий из цепочки
    let mut classpath: Vec<PathBuf> = Vec::new();
    let mut libs_done = 0usize;

    // JAR'ы всех версий в цепочке inheritsFrom
    let mut chain: Vec<String> = Vec::new();
    fn collect_chain(root: &Path, id: &str, out: &mut Vec<String>, depth: u8) {
        if depth > 8 || out.iter().any(|x| x == id) {
            return;
        }
        out.push(id.to_string());
        let path = root.join("versions").join(id).join(format!("{id}.json"));
        if let Ok(data) = std::fs::read_to_string(&path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) {
                if let Some(parent) = json.get("inheritsFrom").and_then(|v| v.as_str()) {
                    collect_chain(root, parent, out, depth + 1);
                }
            }
        }
    }
    collect_chain(&root, &version_id, &mut chain, 0);

    // JAR версии профиля: versions/<id>/<id>.jar. Если его нет (NeoForge не создаёт его),
    // копируем vanilla client jar из цепочки inheritsFrom — так делает официальный лаунчер.
    // Игнор-лист FML (client-extra,<id>.jar) исключает его из сканирования модулей.
    let version_jar = root
        .join("versions")
        .join(&version_id)
        .join(format!("{version_id}.jar"));
    let version_jar = if version_jar.is_file() {
        Some(version_jar)
    } else {
        chain
            .iter()
            .rev()
            .map(|id| root.join("versions").join(id).join(format!("{id}.jar")))
            .find(|p| p.is_file())
            .and_then(|src| {
                std::fs::create_dir_all(version_jar.parent()?).ok()?;
                std::fs::copy(&src, &version_jar).ok()?;
                Some(version_jar.clone())
            })
    };
    if let Some(jar) = version_jar {
        classpath.push(jar);
    }

    let libs = version_json
        .get("libraries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let libs_total = libs.len();

    let libraries_dir = root.join("libraries");
    let natives_root = root.join("versions").join(&version_id).join("natives");
    let natives_dir = natives_root.join("merged");
    std::fs::create_dir_all(&natives_dir).ok();

    for lib_json in &libs {
        check_cancel()?;
        let Some(lib) = parse_library(lib_json, &features) else {
            continue;
        };
        libs_done += 1;
        if libs_done % 20 == 0 {
            emit_progress(app, libs_done, libs_total, &tr(&format!("Библиотеки: {}", lib.name), &format!("Libraries: {}", lib.name)));
        }

        if let (Some(rel), Some(url)) = (&lib.artifact_path, &lib.artifact_url) {
            let dest = libraries_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            ensure_file(
                &client,
                url,
                &dest,
                lib.artifact_size,
                lib.artifact_sha1.as_deref(),
            )
            .await?;
            classpath.push(dest);
        }

        if let Some((_classifier, npath, nurl, nsize, nsha1)) = &lib.natives {
            if !npath.is_empty() && !nurl.is_empty() {
                let jar_dest = libraries_dir.join(npath.replace('/', std::path::MAIN_SEPARATOR_STR));
                ensure_file(&client, nurl, &jar_dest, *nsize, nsha1.as_deref()).await?;
                let marker = natives_root.join(format!("{}.done", lib.name.replace(':', "_")));
                if !marker.exists() {
                    extract_natives(&jar_dest, &natives_dir)?;
                    std::fs::write(&marker, "").ok();
                }
            }
        }
    }
    emit_progress(app, libs_total, libs_total, &tr("Библиотеки готовы", "Libraries ready"));

    // 3. Ассеты
    if let Some(asset_index) = version_json.get("assetIndex") {
        let index_id = asset_index
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let index_url = asset_index
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let index_sha1 = asset_index
            .get("sha1")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let index_size = asset_index.get("size").and_then(|v| v.as_u64());

        if !index_id.is_empty() && !index_url.is_empty() {
            let index_dest = root
                .join("assets")
                .join("indexes")
                .join(format!("{index_id}.json"));
            ensure_file(
                &client,
                &index_url,
                &index_dest,
                index_size,
                index_sha1.as_deref(),
            )
            .await?;

            let index_data = std::fs::read_to_string(&index_dest)
                .map_err(|e| tr(&format!("Не удалось прочитать индекс ассетов: {e}"), &format!("Failed to read asset index: {e}")))?;
            let index: serde_json::Value = serde_json::from_str(&index_data)
                .map_err(|e| tr(&format!("Некорректный индекс ассетов: {e}"), &format!("Invalid asset index: {e}")))?;
            let objects = index
                .get("objects")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();

            // Скачиваем объекты параллельно (8 потоков) — их тысячи,
            // последовательная загрузка слишком медленная
            struct AssetTask {
                dest: PathBuf,
                url: String,
                size: Option<u64>,
                sha1: String,
            }
            let mut tasks = Vec::new();
            for obj in objects.values() {
                let hash = obj.get("hash").and_then(|v| v.as_str()).unwrap_or("");
                if hash.len() < 2 {
                    continue;
                }
                tasks.push(AssetTask {
                    dest: root
                        .join("assets")
                        .join("objects")
                        .join(&hash[..2])
                        .join(hash),
                    url: format!("{RESOURCES_BASE}/{}/{hash}", &hash[..2]),
                    size: obj.get("size").and_then(|v| v.as_u64()),
                    sha1: hash.to_string(),
                });
            }

            let objects_total = tasks.len();
            emit_progress(
                app,
                0,
                objects_total,
                &tr(&format!("Ассеты: 0/{objects_total}"), &format!("Assets: 0/{objects_total}")),
            );

            let client = std::sync::Arc::new(client.clone());
            let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let downloaded = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let results: Vec<Result<(), String>> = futures_util::stream::iter(tasks.into_iter().map(|t| {
                let client = client.clone();
                let done = done.clone();
                let downloaded = downloaded.clone();
                let app = app.clone();
                async move {
                    check_cancel()?;
                    let bump = |done: &std::sync::Arc<std::sync::atomic::AtomicUsize>| {
                        let d = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        emit_progress(
                            &app,
                            d,
                            objects_total,
                            &tr(&format!("Ассеты: {d}/{objects_total}"), &format!("Assets: {d}/{objects_total}")),
                        );
                    };
                    // Файл уже на месте и размер совпадает — пропускаем
                    if let Ok(meta) = std::fs::metadata(&t.dest) {
                        if meta.is_file() && t.size.map(|s| meta.len() == s).unwrap_or(true) {
                            bump(&done);
                            return Ok(());
                        }
                    }
                    if let Some(parent) = t.dest.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let resp = client
                        .get(&t.url)
                        .send()
                        .await
                        .map_err(|e| tr(&format!("Не удалось скачать {}: {e}", t.dest.display()), &format!("Failed to download {}: {e}", t.dest.display())))?;
                    if !resp.status().is_success() {
                        return Err(tr(&format!("Сервер вернул {} для {}", resp.status(), t.url), &format!("Server returned {} for {}", resp.status(), t.url)));
                    }
                    let bytes = resp
                        .bytes()
                        .await
                        .map_err(|e| tr(&format!("Ошибка загрузки {}: {e}", t.dest.display()), &format!("Download error for {}: {e}", t.dest.display())))?;
                    if let Some(size) = t.size {
                        if bytes.len() as u64 != size {
                            return Err(tr(&format!("Неверный размер файла {}", t.dest.display()), &format!("Wrong file size {}", t.dest.display())));
                        }
                    }
                    let mut hasher = Sha1::new();
                    hasher.update(&bytes);
                    let hash = format!("{:x}", hasher.finalize());
                    if !hash.eq_ignore_ascii_case(&t.sha1) {
                        return Err(tr(&format!("SHA1 не совпал для {}", t.dest.display()), &format!("SHA1 mismatch for {}", t.dest.display())));
                    }
                    let tmp = t.dest.with_extension("part");
                    std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
                    std::fs::rename(&tmp, &t.dest).or_else(|_| {
                        std::fs::copy(&tmp, &t.dest).map(|_| std::fs::remove_file(&tmp).unwrap_or(()))
                    })
                    .map_err(|e| tr(&format!("Не удалось записать {}: {e}", t.dest.display()), &format!("Failed to write {}: {e}", t.dest.display())))?;
                    downloaded.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    bump(&done);
                    Ok(())
                }
            }))
            .buffer_unordered(DOWNLOAD_CONCURRENCY)
            .collect()
            .await;
            results.into_iter().collect::<Result<Vec<()>, String>>()?;

            let downloaded = downloaded.load(std::sync::atomic::Ordering::Relaxed);
            emit_progress(
                app,
                objects_total,
                objects_total,
                &tr(&format!("Ассеты готовы (скачано {downloaded})"), &format!("Assets ready (downloaded {downloaded})")),
            );
        }
    }

    // 4. JVM и game аргументы
    let args_json = version_json.get("arguments").cloned().unwrap_or(json!({}));
    let features = feature_map();

    let mut jvm_args: Vec<String> = Vec::new();
    if let Some(jvm) = args_json.get("jvm").and_then(|v| v.as_array()) {
        for arg in jvm {
            for val in arg_values(arg, &features) {
                jvm_args.push(val);
            }
        }
    }
    // minecraftArguments не содержит jvm — только game

    let mut game_args: Vec<String> = Vec::new();
    if let Some(game) = args_json.get("game").and_then(|v| v.as_array()) {
        for arg in game {
            for val in arg_values(arg, &features) {
                game_args.push(val);
            }
        }
    } else if let Some(legacy) = version_json
        .get("minecraftArguments")
        .and_then(|v| v.as_str())
    {
        // legacy: один строковый аргумент, rules применяются ко всему
        game_args = legacy.split(' ').map(|s| s.to_string()).collect();
    }

    // Пути
    let assets_root = root.join("assets");
    let asset_index_name = version_json
        .get("assetIndex")
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let username = settings.username().to_string();
    let uuid = offline_uuid(&username);

    classpath.push(natives_dir.clone());

    let mut vars: HashMap<String, String> = HashMap::new();
    vars.insert("auth_player_name".into(), username.clone());
    vars.insert("version_name".into(), version_id.clone());
    vars.insert("game_directory".into(), instance.display().to_string());
    vars.insert("assets_root".into(), assets_root.display().to_string());
    vars.insert("assets_index_name".into(), asset_index_name.clone());
    vars.insert("auth_uuid".into(), uuid.clone());
    vars.insert("auth_access_token".into(), "0".to_string());
    vars.insert("clientid".into(), "0".to_string());
    vars.insert("auth_xuid".into(), String::new());
    vars.insert("user_type".into(), "legacy".to_string());
    vars.insert("version_type".into(), "release".to_string());
    vars.insert("user_properties".into(), "{}".to_string());
    vars.insert("resolution_width".into(), "1280".to_string());
    vars.insert("resolution_height".into(), "720".to_string());
    vars.insert("natives_directory".into(), natives_dir.display().to_string());
    vars.insert("library_directory".into(), libraries_dir.display().to_string());
    vars.insert("classpath".into(), classpath
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(";"));
    vars.insert("classpath_separator".into(), ";".to_string());
    vars.insert("launcher_name".into(), "mflauncher".to_string());
    vars.insert("launcher_version".into(), "1.0".to_string());
    vars.insert("quickPlayPath".into(), String::new());
    vars.insert("quickPlaySingleplayer".into(), String::new());
    vars.insert("quickPlayMultiplayer".into(), String::new());
    vars.insert("quickPlayRealms".into(), String::new());
    vars.insert("auth_session".into(), "-".to_string());
    vars.insert("game_assets".into(), assets_root.display().to_string());
    vars.insert("auth_player_uuid".into(), uuid.clone());

    let jvm_final: Vec<String> = jvm_args
        .iter()
        .map(|a| substitute_placeholders(a, &vars))
        .collect();
    let game_final: Vec<String> = game_args
        .iter()
        .map(|a| substitute_placeholders(a, &vars))
        .collect();

    // 5. Формируем команду java
    let memory = settings.memory_mb();

    // Лог полной командной строки для диагностики
    let mut all_args: Vec<String> = vec![
        format!("-Xmx{memory}M"),
        format!("-Xms{}M", settings.memory_min_mb()),
    ];
    all_args.extend(jvm_final.iter().cloned());
    all_args.push(format!(
        "-Djava.library.path={}",
        natives_dir.display()
    ));
    if !settings.jvm_args.trim().is_empty() {
        for extra in settings.jvm_args.split_whitespace() {
            all_args.push(substitute_placeholders(extra, &vars));
        }
    }
    all_args.push(main_class.clone());
    all_args.extend(game_final.iter().cloned());
    let log_path = instance.join("mflauncher-launch.log");
    if let Ok(mut f) = std::fs::File::create(&log_path) {
        use std::io::Write as _;
        let _ = writeln!(f, "java {}", all_args.join(" "));
    }

    // Выбор Java: своя из настроек > скачанный JRE (для vanilla) > системная java
    let custom_java = settings.java_path.trim();
    let java_exe = if !custom_java.is_empty() && Path::new(custom_java).is_file() {
        PathBuf::from(custom_java)
    } else if settings.is_vanilla() {
        emit_progress(app, 0, 0, &tr("Проверка Java Runtime...", "Checking Java Runtime..."));
        ensure_java_runtime(app).await?
    } else {
        PathBuf::from("java")
    };

    let mut cmd = Command::new(&java_exe);
    cmd.args(&all_args).current_dir(&instance);

    // Лог вывода игры
    let game_log_path = instance.join("mflauncher-game.log");
    if let Ok(log_file) = std::fs::File::create(&game_log_path) {
        let log_file_err = log_file.try_clone().ok();
        cmd.stdout(Stdio::from(log_file));
        if let Some(f) = log_file_err {
            cmd.stderr(Stdio::from(f));
        }
    }

    emit_progress(app, 0, 0, &tr("Запуск Minecraft...", "Launching Minecraft..."));
    let mut child = cmd
        .spawn()
        .map_err(|e| tr(&format!("Не удалось запустить java: {e}"), &format!("Failed to launch java: {e}")))?;

    // Если процесс завершится в первые секунды — это ошибка запуска
    // (неподходящая Java, сломанные модули и т.п.). Показываем хвост лога.
    let pid = child.id();
    let app_handle = app.clone();
    let watch_log = game_log_path.clone();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let status = child.wait();
        let elapsed = started.elapsed();
        // Игра закрыта — сообщаем лаунчеру в любом случае
        let _ = app_handle.emit("game-exit", ());
        if elapsed > std::time::Duration::from_secs(30) {
            return; // долго работала — считаем нормальным выходом
        }
        // Нормальный выход из игры (код 0) — не ошибка
        let code = status.as_ref().ok().and_then(|s| s.code());
        if code == Some(0) {
            return;
        }
        let tail = std::fs::read_to_string(&watch_log)
            .map(|s| {
                s.lines()
                    .rev()
                    .take(15)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let empty_tail = tr("лог пуст", "log is empty");
        let tail_text = if tail.is_empty() { empty_tail } else { tail };
        let _ = app_handle.emit(
            "game-error",
            tr(
                &format!("Игра аварийно завершилась через {} сек после запуска (код {:?}):\n{tail_text}", elapsed.as_secs(), code),
                &format!("Game crashed {} sec after launch (code {:?}):\n{tail_text}", elapsed.as_secs(), code),
            ),
        );
    });

    Ok(tr(&format!("Игра запущена (PID {pid})"), &format!("Game launched (PID {pid})")))
}

#[tauri::command]
async fn launch_game(app: AppHandle) -> Result<String, String> {
    reset_cancel();
    let settings = load_settings(&app)?;
    if settings.is_vanilla() {
        ensure_vanilla_version(&app, &settings).await?;
    }
    launch_game_for(&app, &settings).await
}

/// Контейнер инстансов: %APPDATA%\.mflauncher\instances\
/// Каждая версия живёт в отдельной подпапке (mc-<версия>).
fn default_instance_dir(app: &AppHandle, _settings: &Settings) -> Result<PathBuf, String> {
    let dir = data_dir(app)?.join("instances");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn instance_has_mods(instance: &Path) -> bool {
    std::fs::read_dir(instance.join("mods"))
        .map(|mut d| d.next().is_some())
        .unwrap_or(false)
}

/// Распаковывает сборку модов в инстанс, если модов ещё нет.
/// Для vanilla — no-op.
async fn ensure_modpack(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    if settings.is_vanilla() {
        return Ok(());
    }
    let (instance, _) = require_instance(settings)?;
    if instance_has_mods(&instance) {
        return Ok(());
    }
    let zip_candidate = if settings.modpack_zip.trim().is_empty() {
        DEFAULT_MODPACK_ZIP.to_string()
    } else {
        settings.modpack_zip.clone()
    };
    let zip = PathBuf::from(&zip_candidate);
    if zip.is_file() {
        emit_progress(&app, 0, 0, &tr("Распаковка сборки модов...", "Extracting modpack..."));
        extract_zip_to(&app, &zip, &instance).await?;
    } else if !settings.server_url.trim().is_empty() {
        // Локального архива нет — скачиваем сборку с сервера обновлений
        emit_progress(&app, 0, 0, &tr("Скачивание сборки с сервера...", "Downloading pack from server..."));
        apply_updates(app.clone()).await?;
    } else {
        emit_progress(
            &app,
            0,
            0,
            &tr(
                &format!("Архив сборки не найден ({}) — игра запустится без модов", zip.display()),
                &format!("Modpack archive not found ({}) — game will launch without mods", zip.display()),
            ),
        );
    }
    Ok(())
}

/// Есть ли в текущем инстансе моды (для neoforge-сборки)
#[tauri::command]
fn get_pack_status(app: AppHandle) -> Result<bool, String> {
    let settings = load_settings(&app)?;
    if settings.is_vanilla() {
        return Ok(true);
    }
    let (instance, _) = require_instance(&settings)?;
    Ok(instance_has_mods(&instance))
}

/// Кнопка «Скачать сборку»: распаковать zip в инстанс без запуска игры
#[tauri::command]
async fn install_modpack(app: AppHandle) -> Result<(), String> {
    reset_cancel();
    let settings = load_settings(&app)?;
    ensure_modpack(&app, &settings).await
}

/// «Один клик»: создаёт инстанс при необходимости, распаковывает сборку,
/// ставит NeoForge и запускает игру (библиотеки/ассеты докачаются сами).
#[tauri::command]
async fn quick_play(app: AppHandle) -> Result<String, String> {
    reset_cancel();
    let mut settings = load_settings(&app)?;

    if settings.mc_version.trim().is_empty() {
        settings.mc_version = if settings.is_vanilla() {
            DEFAULT_VANILLA_VERSION
        } else {
            DEFAULT_MC_VERSION
        }
        .to_string();
    }
    if settings.loader.trim().is_empty() {
        settings.loader = "neoforge".to_string();
    }
    if settings.instance_path.trim().is_empty() {
        settings.instance_path =
            default_instance_dir(&app, &settings)?.display().to_string();
        save_settings_file(&app, &settings)?;
    }

    // Ванильная версия: без сборки модов и NeoForge — только клиент Mojang
    if settings.is_vanilla() {
        emit_progress(&app, 0, 0, &tr("Подготовка ванильной версии...", "Preparing vanilla version..."));
        ensure_vanilla_version(&app, &settings).await?;
        return launch_game_for(&app, &settings).await;
    }

    // 1. Сборка модов
    ensure_modpack(&app, &settings).await?;

    // 2. NeoForge (уже установленная версия пропускается быстро)
    emit_progress(&app, 0, 0, &tr("Проверка NeoForge...", "Checking NeoForge..."));
    install_neoforge_for(&app, &settings).await?;

    // 3. Запуск (докачает библиотеки и ассеты при необходимости)
    launch_game_for(&app, &settings).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            check_updates,
            apply_updates,
            get_neoforge_status,
            install_neoforge,
            import_modpack,
            install_modpack,
            get_pack_status,
            launch_game,
            quick_play,
            cancel_operation,
            activate_invite
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
