#!/usr/bin/env python3
"""Generate THIRD_PARTY_NOTICES.txt for braindead (Python 3.11+, stdlib only).

Run from anywhere. Paths default to the repository root (the parent of this
script's directory).

    python scripts/notices.py            # write THIRD_PARTY_NOTICES.txt
    python scripts/notices.py --check    # exit 1 if the file is out of date
    python scripts/notices.py --report   # also print license coverage

The package list comes from `cargo metadata --locked --format-version 1`,
which covers every package in Cargo.lock for every target platform,
transitive dependencies included. Workspace members are left out. For each
package the license, copyright, notice and authors files shipped in the
crate root are reproduced verbatim (line endings and trailing whitespace
normalised); identical texts are printed once. The output contains no local
paths, timestamps or host details, so it is identical on every machine for
the same Cargo.lock.

Generation fails when a package declares a license for which neither the
crate nor this script provides a text; extend FALLBACK_TEXTS or the special
cases below after checking the upstream crate.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = "THIRD_PARTY_NOTICES.txt"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
DOWNLOAD = "https://static.crates.io/crates/{name}/{name}-{version}.crate"
WIDTH = 78

# Top-level files in a crate that carry license, copyright or notice text.
NOTICE_FILE = re.compile(
    r"^(licen[cs]e|copying|copyright|notice|unlicense|authors)([-_.].*)?$", re.I
)

# Licenses whose terms ask for the source of the covered files to stay
# available. A package that can only be used under one of these gets a
# source availability entry.
SOURCE_LICENSES = re.compile(r"^(MPL-|LGPL-|GPL-|EPL-|CDDL-)")

# Standard texts used when a crate refers to a license without shipping it.
MIT_TERMS = """\
MIT License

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
SOFTWARE."""

FALLBACK_TEXTS = {"MIT": MIT_TERMS}


class NoticeError(Exception):
    pass


# ---------------------------------------------------------------------------
# SPDX expressions


def parse_spdx(expr: str):
    """Parse an SPDX expression into nested ("or"|"and", [...]) / str nodes."""
    expr = expr.replace("/", " OR ")  # legacy crates.io syntax
    tokens = re.findall(r"\(|\)|[^\s()]+", expr)
    pos = 0

    def peek():
        return tokens[pos] if pos < len(tokens) else None

    def take():
        nonlocal pos
        pos += 1
        return tokens[pos - 1]

    def primary():
        tok = take()
        if tok == "(":
            node = disjunction()
            if take() != ")":
                raise NoticeError(f"unbalanced SPDX expression: {expr}")
            return node
        if peek() == "WITH":
            take()
            return f"{tok} WITH {take()}"
        return tok

    def conjunction():
        items = [primary()]
        while peek() == "AND":
            take()
            items.append(primary())
        return items[0] if len(items) == 1 else ("and", items)

    def disjunction():
        items = [conjunction()]
        while peek() == "OR":
            take()
            items.append(conjunction())
        return items[0] if len(items) == 1 else ("or", items)

    node = disjunction()
    if pos != len(tokens):
        raise NoticeError(f"cannot parse SPDX expression: {expr}")
    return node


def leaves(node) -> list[str]:
    if isinstance(node, str):
        return [node]
    return [leaf for child in node[1] for leaf in leaves(child)]


def covered(node, have: set[str]) -> bool:
    if isinstance(node, str):
        return node in have
    test = any if node[0] == "or" else all
    return test(covered(child, have) for child in node[1])


def uncovered(node, have: set[str]) -> list[str]:
    """Leaves that would have to gain a text for the expression to be covered."""
    if covered(node, have):
        return []
    if isinstance(node, str):
        return [node]
    if node[0] == "and":
        return [leaf for child in node[1] for leaf in uncovered(child, have)]
    return leaves(node)


def requires_source(node) -> bool:
    """True when some required part of the expression is source-copyleft only."""
    if isinstance(node, str):
        return bool(SOURCE_LICENSES.match(node))
    if node[0] == "or":
        return all(requires_source(child) for child in node[1])
    return any(requires_source(child) for child in node[1])


# ---------------------------------------------------------------------------
# License text detection


def detect(text: str) -> set[str]:
    """SPDX ids whose full terms appear in a license file."""
    found: set[str] = set()
    low = " ".join(text.lower().split())
    if "unicode license v3" in low:
        found.add("Unicode-3.0")
    elif "permission is hereby granted, free of charge" in low:
        if "the above copyright notice and this permission notice shall be included" in low:
            found.add("MIT")
        else:
            found.add("MIT-0")
    if "apache license" in low and "terms and conditions for use, reproduction, and distribution" in low:
        found.add("Apache-2.0")
        if "llvm exceptions" in low:
            found.add("Apache-2.0 WITH LLVM-exception")
    if "mozilla public license version 2.0" in low:
        found.add("MPL-2.0")
    if "this is free and unencumbered software released into the public domain" in low:
        found.add("Unlicense")
    if "cc0 1.0 universal" in low:
        found.add("CC0-1.0")
    if "this software is provided 'as-is'" in low and "altered source versions must be plainly marked" in low:
        found.add("Zlib")
    return found


def normalise(raw: bytes) -> str:
    text = raw.decode("utf-8").lstrip("﻿")
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").replace("\r", "\n").split("\n")]
    while lines and not lines[0]:
        lines.pop(0)
    while lines and not lines[-1]:
        lines.pop()
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Data collection


def cargo_metadata(root: Path) -> dict:
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1",
           "--manifest-path", str(root / "Cargo.toml")]
    try:
        out = subprocess.run(cmd, check=True, capture_output=True, text=True, encoding="utf-8")
    except FileNotFoundError as exc:
        raise NoticeError("cargo is not on PATH") from exc
    except subprocess.CalledProcessError as exc:
        raise NoticeError(f"cargo metadata failed:\n{exc.stderr.strip()}") from exc
    return json.loads(out.stdout)


def lock_checksums(root: Path) -> dict[tuple[str, str], str]:
    with open(root / "Cargo.lock", "rb") as fh:
        lock = tomllib.load(fh)
    return {(p["name"], p["version"]): p["checksum"]
            for p in lock.get("package", []) if "checksum" in p}


def collect(meta: dict) -> tuple[str, list[dict]]:
    members = set(meta["workspace_members"])
    product = next(p for p in meta["packages"] if p["id"] in members)
    packages = []
    for pkg in meta["packages"]:
        if pkg["id"] in members:
            continue
        if not pkg.get("license"):
            raise NoticeError(f"{pkg['name']} {pkg['version']} declares no SPDX license")
        crate_dir = Path(pkg["manifest_path"]).parent
        names = sorted((f for f in os.listdir(crate_dir)
                        if NOTICE_FILE.match(f) and (crate_dir / f).is_file()), key=str.lower)
        if pkg.get("license_file"):
            extra = (crate_dir / pkg["license_file"]).resolve()
            rel = extra.relative_to(crate_dir.resolve()).as_posix()
            if rel not in names:
                names.append(rel)
        files = [(name, normalise((crate_dir / name).read_bytes())) for name in names]
        packages.append({
            "name": pkg["name"],
            "version": pkg["version"],
            "license": pkg["license"],
            "expr": parse_spdx(pkg["license"]),
            "authors": pkg.get("authors") or [],
            "repository": (pkg.get("repository") or "").removesuffix(".git"),
            "source": pkg.get("source"),
            "files": [f for f in files if f[1]],
        })
    packages.sort(key=lambda p: (p["name"], [int(x) if x.isdigit() else x
                                             for x in re.split(r"[.+-]", p["version"])]))
    name = product["name"]
    return f"{name[:1].upper()}{name[1:]} {product['version']}", packages


def apply_fallbacks(packages: list[dict]) -> list[str]:
    """Attach standard texts where a crate names a license it does not ship."""
    # full_moon and full_moon_derive declare MPL-2.0 without bundling the
    # standard terms. Use the complete MPL text from our locked option-ext.
    for package in packages:
        if package["name"] == "option-ext":
            for _, text in package["files"]:
                if "MPL-2.0" in detect(text) and "Exhibit B" in text:
                    FALLBACK_TEXTS["MPL-2.0"] = text
    gaps = []
    for pkg in packages:
        have = set().union(*(detect(text) for _, text in pkg["files"])) if pkg["files"] else set()
        pkg["detected"] = have
        pkg["fallbacks"] = []
        missing = uncovered(pkg["expr"], have)
        # A license file can say that parts remain under MIT without the text.
        mentions_mit = any(re.search(r"licensed under the mit license", text, re.I)
                           for _, text in pkg["files"])
        if mentions_mit and "MIT" not in have:
            missing.append("MIT")
        for spdx in dict.fromkeys(missing):
            if spdx in FALLBACK_TEXTS:
                pkg["fallbacks"].append(spdx)
                have.add(spdx)
        if not covered(pkg["expr"], have):
            gaps.append(f"{pkg['name']} {pkg['version']}: no text for "
                        + ", ".join(uncovered(pkg["expr"], have)))
    return gaps


# ---------------------------------------------------------------------------
# Rendering


def rule(char: str = "=") -> str:
    return char * WIDTH


def render(product: str, packages: list[dict], checksums: dict) -> str:
    texts: dict[str, dict] = {}  # sha256 -> {"text", "label", "users"}

    def register(text: str, label: str, user: str) -> str:
        key = hashlib.sha256(text.encode("utf-8")).hexdigest()
        entry = texts.setdefault(key, {"text": text, "labels": [], "users": []})
        if label not in entry["labels"]:
            entry["labels"].append(label)
        entry["users"].append(user)
        return key

    for pkg in packages:
        ident = f"{pkg['name']} {pkg['version']}"
        pkg["refs"] = []
        for name, text in pkg["files"]:
            pkg["refs"].append(register(text, name, f"{ident} ({name})"))
        for spdx in pkg["fallbacks"]:
            pkg["refs"].append(register(FALLBACK_TEXTS[spdx], f"standard {spdx} text",
                                        f"{ident} (standard {spdx} text)"))
    number = {key: i for i, key in enumerate(texts, 1)}

    out: list[str] = []
    out += [
        rule(),
        f"THIRD-PARTY SOFTWARE NOTICES FOR {product.upper()}",
        rule(),
        "",
        f"{product} is licensed under the Apache License, Version 2.0 (see the",
        "LICENSE file). It is built from the third-party Rust crates listed below.",
        "Each crate remains under its own license; the license, copyright and",
        "notice files shipped with each crate are reproduced in part 4 and are",
        "referred to by number (#N).",
        "",
        "The list covers every package in Cargo.lock for all target platforms,",
        "including transitive dependencies, so a build for one platform contains",
        "only a subset of them. Where a crate offers a choice of licenses (\"OR\"),",
        "all of its license texts are included and no particular choice is implied.",
        "",
        "This file is generated by scripts/notices.py from",
        "`cargo metadata --locked --format-version 1`. Do not edit it by hand.",
        "",
        "Contents",
        "  1. Packages",
        "  2. Source code availability",
        "  3. Additional notes",
        "  4. License, copyright and notice texts",
        "",
        "",
        rule(),
        f"1. PACKAGES ({len(packages)})",
        rule(),
        "",
    ]
    for pkg in packages:
        out.append(f"{pkg['name']} {pkg['version']}")
        out.append(f"    License:    {pkg['license']}")
        if pkg["authors"]:
            out.append(f"    Authors:    {pkg['authors'][0]}")
            out += [f"                {a}" for a in pkg["authors"][1:]]
        if pkg["repository"]:
            out.append(f"    Repository: {pkg['repository']}")
        out.append("    Texts:      " + ", ".join(f"#{number[k]}" for k in dict.fromkeys(pkg["refs"])))
        out.append("")

    out += ["", rule(), "2. SOURCE CODE AVAILABILITY", rule(), ""]
    source_pkgs = [p for p in packages if requires_source(p["expr"])]
    if not source_pkgs:
        out += ["No package requires a separate source code offer.", ""]
    for pkg in source_pkgs:
        ident = f"{pkg['name']} {pkg['version']}"
        out.append(f"{ident} ({pkg['license']})")
        out.append("")
        out += [
            f"    {product} contains {ident} without modification. The Source",
            "    Code Form of this exact version, as published on crates.io, is",
            "    available at:",
            "",
        ]
        if pkg["source"] == CRATES_IO:
            url = DOWNLOAD.format(name=pkg["name"], version=pkg["version"])
            out.append(f"        {url}")
            checksum = checksums.get((pkg["name"], pkg["version"]))
            if checksum:
                out.append(f"        SHA-256: {checksum}")
            out += [
                "",
                "    The .crate file is a gzip-compressed tar archive. To obtain and",
                "    unpack it, for example:",
                "",
                f"        curl -L -o {pkg['name']}-{pkg['version']}.crate {url}",
                f"        tar -xzf {pkg['name']}-{pkg['version']}.crate",
                "",
                "    Cargo also fetches the same archive when it builds this project",
                "    (it is verified against the checksum recorded in Cargo.lock).",
            ]
        if pkg["repository"]:
            out += ["", f"    Upstream repository: {pkg['repository']}"]
        out.append(f"    The license text is reproduced in part 4 as "
                   + ", ".join(f"text #{number[k]}" for k in dict.fromkeys(pkg["refs"])) + ".")
        out.append("")

    out += ["", rule(), "3. ADDITIONAL NOTES", rule(), ""]
    notes = 0
    for pkg in packages:
        for spdx in pkg["fallbacks"]:
            notes += 1
            ident = f"{pkg['name']} {pkg['version']}"
            why = ("its license files state that some contributions remain under "
                   f"the {spdx} license" if spdx not in leaves(pkg["expr"])
                   else f"it is licensed under {spdx}")
            out += wrap(
                f"{ident}: {why}, but the crate does not include a copy of "
                f"that license text. The standard {spdx} terms are reproduced as "
                f"text #{number[next(k for k in pkg['refs'] if texts[k]['text'] == FALLBACK_TEXTS[spdx])]}. "
                "Copyright remains with the respective authors" + (f", as recorded in {pkg['repository']}." if pkg["repository"] else "."))
            out.append("")
    if not notes:
        out += ["None.", ""]

    out += ["", rule(), "4. LICENSE, COPYRIGHT AND NOTICE TEXTS", rule(), ""]
    for key, entry in texts.items():
        out.append(rule("-"))
        out.append(f"Text #{number[key]}: " + " / ".join(entry["labels"]))
        out.append("Used by:")
        out += [f"  {u}" for u in entry["users"]]
        out.append(rule("-"))
        out.append("")
        out.append(entry["text"])
        out.append("")
        out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


def wrap(text: str) -> list[str]:
    lines, line = [], ""
    for word in text.split():
        if line and len(line) + 1 + len(word) > WIDTH:
            lines.append(line)
            line = word
        else:
            line = f"{line} {word}" if line else word
    return lines + ([line] if line else [])


def report(packages: list[dict]) -> str:
    rows = []
    for pkg in packages:
        status = "ok" if covered(pkg["expr"], pkg["detected"]) else "fallback"
        extra = f" + standard {', '.join(pkg['fallbacks'])}" if pkg["fallbacks"] else ""
        rows.append(f"  {status:8} {pkg['name']} {pkg['version']}: {pkg['license']}; "
                    f"files {', '.join(n for n, _ in pkg['files']) or '-'}; "
                    f"found {', '.join(sorted(pkg['detected'])) or '-'}{extra}")
    return "\n".join(rows)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root")
    parser.add_argument("--output", type=Path, help=f"output file (default ROOT/{OUTPUT})")
    parser.add_argument("--check", action="store_true", help="fail if the file is out of date")
    parser.add_argument("--report", action="store_true", help="print license coverage")
    args = parser.parse_args()
    output = args.output or args.root / OUTPUT

    try:
        product, packages = collect(cargo_metadata(args.root))
        gaps = apply_fallbacks(packages)
        if args.report:
            print(report(packages), file=sys.stderr)
        if gaps:
            raise NoticeError("license texts missing:\n  " + "\n  ".join(gaps))
        content = render(product, packages, lock_checksums(args.root))
    except NoticeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if args.check:
        current = output.read_bytes().decode("utf-8") if output.exists() else ""
        if current.replace("\r\n", "\n") != content:
            print(f"error: {output.name} is out of date; run python scripts/notices.py",
                  file=sys.stderr)
            return 1
        print(f"{output.name} is up to date ({len(packages)} packages)")
        return 0
    output.write_bytes(content.encode("utf-8"))
    print(f"wrote {output.name} ({len(packages)} packages)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
