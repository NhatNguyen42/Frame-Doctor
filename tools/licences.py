"""Collects the licence texts of everything inside FrameDoctor.exe.

Run from the project folder: python tools/licences.py
Writes crates/fd-app/assets/licences.txt, which the app shows under Settings.
"""
import glob
import json
import os
import re
import subprocess

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "crates", "fd-app", "assets", "licences.txt")
# Packages that come without a text of their own; these are from their repositories.
KEPT = {
    "accesskit": ["accesskit-mit.txt", "accesskit-apache.txt", "accesskit-chromium.txt"],
    "egui": ["egui-mit.txt"],
    "clipboard-win": ["clipboard-win.txt"],
    "profiling": ["profiling-mit.txt"],
}


def family(name):
    if name.startswith("accesskit"):
        return "accesskit"
    if name in ("ecolor", "eframe", "emath", "epaint", "epaint_default_fonts") or name.startswith("egui"):
        return "egui"
    return name


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read().replace("\r\n", "\n").replace("\ufeff", "").strip("\n")


def packages():
    m = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"], cwd=os.path.join(HERE, "..")))
    by_id = {p["id"]: p for p in m["packages"]}
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    todo, seen = [i for i, p in by_id.items() if p["name"] == "fd-app"], set()
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            only_builds = all(k["kind"] is not None for k in d["dep_kinds"])
            macro = any(t["kind"] == ["proc-macro"] for t in by_id[d["pkg"]]["targets"])
            if not only_builds and not macro:
                todo.append(d["pkg"])
    return sorted((by_id[i] for i in seen if by_id[i]["source"]), key=lambda p: p["name"])


def texts(p):
    folder = os.path.dirname(p["manifest_path"])
    found = [f for f in glob.glob(os.path.join(folder, "*")) if os.path.isfile(f) and re.match(r"(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)", os.path.basename(f).upper())]
    if "AND" not in (p["license"] or ""):
        # One of several is enough; the short one says the same with fewer words.
        mit = [f for f in found if "MIT" in os.path.basename(f).upper()]
        notices = [f for f in found if os.path.basename(f).upper().startswith("NOTICE")]
        if mit:
            found = mit + notices
    out = [read(f) for f in sorted(found)]
    if not found:
        kept = KEPT.get(family(p["name"]))
        if not kept:
            raise SystemExit(f"no licence text for {p['name']} {p['version']} ({p['license']}, {p['repository']})")
        out = [read(os.path.join(HERE, "licences", f)) for f in kept]
    if p["name"] == "epaint_default_fonts":
        out += [read(f) for f in sorted(glob.glob(os.path.join(folder, "fonts", "*.txt")))]
    return out


groups = {}
count = 0
for p in packages():
    count += 1
    for t in texts(p):
        key = re.sub(r"\s+", " ", t).strip().lower()
        groups.setdefault(key, (t, []))[1].append(f"{p['name']} {p['version']}")

line = "=" * 80
parts = [
    "Frame Doctor contains work of many other people. Thank you!\n\n"
    "The rules for reading Windows' own measurements follow Intel's PresentMon:\n\n" + read(os.path.join(HERE, "licences", "presentmon.txt")),
]
for t, names in sorted(groups.values(), key=lambda g: (-len(g[1]), g[1][0])):
    parts.append("Used in: " + ", ".join(names) + "\n\n" + t)
with open(OUT, "w", encoding="utf-8", newline="\r\n") as f:
    f.write(f"\n\n{line}\n".join(parts) + "\n")
print(f"{count} packages, {len(groups)} different texts, {os.path.getsize(OUT) // 1024} KB")
