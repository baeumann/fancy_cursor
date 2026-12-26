#!/usr/bin/env python3
"""Fail closed when required release assets are missing or empty; emit SHA256SUMS."""
from __future__ import annotations
import argparse
import hashlib
import json
from pathlib import Path
import sys


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def validate(artifact_dir: Path, manifest_path: Path, platform: str, write_checksums: bool = True) -> list[Path]:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    targets = manifest.get("targets", {})
    if platform == "all":
        names = sorted({name for values in targets.values() for name in values})
    elif platform == "core":
        # Windows/Linux are the release-critical artifacts. macOS ARM64 is
        # attached by a separate workflow when a hosted Mac runner is available.
        names = sorted({
            name
            for target in ("windows-x64", "linux-x64")
            for name in targets.get(target, [])
        })
    else:
        if platform not in targets:
            raise ValueError(f"Unknown platform '{platform}'. Choose: {', '.join(targets)}")
        names = targets[platform]
    if not names:
        raise ValueError(f"No required artifacts defined for {platform}")
    missing, empty, found = [], [], []
    for name in names:
        path = artifact_dir / name
        if not path.is_file():
            missing.append(name)
        elif path.stat().st_size <= 0:
            empty.append(name)
        else:
            found.append(path)
    problems = []
    if missing: problems.append("Missing: " + ", ".join(missing))
    if empty: problems.append("Empty: " + ", ".join(empty))
    if problems:
        raise FileNotFoundError("Release validation failed. " + " | ".join(problems))
    if manifest.get("policy", {}).get("require_version_metadata", False):
        metadata_path = artifact_dir / "BUILD_INFO.json"
        if not metadata_path.is_file():
            raise FileNotFoundError("Release validation failed. Missing BUILD_INFO.json")
        metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
        required_fields = ("version", "revision", "built_at_utc")
        absent = [field for field in required_fields if not metadata.get(field)]
        if absent:
            raise ValueError("BUILD_INFO.json is missing metadata fields: " + ", ".join(absent))
        if metadata_path not in found:
            found.append(metadata_path)
    if write_checksums:
        lines = [f"{sha256(path)}  {path.name}" for path in sorted(found, key=lambda p:p.name)]
        (artifact_dir / "SHA256SUMS.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
    return found


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--dir", type=Path, default=Path("dist"))
    parser.add_argument("--manifest", type=Path, default=Path(__file__).resolve().parents[1]/"release-manifest.json")
    parser.add_argument("--platform", choices=("windows-x64", "linux-x64", "macos-arm64", "core", "all"), required=True)
    args = parser.parse_args()
    try:
        files = validate(args.dir, args.manifest, args.platform)
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    print(f"Validated {len(files)} release assets for {args.platform}.")
    print(f"Checksums: {args.dir / 'SHA256SUMS.txt'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
