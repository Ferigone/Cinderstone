#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate fixtures/item-effect-components-vectors.json from the unchanged original classes.

    python3 tools/item_effect_components_generate.py --oracle-dir /path/to/oracle

The oracle directory is built by tools/loot_oracle_setup.py; nothing in it may be committed. The
harness tools/item_effect_components_oracle.java is compiled into a temporary directory.
"""
import argparse
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures/item-effect-components-vectors.json"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--oracle-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=FIXTURE)
    args = parser.parse_args()
    out = args.out.resolve()
    classpath = (args.oracle_dir / "cp.txt").read_text().strip()
    with tempfile.TemporaryDirectory() as classes:
        subprocess.run(
            ["javac", "-proc:none", "-cp", classpath, "-d", classes,
             str(ROOT / "tools/item_effect_components_oracle.java")],
            check=True,
        )
        # The original classes write a logs directory into the current directory.
        subprocess.run(
            ["java", "-cp", f"{classes}:{classpath}", "item_effect_components_oracle", str(out)],
            check=True, cwd=classes,
        )


if __name__ == "__main__":
    main()
