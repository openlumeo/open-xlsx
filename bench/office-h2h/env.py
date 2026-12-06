"""Record exact versions and the machine into results/env.json."""

import json
import platform
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import EVALS, HERE, REPO, RESULTS, lumeo_bin, run, write_json  # noqa: E402


def sh(*cmd):
    p = run(list(cmd))
    return (p.stdout or p.stderr).strip()


def pyfreeze(venv):
    py = HERE / "venvs" / venv / "bin" / "python"
    return {
        "python": sh(py, "-I", "-c", "import sys; print(sys.version.split()[0])"),
        "packages": sh("uv", "pip", "freeze", "--python", py).splitlines(),
    }


env = {
    "machine": {
        "os": f"{platform.system()} {platform.release()}",
        "macos": sh("sw_vers", "-productVersion"),
        "arch": platform.machine(),
        "cpu": sh("sysctl", "-n", "machdep.cpu.brand_string"),
        "cores": sh("sysctl", "-n", "hw.ncpu"),
        "memory_bytes": int(sh("sysctl", "-n", "hw.memsize") or 0),
    },
    "lumeo": {
        "git_head": sh("git", "-C", REPO, "rev-parse", "HEAD"),
        "git_dirty": bool(sh("git", "-C", REPO, "status", "--porcelain", "--", "crates", "vendor", "Cargo.toml", "Cargo.lock")),
        "cli_version": sh(lumeo_bin(), "--version"),
        "rustc": sh("rustc", "--version"),
        "cargo": sh("cargo", "--version"),
        "ironcalc": "0.9.1 (vendored, vendor/ironcalc)",
    },
    "paper_office_evals": {
        "path": str(EVALS),
        "git_head": sh("git", "-C", EVALS, "rev-parse", "HEAD"),
    },
    "venvs": {v: pyfreeze(v) for v in ("paper", "openpyxl", "formulas", "paper-docx", "paper-pptx")},
    "uv": sh("uv", "--version"),
    "libreoffice": sh("sh", "-c", "command -v soffice || echo 'not installed'"),
}
write_json(RESULTS / "env.json", env)
print(json.dumps(env["machine"]), env["lumeo"]["cli_version"])
