#!/usr/bin/env node
/**
 * Генератор manifest.json для MfLauncher (Node.js-версия generate_manifest.py).
 *
 * Сканирует папку инстанса (mods/, config/ и т.д.), копирует файлы в
 * выходную папку и создаёт manifest.json с SHA-256 хешами.
 * Результат заливается на статический хостинг (Cloudflare R2 и т.п.).
 *
 * Использование:
 *   node tools/generate_manifest.cjs <папка_инстанса> [выходная_папка] [версия]
 *
 * Пример:
 *   node tools/generate_manifest.cjs "%APPDATA%\.mflauncher\instances\mfsurv6" dist/pack 1.1.0
 */

const fs = require("fs");
const path = require("path");
const crypto = require("crypto");

const MANAGED_DIRS = [
  "mods",
  "config",
  "kubejs",
  "defaultconfigs",
  "resourcepacks",
  "shaderpacks",
];

function sha256File(file) {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function* walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(full);
    else if (entry.isFile()) yield full;
  }
}

function main() {
  const source = path.resolve(process.argv[2] || "");
  if (!process.argv[2] || !fs.existsSync(source) || !fs.statSync(source).isDirectory()) {
    console.error(`Error: '${source}' is not a directory`);
    process.exit(1);
  }

  const output = path.resolve(process.argv[3] || path.join(source, "dist"));
  // Очищаем выходную папку, но сохраняем .git (папка может быть репозиторием)
  if (fs.existsSync(output)) {
    for (const entry of fs.readdirSync(output)) {
      if (entry === ".git") continue;
      fs.rmSync(path.join(output, entry), { recursive: true, force: true });
    }
  } else {
    fs.mkdirSync(output, { recursive: true });
  }

  const files = [];
  for (const top of MANAGED_DIRS) {
    const topDir = path.join(source, top);
    if (!fs.existsSync(topDir)) continue;
    for (const file of walk(topDir)) {
      const rel = path.relative(source, file).split(path.sep).join("/");
      const dest = path.join(output, rel);
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(file, dest);
      files.push({
        path: rel,
        size: fs.statSync(file).size,
        sha256: sha256File(file),
      });
    }
  }

  const version = process.argv[4] || "1.0.0";
  fs.writeFileSync(
    path.join(output, "manifest.json"),
    JSON.stringify({ version, files }, null, 2),
    "utf-8"
  );

  console.log(`Done: ${files.length} files -> ${output}`);
  console.log(`Upload the CONTENTS of ${output} to your static host and set its URL in the launcher.`);
}

main();
