"""Print the markdown tables used in RESULTS.md from results/*.json."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import RESULTS  # noqa: E402


def load(name):
    return json.loads((RESULTS / name).read_text())


def verdict(e):
    s = e["solve"]["status"]
    if s == "unsupported":
        return "unsupported"
    g = e.get("grade")
    if not g:
        return s
    if g["reward"] == 1.0:
        return "**pass**"
    tag = "refused" if s == "refused" else "fail"
    return f"{tag} ({g['checks_failed']}/{g['checks']} checks failed)" if g["checks"] else tag


def tasks(name="tasks.json"):
    t = load(name)
    print("| task | Paper reference output | paper-xlsx 0.2.2 script | Lumeo ops (CLI) |")
    print("|---|---|---|---|")
    tot = {"reference": 0, "paper": 0, "lumeo": 0}
    for tid, row in sorted(t.items()):
        for v in tot:
            tot[v] += row[v].get("grade", {}).get("reward") == 1.0
        print(f"| {tid} | {verdict(row['reference'])} | {verdict(row['paper'])} | {verdict(row['lumeo'])} |")
    print(f"| **passed** | **{tot['reference']}/{len(t)}** | **{tot['paper']}/{len(t)}** | **{tot['lumeo']}/{len(t)}** |")
    print()
    print("| task | paper parts changed | paper bytes changed | Lumeo parts changed | Lumeo bytes changed |")
    print("|---|---|---|---|---|")
    for tid, row in sorted(t.items()):
        cells = []
        for v in ("paper", "lumeo"):
            i = row[v].get("integrity")
            cells += [f"{i['parts_changed']}/{i['parts_total_in']}", f"{i['bytes_changed']:,}"] if i else ["-", "-"]
        print(f"| {tid} | " + " | ".join(cells) + " |")


def formula_values():
    f = load("formula_values.json")
    print("| workbook | edit | formula cells | input cells w/o cache | paper: None / correct / wrong | Lumeo: None / correct / wrong | Lumeo status | oracle (cells, primary source) |")
    print("|---|---|---|---|---|---|---|---|")
    tot = {"paper": [0, 0, 0], "lumeo": [0, 0, 0]}
    n = 0
    for k, r in sorted(f.items()):
        cols = []
        for lib in ("paper", "lumeo"):
            c = r.get(lib)
            if c:
                cols.append(f"{c['none']} / {c['correct']} / {c['wrong']}" + (f" (+{c['unknown']} unknown)" if c["unknown"] else ""))
                for i, key in enumerate(("none", "correct", "wrong")):
                    tot[lib][i] += c[key]
            else:
                cols.append("not saved")
        fc = (r.get("paper") or r.get("lumeo") or {}).get("formula_cells", 0)
        n += fc
        src = ", ".join(f"{s} {c}" for s, c in r["oracle"]["primary_source_counts"].items() if c)
        st = r["lumeo_status"] if len(r["lumeo_status"]) < 60 else r["lumeo_status"][:57] + "..."
        print(f"| {k} | `{r['edit']}` | {fc} | {r['input_formula_cells_without_cache']} | {cols[0]} | {cols[1]} | {st} | {r['oracle']['cells_with_truth']} ({src or 'none'}) |")
    print(f"| **total** | | **{n}** | | **{' / '.join(map(str, tot['paper']))}** | **{' / '.join(map(str, tot['lumeo']))}** | | |")
    print()
    print("| workbook | paper parts / bytes changed | Lumeo parts / bytes changed |")
    print("|---|---|---|")
    for k, r in sorted(f.items()):
        cells = []
        for lib in ("paper", "lumeo"):
            c = r.get(lib)
            cells.append(f"{c['integrity']['parts_changed']}/{c['integrity']['parts_total_in']} / {c['integrity']['bytes_changed']:,}" if c else "-")
        print(f"| {k} | {cells[0]} | {cells[1]} |")


def hostile():
    h = load("hostile.json")
    for setname in ("corpus", "wrapped"):
        print(f"\n**{setname}**\n")
        print("| file | xlsx: paper-xlsx / Lumeo | docx: paper-docx / Lumeo | pptx: paper-pptx / Lumeo |")
        print("|---|---|---|---|")
        for name, row in h[setname].items():
            cells = []
            for fmt in ("xlsx", "docx", "pptx"):
                r = row[fmt]
                p, l = r["paper"], r["lumeo"]
                pv = p["verdict"]
                if p.get("hostile_parts_in_saved_output"):
                    pv += " (saved output keeps " + ", ".join(f"`{x}`" for x in p["hostile_parts_in_saved_output"]) + ")"
                lv = l["verdict"] + (f" `{l['kind']}`" if l.get("kind") else "")
                cells.append(f"{pv} / {lv}")
            print(f"| {name} | " + " | ".join(cells) + " |")
    print("\nPeak RSS (MB), bomb files:\n")
    print("| file | fmt | paper | Lumeo |")
    print("|---|---|---|---|")
    for setname in ("corpus", "wrapped"):
        for name, row in h[setname].items():
            if "bomb" not in name and "compression" not in name and name != "control_valid":
                continue
            for fmt, r in row.items():
                mb = lambda b: f"{b / 2**20:.1f}" if b else "?"  # noqa: E731
                print(f"| {setname}/{name} | {fmt} | {mb(r['paper']['peak_rss_bytes'])} ({r['paper']['verdict']}) | {mb(r['lumeo']['peak_rss_bytes'])} ({r['lumeo']['verdict']}) |")


def perf():
    p = load("perf.json")
    print(f"input: {p['input']['bytes']:,} bytes, cached values certified: {p['input']['certify']}\n")
    print("| operation | library | median wall (s) | median peak RSS (MB) | parts changed | formula caches left (no value) | caches disagreeing with recalculation |")
    print("|---|---|---|---|---|---|---|")
    for op, row in p["ops"].items():
        for lib, e in row.items():
            i = e.get("integrity", {})
            c = e.get("certify_output", {})
            print(f"| {op} | {lib} | {e['median_wall_s']:.2f} | {e['median_peak_rss_mb']} | {i.get('parts_changed', '-')}/{i.get('parts_total_in', '-')} | {c.get('no_cached_value', '-')} | {c.get('diverged', '-')} |")


if __name__ == "__main__":
    which = sys.argv[1] if len(sys.argv) > 1 else "all"
    for name, fn in (("tasks", tasks), ("formula_values", formula_values), ("hostile", hostile), ("perf", perf)):
        if which in (name, "all"):
            print(f"\n## {name}\n")
            fn()
