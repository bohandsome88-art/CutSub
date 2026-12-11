#!/usr/bin/env python3
"""Stage the independently bundled CapCut catalog and complete attribution."""
from pathlib import Path
import shutil
import sys


def stage(destination: Path) -> None:
    source = Path(__file__).resolve().parents[1] / "assets/capcut"
    destination.mkdir(parents=True, exist_ok=True)
    for name in ("NOTICE", "LICENSE-CapCap-Apache-2.0.txt", "Voice.json"):
        shutil.copy2(source / name, destination / name)


if __name__ == "__main__":
    stage(Path(sys.argv[1]))
