// Одноразовый codemod: оборачивает русские строки lib.rs в tr(ru, en).
// Каждая пара [old, new, expectedCount] должна встретиться ровно expectedCount раз.
const fs = require("fs");
const path = require("path");
const file = path.join(__dirname, "..", "src-tauri", "src", "lib.rs");
let s = fs.readFileSync(file, "utf8");

// tr(&format!(ru, args...), &format!(en, args...)) — args дублируются в обеих ветках
const F = (ru, en, args = "") =>
  `tr(&format!("${ru}"${args ? ", " + args : ""}), &format!("${en}"${args ? ", " + args : ""}))`;
const TL = (ru, en) => `tr("${ru}", "${en}")`;

const pairs = [
  // --- настройки / файлы ---
  [`format!("Не удалось получить папку данных: {e}")`, F("Не удалось получить папку данных: {e}", "Failed to get data directory: {e}")],
  [`format!("Не удалось прочитать настройки: {e}")`, F("Не удалось прочитать настройки: {e}", "Failed to read settings: {e}")],
  [`format!("Повреждён файл настроек: {e}")`, F("Повреждён файл настроек: {e}", "Settings file is corrupted: {e}")],
  [`format!("Не удалось сохранить настройки: {e}")`, F("Не удалось сохранить настройки: {e}", "Failed to save settings: {e}")],
  [`format!("Не удалось сохранить снимок: {e}")`, F("Не удалось сохранить снимок: {e}", "Failed to save snapshot: {e}")],
  [`format!("Не удалось открыть файл: {e}")`, F("Не удалось открыть файл: {e}", "Failed to open file: {e}")],
  [`format!("Ошибка чтения файла: {e}")`, F("Ошибка чтения файла: {e}", "File read error: {e}")],
  // --- manifest / обновления ---
  [`format!("Не удалось загрузить manifest.json: {e}")`, F("Не удалось загрузить manifest.json: {e}", "Failed to download manifest.json: {e}")],
  [`format!("Сервер вернул {} для manifest.json", resp.status())`, F("Сервер вернул {} для manifest.json", "Server returned {} for manifest.json", "resp.status()")],
  [`format!("Некорректный manifest.json: {e}")`, F("Некорректный manifest.json: {e}", "Invalid manifest.json: {e}")],
  [`"Не указана папка инстансов в настройках".into()`, TL("Не указана папка инстансов в настройках", "Instances folder is not set in settings")],
  [`format!("Папка инстансов не найдена: {}", base.display())`, F("Папка инстансов не найдена: {}", "Instances folder not found: {}", "base.display()")],
  [`format!("Не удалось создать папку инстанса: {e}")`, F("Не удалось создать папку инстанса: {e}", "Failed to create instance folder: {e}")],
  [`"Не указан URL сервера в настройках".into()`, TL("Не указан URL сервера в настройках", "Server URL is not set in settings"), 2],
  [`format!("Файл {} пропал из манифеста", change.path)`, F("Файл {} пропал из манифеста", "File {} disappeared from the manifest", "change.path")],
  [`format!("Недопустимый путь в манифесте: {}", file.path)`, F("Недопустимый путь в манифесте: {}", "Invalid path in manifest: {}", "file.path")],
  [`format!("Не удалось скачать {rel}: {e}")`, F("Не удалось скачать {rel}: {e}", "Failed to download {rel}: {e}")],
  [`format!("Сервер вернул {} для {rel}", resp.status())`, F("Сервер вернул {} для {rel}", "Server returned {} for {rel}", "resp.status()")],
  [`format!("Ошибка чтения {rel}: {e}")`, F("Ошибка чтения {rel}: {e}", "Read error for {rel}: {e}")],
  [`format!("Хеш не совпал для {rel} — файл повреждён или подменён")`, F("Хеш не совпал для {rel} — файл повреждён или подменён", "Hash mismatch for {rel} — file is corrupted or tampered")],
  [`format!("Не удалось записать {rel}: {e}")`, F("Не удалось записать {rel}: {e}", "Failed to write {rel}: {e}")],
  [`format!("Не удалось установить {rel}: {e}")`, F("Не удалось установить {rel}: {e}", "Failed to install {rel}: {e}")],
  [`format!("Не удалось удалить {old}: {e}")`, F("Не удалось удалить {old}: {e}", "Failed to delete {old}: {e}")],
  // --- neoforge ---
  [`format!("Не удалось получить список версий NeoForge: {e}")`, F("Не удалось получить список версий NeoForge: {e}", "Failed to get NeoForge version list: {e}")],
  [`format!("Maven NeoForged вернул {}", resp.status())`, F("Maven NeoForged вернул {}", "NeoForged Maven returned {}", "resp.status()")],
  [`format!("Ошибка чтения метаданных: {e}")`, F("Ошибка чтения метаданных: {e}", "Metadata read error: {e}")],
  [`format!("Не найдена версия NeoForge для Minecraft {mc_version}")`, F("Не найдена версия NeoForge для Minecraft {mc_version}", "NeoForge version for Minecraft {mc_version} not found")],
  [`"Java не найдена. Установите JDK/JRE 21+ и добавьте java в PATH".to_string()`, TL("Java не найдена. Установите JDK/JRE 21+ и добавьте java в PATH", "Java not found. Install JDK/JRE 21+ and add java to PATH")],
  [`text.split('"').nth(1).unwrap_or("неизвестная").to_string()`, `text.split('"').nth(1).map(|s| s.to_string()).unwrap_or_else(|| tr("неизвестная", "unknown"))`],
  [`format!("Не удалось скачать инсталлер: {e}")`, F("Не удалось скачать инсталлер: {e}", "Failed to download installer: {e}")],
  [`format!("Ошибка загрузки инсталлера: {e}")`, F("Ошибка загрузки инсталлера: {e}", "Installer download error: {e}")],
  [`format!("Не удалось запустить java: {e}")`, F("Не удалось запустить java: {e}", "Failed to launch java: {e}"), 2],
  // --- zip ---
  [`format!("Не удалось открыть архив: {e}")`, F("Не удалось открыть архив: {e}", "Failed to open archive: {e}")],
  [`format!("Некорректный zip-архив: {e}")`, F("Некорректный zip-архив: {e}", "Invalid zip archive: {e}")],
  [`format!("Ошибка чтения архива: {e}")`, F("Ошибка чтения архива: {e}", "Archive read error: {e}")],
  [`format!("Не удалось распаковать {name}: {e}")`, F("Не удалось распаковать {name}: {e}", "Failed to extract {name}: {e}")],
  [`&format!("Распаковка: {name}")`, `&${F("Распаковка: {name}", "Extracting: {name}")}`],
  [`format!("Задача распаковки прервана: {e}")`, F("Задача распаковки прервана: {e}", "Extraction task interrupted: {e}")],
  [`format!("Файл не найден: {}", zip.display())`, F("Файл не найден: {}", "File not found: {}", "zip.display()")],
  // --- version json / launch ---
  [`"Слишком глубокая цепочка inheritsFrom".into()`, TL("Слишком глубокая цепочка inheritsFrom", "inheritsFrom chain is too deep")],
  [`format!("Не удалось прочитать {}: {e}", path.display())`, F("Не удалось прочитать {}: {e}", "Failed to read {}: {e}", "path.display()")],
  [`format!("Некорректный json версии: {e}")`, F("Некорректный json версии: {e}", "Invalid version json: {e}")],
  [`format!("Не удалось скачать {}: {e}", dest.display())`, F("Не удалось скачать {}: {e}", "Failed to download {}: {e}", "dest.display()")],
  [`format!("Сервер вернул {} для {}", resp.status(), url)`, F("Сервер вернул {} для {}", "Server returned {} for {}", "resp.status(), url")],
  [`format!("Ошибка загрузки {}: {e}", dest.display())`, F("Ошибка загрузки {}: {e}", "Download error for {}: {e}", "dest.display()")],
  [`format!("Неверный размер файла {}", dest.display())`, F("Неверный размер файла {}", "Wrong file size {}", "dest.display()")],
  [`format!("SHA1 не совпал для {}", dest.display())`, F("SHA1 не совпал для {}", "SHA1 mismatch for {}", "dest.display()")],
  [`format!("Не удалось записать {}: {e}", dest.display())`, F("Не удалось записать {}: {e}", "Failed to write {}: {e}", "dest.display()")],
  [`format!("Не удалось получить манифест версий: {e}")`, F("Не удалось получить манифест версий: {e}", "Failed to fetch version manifest: {e}")],
  [`format!("Некорректный манифест версий: {e}")`, F("Некорректный манифест версий: {e}", "Invalid version manifest: {e}")],
  [`format!("Версия {mc} не найдена в манифесте Mojang")`, F("Версия {mc} не найдена в манифесте Mojang", "Version {mc} not found in Mojang manifest")],
  [`.ok_or("В манифесте нет url версии")`, `.ok_or(${TL("В манифесте нет url версии", "No version url in manifest")})`],
  [`.ok_or("В version json нет downloads.client")`, `.ok_or(${TL("В version json нет downloads.client", "No downloads.client in version json")})`],
  [`.ok_or("В downloads.client нет url")`, `.ok_or(${TL("В downloads.client нет url", "No url in downloads.client")})`],
  [`.ok_or("В version json нет mainClass")`, `.ok_or(${TL("В version json нет mainClass", "No mainClass in version json")})`],
  [`format!("Ошибка загрузки Java Runtime: {e}")`, F("Ошибка загрузки Java Runtime: {e}", "Java Runtime download error: {e}")],
  [`format!("Не удалось прочитать {mc}.json: {e}")`, F("Не удалось прочитать {mc}.json: {e}", "Failed to read {mc}.json: {e}")],
  [`format!("Некорректный {mc}.json: {e}")`, F("Некорректный {mc}.json: {e}", "Invalid {mc}.json: {e}")],
  [`format!("Не удалось прочитать индекс ассетов: {e}")`, F("Не удалось прочитать индекс ассетов: {e}", "Failed to read asset index: {e}")],
  [`format!("Некорректный индекс ассетов: {e}")`, F("Некорректный индекс ассетов: {e}", "Invalid asset index: {e}")],
];

// Многострочные format! — заменяем целиком
const multi = [
  [
    `return Err(format!(
            "Maven вернул {} для инсталлера {}",
            resp.status(),
            nf_version
        ));`,
    `return Err(tr(
            &format!("Maven вернул {} для инсталлера {}", resp.status(), nf_version),
            &format!("Maven returned {} for installer {}", resp.status(), nf_version),
        ));`,
  ],
  [
    `return Err(format!(
                    "Инсталлер NeoForge завершился с ошибкой ({status}).\\n{tail}"
                ));`,
    `return Err(tr(
                    &format!("Инсталлер NeoForge завершился с ошибкой ({status}).\\n{tail}"),
                    &format!("NeoForge installer failed ({status}).\\n{tail}"),
                ));`,
  ],
  [
    `return Err(format!(
            "Инсталлер отработал, но версия {version_dir_name} не найдена в versions/"
        ));`,
    `return Err(tr(
            &format!("Инсталлер отработал, но версия {version_dir_name} не найдена в versions/"),
            &format!("Installer finished but version {version_dir_name} was not found in versions/"),
        ));`,
  ],
];

let fail = 0;
for (const [oldS, newS, cnt = 1] of [...pairs, ...multi]) {
  const n = s.split(oldS).length - 1;
  if (n !== cnt) {
    console.log(`COUNT ${n} != ${cnt}: ${oldS.slice(0, 70).replace(/\n/g, "\\n")}`);
    fail++;
    continue;
  }
  s = s.split(oldS).join(newS);
}
if (fail) {
  console.log(`ABORT: ${fail} mismatches`);
  process.exit(1);
}
fs.writeFileSync(file, s);
console.log(`OK: ${pairs.length + multi.length} replacements`);
