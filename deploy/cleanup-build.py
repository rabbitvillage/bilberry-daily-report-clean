#!/usr/bin/env python3
"""Remove only this report release's isolated, reproducible build workspace."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

parser = argparse.ArgumentParser()
parser.add_argument("release")
args = parser.parse_args()
if not re.fullmatch(r"\d{8}T\d{6}Z", args.release):
    raise SystemExit("invalid release identifier")
root = Path(os.environ.get("REPORT_INSTALL_ROOT", "/opt/bilberry-daily-report"))
build = root / "build" / args.release
binary = root / "releases" / args.release / "bin/bilberry-daily-report"
if root.resolve() != root or build.resolve() != build or build.is_symlink():
    raise SystemExit("unexpected build path or symlink")
if not binary.is_file() or binary.open("rb").read(4) != b"\x7fELF":
    raise SystemExit("retained native executable is missing")
unit = f"bilberry-daily-report-build-{args.release}.service"
result = subprocess.run(["systemctl", "show", unit, "--value", "-p", "ActiveState"],
                        capture_output=True, text=True, check=True)
if result.stdout.strip() in {"active", "activating", "deactivating", "reloading"}:
    raise SystemExit("build is still running")
if not build.is_dir():
    raise SystemExit("build workspace missing; nothing removed")
files = list(build.rglob("*"))
allocated = sum(p.lstat().st_blocks * 512 for p in files if not p.is_symlink())
before = shutil.disk_usage(root).free
# shutil does not traverse directory symlinks; root is additionally checked above.
shutil.rmtree(build)
print(json.dumps({"removed": str(build), "entries": len(files), "allocated_bytes": allocated,
                  "free_before": before, "free_after": shutil.disk_usage(root).free,
                  "binary_retained": binary.is_file()}))
