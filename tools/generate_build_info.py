from __future__ import annotations
import argparse, json, os, platform, subprocess
from datetime import datetime, timezone
from pathlib import Path


def git_revision():
    try:
        return subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], text=True, stderr=subprocess.DEVNULL).strip()
    except Exception:
        return os.environ.get("GITHUB_SHA", "unknown")[:12]


def main():
    parser=argparse.ArgumentParser();parser.add_argument("--version",default=os.environ.get("GITHUB_REF_NAME","0.0.0"));parser.add_argument("--output",type=Path,default=Path("dist/BUILD_INFO.json"));args=parser.parse_args()
    args.output.parent.mkdir(parents=True,exist_ok=True)
    info={"product":"Rubber Ring Follower","version":args.version,"revision":git_revision(),"built_at_utc":datetime.now(timezone.utc).isoformat(),"build_os":platform.platform(),"python":platform.python_version()}
    args.output.write_text(json.dumps(info,indent=2)+"\n",encoding="utf-8");print(args.output)
if __name__=="__main__":main()
