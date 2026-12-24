#!/usr/bin/env python3
"""Package a built libobs module into the standard per-platform OBS plugin layout."""
from __future__ import annotations
import argparse
import shutil
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile
import tarfile

ROOT = Path(__file__).resolve().parents[1]
README = ROOT / "obs" / "native_plugin" / "README.md"
LOCALE = ROOT / "obs" / "native_plugin" / "data" / "locale" / "en-US.ini"


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--platform",choices=("windows-x64","linux-x64","macos-arm64"),required=True)
    parser.add_argument("--output-dir",type=Path,default=ROOT/"dist")
    args=parser.parse_args()
    binary=args.binary.resolve()
    if not binary.is_file() or binary.stat().st_size==0:
        raise SystemExit(f"OBS module binary is missing or empty: {binary}")
    args.output_dir.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        stage=Path(tmp)/"rubber-ring-cursor"
        if args.platform=="macos-arm64":
            bundle=stage/"rubber-ring-cursor.plugin"/"Contents"
            binary_dir=bundle/"MacOS"; resources=bundle/"Resources"/"locale"
            binary_dir.mkdir(parents=True);resources.mkdir(parents=True)
            shutil.copy2(binary,binary_dir/"rubber-ring-cursor")
            shutil.copy2(LOCALE,resources/"en-US.ini")
            shutil.copy2(README,resources/"README.md")
            (bundle/"Info.plist").write_text('''<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n<plist version="1.0"><dict><key>CFBundleExecutable</key><string>rubber-ring-cursor</string><key>CFBundleIdentifier</key><string>com.rubberring.obs.cursor</string><key>CFBundleName</key><string>Rubber Ring Cursor</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>\n''',encoding="utf-8")
            output=args.output_dir/"RubberRingOBSPlugin-macos-ARM64.zip"
            with ZipFile(output,"w",ZIP_DEFLATED) as z:
                for file in stage.rglob("*"):
                    if file.is_file(): z.write(file,file.relative_to(stage.parent).as_posix())
        else:
            is_win=args.platform=="windows-x64"
            folder=stage/"bin"/"64bit";folder.mkdir(parents=True)
            dest=folder/("rubber-ring-cursor.dll" if is_win else "rubber-ring-cursor.so")
            shutil.copy2(binary,dest)
            locale=stage/"data"/"locale";locale.mkdir(parents=True)
            shutil.copy2(LOCALE,locale/"en-US.ini")
            shutil.copy2(README,stage/"README.md")
            if is_win:
                output=args.output_dir/"RubberRingOBSPlugin-windows-X64.zip"
                with ZipFile(output,"w",ZIP_DEFLATED) as z:
                    for file in stage.rglob("*"):
                        if file.is_file(): z.write(file,file.relative_to(stage.parent).as_posix())
            else:
                output=args.output_dir/"RubberRingOBSPlugin-linux-X64.tar.gz"
                with tarfile.open(output,"w:gz") as tar: tar.add(stage,arcname="rubber-ring-cursor")
    print(output)

if __name__=="__main__":main()
