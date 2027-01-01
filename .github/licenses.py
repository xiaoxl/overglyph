"""Collects the licenses of all third-party code in the program into one file that ships with it.

Usage: python .github/licenses.py <output file> [platform]
"""
import json
import pathlib
import re
import subprocess
import sys

sys.stdout.reconfigure(encoding="utf-8")  # The default encoding on Windows can't print every name.
out, *rest = sys.argv[1:]
target = rest[0] if rest else "x86_64-pc-windows-msvc"
run = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
meta = json.loads(subprocess.run(run, check=True, capture_output=True).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Only what goes into the program; test and build dependencies don't count.
used, todo = set(), [i for i in meta["workspace_members"] if packages[i]["name"] in ("overglyph", "overglyph-cli")]
while todo:
    this = todo.pop()
    if this not in used:
        used.add(this)
        deps = nodes[this]["deps"]
        todo += [d["pkg"] for d in deps if any(k["kind"] is None for k in d["dep_kinds"])]

NAMES = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense|ofl)", re.I)
texts, missing = {}, []
for package in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    label = f'{package["name"]} {package["version"]} ({package["license"] or package["license_file"]})'
    root = pathlib.Path(package["manifest_path"]).parent
    # Licenses that come with fonts and the like are one folder down.
    files = sorted(f for f in [*root.glob("*"), *root.glob("*/*")] if f.is_file() and NAMES.match(f.name))
    files = [f for f in files if f.suffix.lower() in ("", ".txt", ".md") or "-" in f.suffix]
    if not files:
        missing.append(f'{label}\n    {", ".join(package["authors"]) or "-"}\n    {package["repository"] or "-"}')
    for file in files:
        text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        texts.setdefault(text, []).append(label)

# For packages that only name their license, append the standard full text; the full text of Apache-2.0 is already in
# LICENSE.
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""
BSD = """Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""

line = "=" * 78
with open(out, "w", encoding="utf-8", newline="\n") as f:
    f.write("Overglyph includes the following third-party software.\n")
    for text, labels in sorted(texts.items(), key=lambda t: t[1][0]):
        f.write(f"\n{line}\n" + "\n".join(dict.fromkeys(labels)) + f"\n{line}\n\n{text}\n")
    f.write(f"\n{line}\nThese packages ship no license file; the license named in brackets applies.\n")
    f.write(f"{line}\n\n" + "\n".join(missing) + "\n")
    f.write(f"\nMIT:\n\n{MIT}\n\nBSD-3-Clause:\n\n{BSD}\n")
print(f"{len(used)} packages, {len(texts)} different licenses, {len(missing)} without a license file")
