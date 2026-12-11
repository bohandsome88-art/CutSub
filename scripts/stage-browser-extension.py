#!/usr/bin/env python3
"""Stage the unpacked CutSub browser extension without development dependencies."""
import json
from pathlib import Path
import shutil
import sys


def stage(destination: Path) -> None:
    source = Path(__file__).resolve().parents[1] / "browser_extension"
    manifest = json.loads((source / "manifest.json").read_text(encoding="utf-8"))
    files = {
        "manifest.json", "background.js", "content.js", "popup.html", "popup.js",
        "README.md", "NOTICE", "LICENSE-CapCap-Apache-2.0.txt",
        *manifest["icons"].values(),
    }
    for name in sorted(files):
        relative = Path(name)
        if relative.is_absolute() or ".." in relative.parts:
            raise ValueError(f"Extension asset must be relative: {name}")
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / relative, target)
    assert (destination / "manifest.json").is_file()


if __name__ == "__main__":
    stage(Path(sys.argv[1]))
