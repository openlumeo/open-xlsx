"""Build a Lumeo treatment of Paper's 19 xlsx tasks for Harbor, next to Paper's own.

Run: python3 -I bench/harbor/make_lumeo_treatment.py [--paper-evals DIR]

Paper's eval repo (MIT) ships each task in three Harbor treatments that differ only in
the library layer of the task image and in the skill passed with --skill:

    01-anthropic         upstream openpyxl + Anthropic's skill
    02-paper-instruments paper-xlsx 0.2.1 + Paper's skill
    03-no-skill          upstream openpyxl, no skill

This script writes a fourth, built the same way from 02-paper-instruments:

    bench/harbor/04-lumeo/tasks/<id>/   (generated, gitignored)
    bench/harbor/skill/lumeo-office/    (docs/SKILL.md and docs/llms.txt, copied)

What changes, per task, and nothing else:
  * environment/Dockerfile: the block from "# Selected treatment layer" up to
    "# Task fixture layer" installs the lumeo_office wheel and the lumeo-office CLI
    (built for linux by bench/agent-ab/setup.sh) instead of paper-xlsx. openpyxl is
    not installed, as in the "lumeo" condition of bench/agent-ab. Every other layer
    (base image, LibreOffice, pandas and the other helpers, the agent user, the
    fixture) is byte-identical.
  * environment/wheelhouse/paper/ is replaced by environment/wheelhouse/lumeo/.
  * environment/images/common/xlsx_treatment_fingerprint.py: Paper's integrity
    check, plus one identity, "lumeo": paper-xlsx and openpyxl absent, the
    lumeo_office distribution present, the CLI and the package hashed. Paper's two
    identities and all their checks are unchanged. The same before/after check
    (tests/test.sh) gives reward 0 if the treatment changes during the agent's run.
  * task.toml: name "paper-xlsx/<id>" becomes "lumeo-xlsx/<id>".
  * instruction.md, solution/ and tests/ (Paper's grader and goldens) are byte-identical.

The script checks every one of these claims and stops if a task does not match.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
WHEELS = REPO / "bench" / "agent-ab" / "wheels"
DEFAULT_EVALS = Path(__file__).resolve().parents[2].parent / "paper-office-evals"

OLD_BLOCK_START = "# Selected treatment layer"
OLD_BLOCK_END = "# Task fixture layer"
NEW_BLOCK = """# Selected treatment layer
# Lumeo Office: the lumeo_office wheel and the lumeo-office command line, built from
# the lumeo-office repository at commit {commit}. openpyxl is deliberately not installed.
COPY wheelhouse/lumeo/ /tmp/xlsx-treatment-wheels/
RUN python -m pip install --no-cache-dir --no-index --no-deps \\
      /tmp/xlsx-treatment-wheels/{wheel} \\
    && install -m 0755 /tmp/xlsx-treatment-wheels/lumeo-office /usr/local/bin/lumeo-office \\
    && rm -rf /tmp/xlsx-treatment-wheels \\
    && lumeo-office --version \\
    && ! python -c "import openpyxl" 2>/dev/null

ENV XLSX_ABLATION_CONDITION=lumeo
RUN python3 /usr/local/bin/xlsx-ablation-fingerprint --condition lumeo \\
      > /opt/xlsx-ablation/treatment-fingerprint.json

"""

# Patches to Paper's fingerprint script (exact-text replacements; each must apply once).
FP_PATCHES = [
    (
        '        "openpyxl_import_root": "/usr/local/lib/python3.13/site-packages/openpyxl",\n    },\n}\n',
        '        "openpyxl_import_root": "/usr/local/lib/python3.13/site-packages/openpyxl",\n    },\n'
        '    # Added for the Lumeo treatment (bench/harbor/make_lumeo_treatment.py).\n'
        '    "lumeo": {\n'
        '        "paper_xlsx_distribution": None,\n'
        '        "openpyxl_distribution": None,\n'
        '        "openpyxl_import_version": None,\n'
        '        "paper_sentinel": None,\n'
        '        "openpyxl_import_root": None,\n'
        '        "lumeo_office_distribution": "{version}",\n'
        '        "lumeo_cli_path": "/usr/local/bin/lumeo-office",\n'
        '    },\n}\n'
        'LUMEO_CLI = Path("/usr/local/bin/lumeo-office")\n',
    ),
    (
        '            is_shadow_package = (\n'
        '                (path.is_dir() and name == "openpyxl" and (path / "__init__.py").is_file())\n'
        '                or (path.is_file() and name in {"openpyxl.py", "paper_xlsx.py"})\n'
        '            )\n',
        '            is_shadow_package = (\n'
        '                (path.is_dir() and name == "openpyxl" and (path / "__init__.py").is_file())\n'
        '                or (path.is_file() and name in {"openpyxl.py", "paper_xlsx.py"})\n'
        '                # Lumeo treatment: a second lumeo_office package or CLI below a writable root.\n'
        '                or (path.is_dir() and name == "lumeo_office" and (path / "__init__.py").is_file())\n'
        '                or (path.is_dir() and name.endswith(".dist_info") and name.startswith("lumeo_office"))\n'
        '                or (path.is_file() and name in {"lumeo_office.py", "lumeo_office"})\n'
        '            )\n',
    ),
    (
        '    import_root = actual.get("openpyxl_import_root")\n'
        '    if import_root is None:\n',
        '    if condition == "lumeo":\n'
        '        # openpyxl must be absent; the Lumeo CLI and package must be present and hashed.\n'
        '        if not actual.get("lumeo_cli_sha256"):\n'
        '            errors.append("lumeo-office CLI is missing")\n'
        '        if not actual.get("lumeo_office_tree_sha256"):\n'
        '            errors.append("lumeo_office package hash is missing")\n'
        '        return errors\n'
        '    import_root = actual.get("openpyxl_import_root")\n'
        '    if import_root is None:\n',
    ),
    (
        '        "agent_install_candidates": alternate_install_candidates(),\n    }\n',
        '        "agent_install_candidates": alternate_install_candidates(),\n    }\n'
        '    if condition == "lumeo":\n'
        '        lumeo_spec = importlib.util.find_spec("lumeo_office")\n'
        '        result["lumeo_office_distribution"] = distribution_version("lumeo-office") or distribution_version("lumeo_office")\n'
        '        result["lumeo_cli_path"] = str(LUMEO_CLI) if LUMEO_CLI.is_file() else None\n'
        '        result["lumeo_cli_sha256"] = (\n'
        '            hashlib.sha256(LUMEO_CLI.read_bytes()).hexdigest() if LUMEO_CLI.is_file() else None\n'
        '        )\n'
        '        result["lumeo_office_tree_sha256"] = (\n'
        '            package_tree_hash(Path(lumeo_spec.origin).resolve().parent)\n'
        '            if lumeo_spec is not None and lumeo_spec.origin else None\n'
        '        )\n',
    ),
]


def sha(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def tree_digest(root: Path) -> str:
    h = hashlib.sha256()
    for p in sorted(x for x in root.rglob("*") if x.is_file()):
        h.update(p.relative_to(root).as_posix().encode() + b"\0" + p.read_bytes() + b"\0")
    return h.hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--paper-evals", type=Path, default=DEFAULT_EVALS)
    args = ap.parse_args()
    src_root = args.paper_evals / "paper-xlsx" / "02-paper-instruments" / "tasks"
    out_root = HERE / "04-lumeo" / "tasks"
    skill_out = HERE / "skill" / "lumeo-office"

    wheels = sorted(WHEELS.glob("lumeo_office-*-manylinux_*.whl"))
    cli = WHEELS / "lumeo-office"
    if len(wheels) != 1 or not cli.is_file():
        sys.exit(f"expected one linux wheel and the CLI in {WHEELS}; run bench/agent-ab/setup.sh")
    wheel = wheels[0]
    version = wheel.name.split("-")[1]
    commit = subprocess.run(["git", "-C", str(REPO), "rev-parse", "--short", "HEAD"],
                            capture_output=True, text=True, check=True).stdout.strip()

    tasks = sorted(p for p in src_root.iterdir() if (p / "instruction.md").is_file())
    if len(tasks) != 19:
        sys.exit(f"expected Paper's 19 xlsx tasks in {src_root}, found {len(tasks)}")

    if out_root.exists():
        shutil.rmtree(out_root)
    out_root.mkdir(parents=True)
    for t in tasks:
        dst = out_root / t.name
        shutil.copytree(t, dst, symlinks=False)
        env = dst / "environment"

        # Dockerfile: swap exactly the treatment block.
        df = (env / "Dockerfile").read_text()
        i, j = df.index(OLD_BLOCK_START), df.index(OLD_BLOCK_END)
        old_block = df[i:j]
        if "paper-xlsx==0.2.1" not in old_block or df.count(OLD_BLOCK_START) != 1:
            sys.exit(f"{t.name}: unexpected treatment block")
        df = df[:i] + NEW_BLOCK.format(commit=commit, wheel=wheel.name) + df[j:]
        (env / "Dockerfile").write_text(df)

        # Wheelhouse: paper -> lumeo.
        shutil.rmtree(env / "wheelhouse" / "paper")
        (env / "wheelhouse" / "lumeo").mkdir()
        shutil.copy2(wheel, env / "wheelhouse" / "lumeo" / wheel.name)
        shutil.copy2(cli, env / "wheelhouse" / "lumeo" / "lumeo-office")

        # Fingerprint: add the lumeo identity.
        fp = env / "images" / "common" / "xlsx_treatment_fingerprint.py"
        text = fp.read_text()
        for old, new in FP_PATCHES:
            if text.count(old) != 1:
                sys.exit(f"{t.name}: fingerprint patch did not apply: {old[:60]!r}")
            text = text.replace(old, new.replace("{version}", version))
        fp.write_text(text)

        # task.toml name.
        tt = dst / "task.toml"
        toml = tt.read_text()
        if toml.count(f'name = "paper-xlsx/{t.name}"') != 1:
            sys.exit(f"{t.name}: unexpected task.toml name")
        tt.write_text(toml.replace(f'name = "paper-xlsx/{t.name}"', f'name = "lumeo-xlsx/{t.name}"'))

        # Claims: everything else identical.
        for rel in ("instruction.md", "tests", "solution", "environment/filesystem",
                    "environment/wheelhouse/shared", "environment/images/common/treatment_entrypoint.sh",
                    "environment/images/common/verify_treatment.sh"):
            a, b = t / rel, dst / rel
            same = sha(a) == sha(b) if a.is_file() else tree_digest(a) == tree_digest(b)
            if not same:
                sys.exit(f"{t.name}: {rel} differs from Paper's")
        before, after = (t / "environment" / "Dockerfile").read_text(), df
        if before[:before.index(OLD_BLOCK_START)] != after[:after.index(OLD_BLOCK_START)] or \
           before[before.index(OLD_BLOCK_END):] != after[after.index(OLD_BLOCK_END):]:
            sys.exit(f"{t.name}: Dockerfile differs outside the treatment block")

    if skill_out.exists():
        shutil.rmtree(skill_out)
    skill_out.mkdir(parents=True)
    shutil.copy2(REPO / "docs" / "SKILL.md", skill_out / "SKILL.md")
    shutil.copy2(REPO / "docs" / "llms.txt", skill_out / "llms.txt")
    head = (skill_out / "SKILL.md").read_text().splitlines()[:3]
    if head[1] != "name: lumeo-office":
        sys.exit("docs/SKILL.md front matter must name the skill lumeo-office (OpenCode matches it to the folder)")

    print(f"wrote {len(tasks)} tasks to {out_root}")
    print(f"skill: {skill_out} (SKILL.md {len((skill_out / 'SKILL.md').read_text())} chars)")
    print(f"lumeo build: commit {commit}, {wheel.name}, CLI sha256 {sha(cli)[:12]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
