"""Print what an OpenCode agent did in one Harbor trial (stdlib only).

Run: python3 -I show_trial.py TRIAL_DIR [--width N]
Shows each tool call (shell command, file read or write, skill load) with the start of its
output, and the agent's text messages, in order.
"""
import json
import re
import sys
from pathlib import Path


def flat(s, n):
    s = re.sub(r"\s+", " ", str(s))
    return s if len(s) <= n else s[:n] + " ..."


def main() -> int:
    trial = Path(sys.argv[1])
    width = int(sys.argv[sys.argv.index("--width") + 1]) if "--width" in sys.argv else 400
    for line in (trial / "agent" / "opencode.txt").read_text(errors="replace").splitlines():
        try:
            ev = json.loads(line)
        except Exception:
            continue
        part = ev.get("part") or {}
        if part.get("type") == "tool":
            state = part.get("state") or {}
            inp = state.get("input") or {}
            what = inp.get("command") or inp.get("filePath") or inp.get("name") or json.dumps(inp)
            print(f"  [{part.get('tool')}] {flat(what, width)}")
            out = state.get("output")
            if out:
                print(f"      -> {flat(out, 260)}")
        elif part.get("type") == "text" and part.get("text"):
            print(f"  TEXT: {flat(part['text'], 320)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
