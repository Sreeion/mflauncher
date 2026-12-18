#!/usr/bin/env python3
"""Генератор manifest.json для MfLauncher.

Сканирует папку со сборкой (mods/, config/ и т.д.) и создаёт
manifest.json с SHA-256 хешами. Этот файл вместе с папкой
загружается на любой статический хостинг (GitHub Pages, nginx и т.п.).

Использование:
    python generate_manifest.py <папка_со_сборкой> [выходная_папка]

Пример:
    python generate_manifest.py ./modpack ./site/modpack
    # Результат: ./site/modpack/manifest.json + копия файлов
"""

import argparse
import hashlib
import json
import shutil
import sys
from pathlib import Path

MANAGED_DIRS = {"mods", "config", "kubejs", "defaultconfigs", "resourcepacks", "shaderpacks"}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate manifest.json for MfLauncher")
    parser.add_argument("source", type=Path, help="Folder with the modpack files")
    parser.add_argument(
        "output",
        type=Path,
        nargs="?",
        default=None,
        help="Output folder (default: <source>/dist)",
    )
    args = parser.parse_args()

    source: Path = args.source.resolve()
    if not source.is_dir():
        print(f"Error: {source} is not a directory", file=sys.stderr)
        return 1

    output: Path = (args.output or source / "dist").resolve()
    if output.exists():
        shutil.rmtree(output)
    output.mkdir(parents=True)

    files = []
    for top in sorted(MANAGED_DIRS):
        top_dir = source / top
        if not top_dir.is_dir():
            continue
        for path in sorted(top_dir.rglob("*")):
            if not path.is_file():
                continue
            rel = path.relative_to(source).as_posix()
            dest = output / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, dest)
            files.append(
                {
                    "path": rel,
                    "size": path.stat().st_size,
                    "sha256": sha256_file(path),
                }
            )

    manifest = {"version": "1.0.0", "files": files}
    with open(output / "manifest.json", "w", encoding="utf-8") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=2)

    print(f"Done: {len(files)} files -> {output}")
    print(f"Upload the CONTENTS of {output} to your static host and set its URL in the launcher.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
