#!/usr/bin/env python3
"""Build a pre-0.1 Playerbots migration fixture with compatible Core table names."""

import hashlib
from pathlib import Path
import re
import subprocess
import sys


def main() -> int:
    if len(sys.argv) < 3:
        raise SystemExit("usage: build-baseline-with-schedule-control.py CORE COMMAND [ARGS...]")
    core = Path(sys.argv[1]).resolve(strict=True)
    source = core / "module/src/debug/mod.rs"
    fixture = Path(__file__).parent / "fixtures/baseline-schedule.rs"
    overlay = fixture.read_bytes()
    if b"fn debug_clear_schedule(" in source.read_bytes():
        raise SystemExit("baseline already provides schedule control")

    # Match the paired Core's stored names while keeping the historical accessors and columns.
    catalogue = (core.parent / "lyracore/module/src/restart_tables.rs").read_text()
    volatile = catalogue.split("pub const VOLATILE:", 1)[1].split("\n];", 1)[0]
    names = {name: f"volatile_{name}" for name in re.findall(r'"(game_\w+)"', volatile)}
    # Core retired these empty catalogues and reused both names for unrelated schemas.
    for name in ("game_quest_reward_spell", "game_mail_loot"):
        names[name] = f"preceding_{name}"

    def stored_name(match):
        accessor = match[1]
        if accessor not in names:
            return match[0]
        return f'{match[0]}, name = "{names[accessor]}"'

    table = re.compile(r"#\[(?:spacetimedb::)?table\(\s*accessor\s*=\s*(game_\w+)")
    print(f"Baseline schedule fixture SHA-256: {hashlib.sha256(overlay).hexdigest()}", flush=True)
    originals = {}
    try:
        for path in (core / "module/src").rglob("*.rs"):
            original = path.read_bytes()
            updated = table.sub(stored_name, original.decode()).encode()
            if path == source:
                updated += b"\n" + overlay
            if updated != original:
                originals[path] = original
                path.write_bytes(updated)
        return subprocess.run(sys.argv[2:], cwd=core).returncode
    finally:
        for path, original in originals.items():
            path.write_bytes(original)


if __name__ == "__main__":
    raise SystemExit(main())
