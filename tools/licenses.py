"""Writes the licenses of everything that is built into the Windows program: python tools/licenses.py <file>"""
import json
import pathlib
import subprocess
import sys

TARGET = "x86_64-pc-windows-msvc"
NAMES = ("license", "licence", "copying", "notice", "copyright", "unlicense")

meta = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
)
used, open_ids = set(), [p["id"] for p in meta["packages"] if p["name"] == "llm_mesh"]
nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}
while open_ids:
    package = open_ids.pop()
    if package in used:
        continue
    used.add(package)
    for dep in nodes[package]["deps"]:
        if any(kind["kind"] is None for kind in dep["dep_kinds"]):
            open_ids.append(dep["pkg"])

texts, without = {}, []
own = pathlib.Path("LICENSE").read_text(encoding="utf-8").strip()
for package in sorted(meta["packages"], key=lambda p: p["name"]):
    if package["id"] not in used or package["source"] is None:
        continue
    title = f"{package['name']} {package['version']} ({package['license'] or 'see its text'})"
    folder = pathlib.Path(package["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(NAMES)]
    if not files:
        without.append(f"{title}  {package['repository'] or ''}")
    for file in files:
        text = file.read_text(encoding="utf-8", errors="replace").strip()
        texts.setdefault(text, []).append(title)

line = "\n\n" + "=" * 78 + "\n"
parts = ["LLM Mesh\n\n" + own]
parts += [", ".join(dict.fromkeys(titles)) + "\n\n" + text for text, titles in texts.items()]
if without:
    parts.append("These name their license but bring no text of it:\n\n" + "\n".join(without))
pathlib.Path(sys.argv[1]).write_text(line.join(parts) + "\n", encoding="utf-8")
print(f"{len(used)} packages, {len(texts)} texts, {len(without)} without a text")
