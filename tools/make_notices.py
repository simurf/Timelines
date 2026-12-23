#!/usr/bin/env python3
"""Builds crates/timelines-app/assets/THIRD-PARTY-NOTICES.txt.

The file lists every font, library and piece of data that ends up inside the Mac and
Windows apps, each with the licence text its licence asks us to pass on. The app shows it
under About > Licences, and the release zips carry it in their Licences folder.

Run it from the repository root after changing dependencies (needs cargo and the crates in
the local cargo registry, which any `cargo build` or `cargo fetch` puts there):

    python3 tools/make_notices.py          # rewrite the file
    python3 tools/make_notices.py --check  # exit 1 if the file is out of date

Where a crate offers a choice of licences ("MIT OR Apache-2.0") we take the first one we
can in this order: MIT, Zlib, BSD, ISC, 0BSD, Unlicense, Apache-2.0.
"""
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates/timelines-app/assets/THIRD-PARTY-NOTICES.txt")
FONTS = os.path.join(ROOT, "crates/timelines-app/assets/fonts")
TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"]
OUR_CRATES = {"timelines", "timelines-app"}
PREFERENCE = ["MIT", "Zlib", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD", "Unlicense", "Apache-2.0"]

MIT_TEMPLATE = """MIT License

Copyright (c) {holder}

Permission is hereby granted, free of charge, to any person obtaining a copy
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
SOFTWARE.
"""


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def shipped_packages():
    """(name, version) of every crate compiled into the shipped binaries, on any target."""
    found = set()
    for t in TARGETS:
        out = run("cargo", "tree", "-e", "normal", "--target", t, "-p", "timelines-app", "-p", "timelines",
                  "--prefix", "none", "--format", "{p}")
        for line in out.splitlines():
            parts = line.split()
            if len(parts) >= 2 and parts[1].startswith("v"):
                found.add((parts[0], parts[1][1:]))
    return found


def classify(text):
    t = text.lower()
    if "apache license" in t and "version 2.0" in t:
        return "Apache-2.0"
    if "unicode license" in t or "unicode, inc." in t:
        return "Unicode-3.0"
    if "this is free and unencumbered software" in t:
        return "Unlicense"
    if "permission is hereby granted" in t:
        return "MIT"
    if "provided 'as-is'" in t or "provided \"as-is\"" in t:
        return "Zlib"
    if "permission to use, copy, modify, and/or distribute" in t or "permission to use, copy, modify, and distribute" in t:
        return "0BSD" if "copyright notice and this permission notice appear" not in t else "ISC"
    if "redistribution and use in source and binary forms" in t:
        return "BSD-3-Clause" if "neither the name" in t or "names of its contributors" in t else "BSD-2-Clause"
    return None


def licence_files(pkg_dir):
    files = {}
    notices = []
    for name in sorted(os.listdir(pkg_dir)):
        low = name.lower()
        path = os.path.join(pkg_dir, name)
        if not os.path.isfile(path):
            continue
        if low.startswith("notice"):
            notices.append(open(path, encoding="utf-8", errors="replace").read())
        elif re.match(r"^(licen[cs]e|copying|unlicense|copyright)", low):
            text = open(path, encoding="utf-8", errors="replace").read()
            kind = classify(text)
            if kind and kind not in files:
                files[kind] = text
    return files, notices


def choose(expr):
    """The licences we take for an SPDX expression: one from each AND part."""
    expr = expr.replace("/", " OR ")
    parts = re.split(r"\s+AND\s+", expr)
    chosen = []
    for part in parts:
        options = [o.strip(" ()") for o in re.split(r"\s+OR\s+", part)]
        options = [o for o in options if o]
        for pref in PREFERENCE + ["Unicode-3.0", "OFL-1.1", "Ubuntu-font-1.0"]:
            if pref in options:
                chosen.append(pref)
                break
        else:
            sys.exit(f"don't know which licence to take from: {expr}")
    return chosen


def holder(pkg):
    authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in pkg.get("authors") or [])
    who = authors or f"the {pkg['name']} authors"
    repo = pkg.get("repository")
    return f"{who}" + (f" ({repo})" if repo else "")


def norm(text):
    return "\n".join(l.rstrip() for l in text.strip().replace("\r\n", "\n").splitlines())


def main():
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked"))
    by_id = {(p["name"], p["version"]): p for p in meta["packages"]}
    shipped = sorted(shipped_packages() - {(n, v) for n, v in by_id if n in OUR_CRATES})

    apache_text = None
    groups = {}  # licence text -> [crate labels]
    apache_crates = []
    for name, version in shipped:
        if name in OUR_CRATES:
            continue
        pkg = by_id[(name, version)]
        pkg_dir = os.path.dirname(pkg["manifest_path"])
        files, notices = licence_files(pkg_dir)
        if "Apache-2.0" in files and apache_text is None:
            apache_text = files["Apache-2.0"]
        label = f"{name} {version}"
        for lic in choose(pkg.get("license") or ""):
            if lic in ("OFL-1.1", "Ubuntu-font-1.0"):
                continue  # egui's built-in fonts: they have their own sections
            if lic == "Apache-2.0":
                apache_crates.append((label, holder(pkg), notices))
                continue
            text = files.get(lic)
            if text is None:
                if lic != "MIT":
                    sys.exit(f"{label}: no {lic} licence file in the crate")
                text = MIT_TEMPLATE.format(holder=holder(pkg))
            groups.setdefault(norm(text), []).append(label)

    out = []
    out.append("Timelines: third-party notices\n")
    out.append("Timelines includes the fonts, libraries and data listed below. Each is used under the licence\n"
               "shown with it, and these notices are passed on as those licences ask.\n")

    def section(title, body):
        out.append(f"=== {title}\n{norm(body)}\n")

    def font_file(path):
        return open(path, encoding="utf-8").read()

    reg_fonts = os.path.join(os.path.dirname(by_id[next(k for k in by_id if k[0] == "epaint_default_fonts")]["manifest_path"]), "fonts")
    section("Inter (font)", font_file(os.path.join(FONTS, "Inter-LICENSE.txt")))
    section("JetBrains Mono (font)", font_file(os.path.join(FONTS, "JetBrainsMono-LICENSE.txt")))
    section("Ubuntu Light (font, built into egui)", "Copyright 2010, 2011 Canonical Ltd.\n\n" + font_file(os.path.join(reg_fonts, "UFL.txt")))
    section("Hack (font, built into egui)", font_file(os.path.join(reg_fonts, "Hack-Regular.txt")))
    section("Noto Emoji (font, built into egui)", "Copyright 2013 Google Inc.\n\n" + font_file(os.path.join(reg_fonts, "OFL.txt")))
    section("emoji-icon-font and egui icons (fonts, built into egui)",
            font_file(os.path.join(reg_fonts, "emoji-icon-font-mit-license.txt")) + "\n\n" + font_file(os.path.join(reg_fonts, "egui-icons.txt")))
    section("pyaaf2 (the AAF definitions template was generated with it)", font_file(os.path.join(ROOT, "tools/licences/pyaaf2-LICENSE.txt")))

    common = open(os.path.join(ROOT, "scripts/ffmpeg-common.sh"), encoding="utf-8").read()
    ffmpeg_version = re.search(r"^FFMPEG_VERSION=(\S+)", common, re.M).group(1)
    zlib_version = re.search(r"^ZLIB_VERSION=(\S+)", common, re.M).group(1)
    ffmpeg_note = (
        "Timelines reads video with the ffmpeg and ffprobe programs from FFmpeg (https://ffmpeg.org), which\n"
        "it starts as separate programs. FFmpeg is free software under the GNU Lesser General Public License,\n"
        "version 2.1 or later, reproduced below. FFmpeg is a trademark of Fabrice Bellard.\n\n"
        f"The Mac and Windows apps both carry FFmpeg {ffmpeg_version}, built from its unmodified source with only\n"
        "LGPL code. The complete source and the scripts that build it are in the file whose name ends in\n"
        "\"ffmpeg-source.zip\", published next to the app in the same release. You may change FFmpeg and use your\n"
        "own build with Timelines: replace the ffmpeg and ffprobe files next to the Timelines program, or set\n"
        "TIMELINES_FFMPEG_DIR to the folder that holds yours.\n\n"
        "FFmpeg is based in part on the work of the Independent JPEG Group.\n\n")
    section("FFmpeg (the programs that read video)", ffmpeg_note + font_file(os.path.join(ROOT, "tools/licences/ffmpeg-LGPL-2.1.txt")))
    section(f"zlib {zlib_version} (in the Windows ffmpeg and ffprobe)", font_file(os.path.join(ROOT, "tools/licences/zlib-LICENSE.txt")))
    section("MinGW-w64 runtime (in the Windows ffmpeg and ffprobe)", font_file(os.path.join(ROOT, "tools/licences/mingw-w64-runtime-COPYING.txt")))

    for text, labels in sorted(groups.items(), key=lambda kv: kv[1][0]):
        kind = classify(text) or "licence"
        section(f"{', '.join(labels)} ({kind})", text)

    if apache_crates:
        if apache_text is None:
            sys.exit("no Apache-2.0 licence text found in any crate")
        lines = ["These crates are used under the Apache License, Version 2.0, reproduced below.\n"]
        for label, who, notices in apache_crates:
            lines.append(f"* {label}, by {who}")
            for n in notices:
                lines.append("  NOTICE:\n  " + norm(n).replace("\n", "\n  "))
        section("Crates under the Apache License 2.0", "\n".join(lines) + "\n\n" + apache_text)

    result = "\n".join(out)
    if "--check" in sys.argv:
        current = open(OUT, encoding="utf-8").read() if os.path.exists(OUT) else ""
        if current != result:
            sys.exit("THIRD-PARTY-NOTICES.txt is out of date: run python3 tools/make_notices.py")
        print("THIRD-PARTY-NOTICES.txt is up to date")
        return
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(result)
    print(f"wrote {OUT}: {len(shipped)} crates")


if __name__ == "__main__":
    main()
