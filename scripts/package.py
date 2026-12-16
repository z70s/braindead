#!/usr/bin/env python3
"""Package a braindead release archive (Python 3.11+, stdlib only).

Run from anywhere. Paths default to the repository root (the parent of this
script's directory).

    python scripts/package.py                       # host build in target/release
    python scripts/package.py --target aarch64-apple-darwin
    python scripts/package.py --verify-only --tag v1.1.0

Each archive contains the executable (braindead or braindead.exe), the core
root files (renium-plugin.json, AGENTS.md, README.md, LICENSE,
THIRD_PARTY_NOTICES.txt), and allowed setup guides, SVG assets (under assets/)
and evidence documents (under docs/evidence/ or evidence/) referenced directly
or indirectly by README.md, including assets/astra/banner.svg.
The accompanying <archive>.sha256 file uses `sha256sum` format.

Before packaging, the version in Cargo.toml must equal the top-level
"version" of renium-plugin.json, match THIRD_PARTY_NOTICES.txt, and match
the tag when --tag is given.
"""

from __future__ import annotations

import argparse
from collections import deque
import gzip
import hashlib
from html.parser import HTMLParser
import io
import json
import os
import platform
import posixpath
import re
import stat
import sys
import tarfile
import time
import tomllib
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

NAME = "braindead"
ROOT = Path(__file__).resolve().parent.parent
CORE_DOCS = (
    "renium-plugin.json",
    "AGENTS.md",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
)
REQUIRED_ASSETS = (
    "assets/astra/banner.svg",
)
SETUP_GUIDES = (
    "docs/hooks.md",
    "docs/workflow.md",
    "docs/playtest.md",
    "docs/agent-instructions.md",
)

# Rust target triple -> (platform label in the archive name, archive format)
TARGETS = {
    "x86_64-pc-windows-msvc": ("windows-x64", "zip"),
    "aarch64-apple-darwin": ("macos-arm64", "tar.gz"),
    "x86_64-apple-darwin": ("macos-x64", "tar.gz"),
    "x86_64-unknown-linux-gnu": ("linux-x64", "tar.gz"),
    "x86_64-unknown-linux-musl": ("linux-x64", "tar.gz"),
}

SEMVER = re.compile(r"^\d+\.\d+\.\d+$")
DRIVE_PREFIX = re.compile(r"^[A-Za-z]:")
REF_LINK_DEF = re.compile(
    r"^[ ]{0,3}\[([^\]\n]+)\]:[ \t]*(?:\n[ \t]*)?(?:<([^>\n]+)>|([^\s<>]+))"
    r"(?:[ \t]+(?:\"[^\"]*\"|'[^']*'|\([^)]*\)))?[ \t]*$",
    re.MULTILINE,
)
CSS_URL = re.compile(r"url\(\s*(?:\"([^\"]*)\"|'([^']*)'|([^)\s\"']+))\s*\)", re.IGNORECASE)
INVALID_SEGMENT_CHARS = set('<>:"|?*')
WINDOWS_RESERVED_NAMES = frozenset(
    {"con", "prn", "aux", "nul"}
    | {f"com{i}" for i in range(1, 10)}
    | {f"lpt{i}" for i in range(1, 10)}
)


class PackageError(Exception):
    pass


def exe_name(target: str) -> str:
    if target not in TARGETS:
        raise PackageError(f"unknown target {target!r}; known: {', '.join(TARGETS)}")
    return NAME + (".exe" if "windows" in target else "")


def archive_name(version: str, target: str) -> str:
    if target not in TARGETS:
        raise PackageError(f"unknown target {target!r}; known: {', '.join(TARGETS)}")
    label, fmt = TARGETS[target]
    return f"{NAME}-{version}-{label}.{fmt}"


def host_target() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "x64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
    triple = {
        ("Windows", "x86_64"): "x86_64-pc-windows-msvc",
        ("Darwin", "aarch64"): "aarch64-apple-darwin",
        ("Darwin", "x86_64"): "x86_64-apple-darwin",
        ("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
    }.get((system, arch))
    if triple is None:
        raise PackageError(f"unsupported host {system}/{machine}; pass --target")
    return triple


def read_versions(root: Path) -> tuple[str, str]:
    cargo_path = root / "Cargo.toml"
    plugin_path = root / "renium-plugin.json"
    try:
        cargo = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
        cargo_name = cargo["package"]["name"]
        cargo_version = cargo["package"]["version"]
    except FileNotFoundError:
        raise PackageError(f"missing {cargo_path}") from None
    except (KeyError, TypeError, tomllib.TOMLDecodeError) as err:
        raise PackageError(f"cannot read package metadata from {cargo_path}: {err}") from None
    if cargo_name != NAME:
        raise PackageError(f"unexpected Cargo.toml package.name {cargo_name!r} (expected {NAME!r})")

    try:
        plugin = json.loads(plugin_path.read_text(encoding="utf-8-sig"))
        plugin_version = plugin["version"]
    except FileNotFoundError:
        raise PackageError(f"missing {plugin_path}") from None
    except (KeyError, TypeError, json.JSONDecodeError) as err:
        raise PackageError(f"cannot read top-level \"version\" from {plugin_path}: {err}") from None
    if (
        plugin.get("name") != NAME
        or plugin.get("schemaVersion") != 1
        or plugin.get("guide") != "AGENTS.md"
        or plugin.get("executable")
        != {
            "windows": ["braindead.exe", "plugin"],
            "macos": ["braindead", "plugin"],
            "linux": ["braindead", "plugin"],
        }
    ):
        raise PackageError("plugin manifest name, schemaVersion, guide or executable does not match the archive layout")
    return str(cargo_version), str(plugin_version)


def _strip_markdown_code(text: str) -> str:
    """Remove fenced code blocks, inline code spans, and HTML comments."""
    out_lines: list[str] = []
    fence_char = ""
    fence_len = 0
    for line in text.splitlines():
        stripped = line.lstrip(" ")
        indent = len(line) - len(stripped)
        if not fence_char:
            if indent <= 3:
                match = re.match(r"^(`{3,}|~{3,})", stripped)
                if match and (match.group(1)[0] == "~" or "`" not in stripped[match.end():]):
                    fence_char = match.group(1)[0]
                    fence_len = len(match.group(1))
                    out_lines.append("")
                    continue
            out_lines.append(line)
        else:
            if indent <= 3 and re.match(rf"^{re.escape(fence_char)}{{{fence_len},}}[ \t]*$", stripped):
                fence_char = ""
                fence_len = 0
            out_lines.append("")

    joined = "\n".join(out_lines)

    # Strip inline code spans using CommonMark backtick-run matching.
    result: list[str] = []
    i = 0
    n = len(joined)
    while i < n:
        if joined[i] == "`":
            j = i
            while j < n and joined[j] == "`":
                j += 1
            run_len = j - i
            k = j
            closed = -1
            while k < n:
                if joined[k] == "`":
                    m = k
                    while m < n and joined[m] == "`":
                        m += 1
                    if m - k == run_len:
                        closed = m
                        break
                    k = m
                else:
                    k += 1
            if closed != -1:
                result.append(" ")
                i = closed
            else:
                result.append(joined[i:j])
                i = j
        else:
            result.append(joined[i])
            i += 1

    cleaned = "".join(result)
    return re.sub(r"<!--.*?-->", "", cleaned, flags=re.DOTALL)


def _parse_srcset(value: str) -> list[str]:
    refs: list[str] = []
    for candidate in value.split(","):
        parts = candidate.strip().split()
        if parts:
            refs.append(parts[0])
    return refs


class _HtmlRefExtractor(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.refs: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag = tag.lower()
        attr_map = {k.lower(): v for k, v in attrs if v is not None}
        if tag in ("img", "source"):
            if "src" in attr_map:
                self.refs.append(attr_map["src"])
            if "srcset" in attr_map:
                self.refs.extend(_parse_srcset(attr_map["srcset"]))
        elif tag == "a":
            if "href" in attr_map:
                self.refs.append(attr_map["href"])
        elif tag == "object":
            if "data" in attr_map:
                self.refs.append(attr_map["data"])
        elif tag == "image":
            for key in ("href", "xlink:href"):
                if key in attr_map:
                    self.refs.append(attr_map[key])


def _is_escaped(text: str, pos: int) -> bool:
    backslashes = 0
    i = pos - 1
    while i >= 0 and text[i] == "\\":
        backslashes += 1
        i -= 1
    return backslashes % 2 == 1


def _extract_markdown_inline_links(text: str) -> list[str]:
    refs: list[str] = []
    n = len(text)
    i = 0
    while i < n - 1:
        if text[i] == "]" and text[i + 1] == "(" and not _is_escaped(text, i):
            p = i + 2
            while p < n and text[p] in " \t\r\n":
                p += 1
            if p >= n:
                break
            if text[p] == "<":
                end = p + 1
                while end < n and text[end] not in ">\n":
                    end += 1
                if end < n and text[end] == ">":
                    dest = text[p + 1 : end]
                    tail = end + 1
                    close = _skip_markdown_title_to_close(text, tail)
                    if close != -1:
                        refs.append(dest)
            else:
                start = p
                depth = 0
                while p < n and text[p] not in " \t\r\n":
                    ch = text[p]
                    if ch == "(":
                        depth += 1
                    elif ch == ")":
                        if depth == 0:
                            break
                        depth -= 1
                    p += 1
                dest = text[start:p]
                close = _skip_markdown_title_to_close(text, p)
                if dest and close != -1:
                    refs.append(dest)
        i += 1
    return refs


def _skip_markdown_title_to_close(text: str, pos: int) -> int:
    n = len(text)
    p = pos
    while p < n and text[p] in " \t\r\n":
        p += 1
    if p < n and text[p] == ")":
        return p
    if p < n and text[p] in "\"'(":
        quote = ")" if text[p] == "(" else text[p]
        p += 1
        while p < n:
            if text[p] == "\\" and p + 1 < n:
                p += 2
                continue
            if text[p] == quote:
                p += 1
                break
            p += 1
        while p < n and text[p] in " \t\r\n":
            p += 1
        if p < n and text[p] == ")":
            return p
    return -1


def _extract_markdown_refs(text: str) -> list[str]:
    cleaned = _strip_markdown_code(text)
    parser = _HtmlRefExtractor()
    parser.feed(cleaned)
    parser.close()
    refs = list(parser.refs)
    refs.extend(_extract_markdown_inline_links(cleaned))
    for match in REF_LINK_DEF.finditer(cleaned):
        dest = match.group(2) if match.group(2) is not None else match.group(3)
        if dest:
            refs.append(dest)
    return refs


def _extract_css_urls(text: str) -> list[str]:
    urls: list[str] = []
    for match in CSS_URL.finditer(text):
        val = next(g for g in match.groups() if g is not None)
        urls.append(val)
    return urls


def _extract_svg_refs(path: Path, rel: str) -> list[str]:
    try:
        root_el = ET.fromstring(path.read_bytes())
    except ET.ParseError as err:
        raise PackageError(f"invalid SVG XML in {rel}: {err}") from None
    local_tag = root_el.tag.split("}", 1)[-1]
    if local_tag != "svg":
        raise PackageError(f"{rel} does not have an <svg> root element (found <{local_tag}>)")

    refs: list[str] = []
    for el in root_el.iter():
        for key, value in el.attrib.items():
            local_attr = key.split("}", 1)[-1].lower()
            if local_attr in ("href", "src"):
                refs.append(value)
            elif local_attr == "style":
                refs.extend(_extract_css_urls(value))
        if el.tag.split("}", 1)[-1].lower() == "style" and el.text:
            refs.extend(_extract_css_urls(el.text))
    return refs


def _validate_archive_path(rel: str, *, context: str) -> None:
    if not rel or rel.startswith("/") or rel.endswith("/") or "\\" in rel:
        raise PackageError(f"{context}: invalid archive path {rel!r}")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in rel):
        raise PackageError(f"{context}: control character in path {rel!r}")
    for segment in rel.split("/"):
        if not segment or segment in (".", ".."):
            raise PackageError(f"{context}: invalid path segment {segment!r} in {rel!r}")
        if segment.startswith("."):
            raise PackageError(f"{context}: hidden path segment {segment!r} in {rel!r}")
        if any(ch in INVALID_SEGMENT_CHARS for ch in segment):
            raise PackageError(f"{context}: cross-platform invalid character in {rel!r}")
        if segment[-1] in (" ", "."):
            raise PackageError(f"{context}: trailing dot or space in {rel!r}")
        stem = segment.split(".", 1)[0].lower()
        if stem in WINDOWS_RESERVED_NAMES:
            raise PackageError(f"{context}: Windows reserved filename {segment!r} in {rel!r}")


def _is_allowed_reference_target(rel: str) -> bool:
    if rel in CORE_DOCS or rel in SETUP_GUIDES:
        return True
    parts = rel.split("/")
    if parts[0] == "assets" and len(parts) >= 2 and rel.endswith(".svg"):
        return True
    if parts[0] == "evidence" and len(parts) >= 2 and rel.endswith(".md"):
        return True
    if len(parts) >= 3 and parts[0] == "docs" and parts[1] == "evidence" and rel.endswith(".md"):
        return True
    return False


def _resolve_local_ref(source_rel: str, raw_target: str) -> str | None:
    raw = raw_target.strip()
    if not raw or raw.startswith("#"):
        return None
    if "\\" in raw:
        raise PackageError(f"{source_rel} uses backslash path {raw_target!r}")
    if DRIVE_PREFIX.match(raw):
        raise PackageError(f"{source_rel} references absolute drive path {raw_target!r}")

    parsed = urllib.parse.urlsplit(raw)
    if parsed.scheme:
        scheme = parsed.scheme.lower()
        if scheme in ("http", "https", "mailto"):
            return None
        if scheme == "data" and source_rel.endswith(".svg"):
            return None
        raise PackageError(f"{source_rel} references unsupported URI scheme {raw_target!r}")
    if parsed.netloc:
        raise PackageError(f"{source_rel} references protocol-relative URL {raw_target!r}")

    path = urllib.parse.unquote(parsed.path)
    if not path:
        return None
    if "\\" in path:
        raise PackageError(f"{source_rel} uses backslash path {raw_target!r}")
    if DRIVE_PREFIX.match(path) or path.startswith("/"):
        raise PackageError(f"{source_rel} references absolute path {raw_target!r}")
    if path.endswith("/"):
        raise PackageError(f"{source_rel} references directory path {raw_target!r}")

    base_dir = posixpath.dirname(source_rel)
    joined = posixpath.join(base_dir, path) if base_dir else path
    norm = posixpath.normpath(joined)
    if norm in ("", ".", "..") or norm.startswith("../") or norm.startswith("/"):
        raise PackageError(f"{source_rel} escapes repository root via {raw_target!r}")

    _validate_archive_path(norm, context=f"{source_rel} reference {raw_target!r}")
    if not _is_allowed_reference_target(norm):
        raise PackageError(
            f"{source_rel} references disallowed local path {norm!r} (from {raw_target!r}); "
            "only core root docs, approved setup guides, assets/**/*.svg, and "
            "docs/evidence/**/*.md (or evidence/**/*.md) may be packaged"
        )
    return norm


def _resolve_repo_file(
    root: Path, rel: str, *, dir_cache: dict[Path, set[str]] | None = None
) -> Path:
    _validate_archive_path(rel, context="package path")
    root_resolved = root.resolve()
    cur = root
    for part in rel.split("/"):
        if not cur.is_dir():
            raise PackageError(f"missing {root / rel}")
        if dir_cache is not None and cur in dir_cache:
            entries = dir_cache[cur]
        else:
            entries = set(os.listdir(cur))
            if dir_cache is not None:
                dir_cache[cur] = entries
        if part not in entries:
            raise PackageError(f"missing or case-mismatched {rel} under {root}")
        cur = cur / part
        if cur.is_symlink():
            raise PackageError(f"symlink not allowed in release package: {rel}")

    if not cur.is_file() or cur.stat().st_size == 0:
        raise PackageError(f"missing or empty {cur}")
    if not cur.resolve().is_relative_to(root_resolved):
        raise PackageError(f"path escapes repository root: {rel}")
    return cur


def collect_package_files(root: Path) -> tuple[str, ...]:
    """Return the validated, deterministic list of non-binary archive files."""
    dir_cache: dict[Path, set[str]] = {}
    for doc in CORE_DOCS:
        _resolve_repo_file(root, doc, dir_cache=dir_cache)

    discovered: set[str] = set()
    visited: set[str] = set()
    queue: deque[str] = deque(["README.md"])

    while queue:
        current = queue.popleft()
        if current in visited:
            continue
        visited.add(current)

        src = _resolve_repo_file(root, current, dir_cache=dir_cache)
        if current.endswith(".md"):
            try:
                text = src.read_text(encoding="utf-8")
            except UnicodeDecodeError as err:
                raise PackageError(f"{current} is not valid UTF-8: {err}") from None
            raw_refs = _extract_markdown_refs(text)
        elif current.endswith(".svg"):
            raw_refs = _extract_svg_refs(src, current)
        else:
            continue

        for raw in raw_refs:
            target = _resolve_local_ref(current, raw)
            if target is None:
                continue
            _resolve_repo_file(root, target, dir_cache=dir_cache)
            discovered.add(target)
            if target not in visited and (target.endswith(".md") or target.endswith(".svg")):
                if target not in CORE_DOCS or target == "README.md":
                    queue.append(target)

    for required in REQUIRED_ASSETS:
        if required not in discovered:
            raise PackageError(f"README.md must reference {required}")

    files = (*CORE_DOCS, *sorted(discovered - set(CORE_DOCS)))

    # Guard against case-insensitive collisions and file/directory prefix conflicts across all 4 platforms.
    seen_lower: dict[str, str] = {}
    all_names = (*files, NAME, f"{NAME}.exe")
    for name in all_names:
        low = name.lower()
        if low in seen_lower:
            raise PackageError(f"case-insensitive archive path collision: {seen_lower[low]!r} vs {name!r}")
        seen_lower[low] = name

    dir_prefixes: set[str] = set()
    for name in all_names:
        parent = posixpath.dirname(name)
        while parent:
            dir_prefixes.add(parent.lower())
            parent = posixpath.dirname(parent)
    for name in all_names:
        if name.lower() in dir_prefixes:
            raise PackageError(f"archive path conflicts with directory prefix: {name!r}")

    return files


def verify_notices(root: Path, version: str) -> None:
    notices_path = _resolve_repo_file(root, "THIRD_PARTY_NOTICES.txt")
    try:
        text = notices_path.read_text(encoding="utf-8")
    except UnicodeDecodeError as err:
        raise PackageError(f"THIRD_PARTY_NOTICES.txt is not valid UTF-8: {err}") from None
    expected_header = f"THIRD-PARTY SOFTWARE NOTICES FOR {NAME.upper()} {version}"
    header_lines = [line.strip() for line in text.splitlines()[:5]]
    if expected_header not in header_lines:
        raise PackageError(
            f"THIRD_PARTY_NOTICES.txt header does not match {NAME} {version} "
            "(regenerate with python scripts/notices.py)"
        )


def verify_inputs(root: Path, tag: str | None) -> str:
    cargo_version, plugin_version = read_versions(root)
    if not SEMVER.match(cargo_version):
        raise PackageError(f"Cargo.toml version {cargo_version!r} is not X.Y.Z")
    if plugin_version != cargo_version:
        raise PackageError(
            f"version mismatch: Cargo.toml {cargo_version}, renium-plugin.json {plugin_version}"
        )
    if tag is not None:
        tag = tag.removeprefix("refs/tags/")
        if tag != f"v{cargo_version}":
            raise PackageError(f"tag {tag!r} does not match version (expected v{cargo_version})")
    collect_package_files(root)
    verify_notices(root, cargo_version)
    return cargo_version


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_archive(archive: Path, members: list[tuple[str, Path, bool]], fmt: str) -> None:
    """members: (name in archive, source path, executable)."""
    if fmt not in ("zip", "tar.gz"):
        raise PackageError(f"unsupported archive format {fmt!r}")
    mtime = int(os.environ.get("SOURCE_DATE_EPOCH", time.time()))
    tmp = archive.with_name(archive.name + ".partial")
    try:
        if fmt == "zip":
            stamp = time.gmtime(max(mtime, 315532800))[:6]  # zip cannot store dates before 1980
            with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                for name, src, executable in members:
                    info = zipfile.ZipInfo(name, date_time=stamp)
                    info.compress_type = zipfile.ZIP_DEFLATED
                    info.external_attr = ((0o755 if executable else 0o644) | stat.S_IFREG) << 16
                    info.create_system = 3  # unix, so the mode bits are honoured
                    zf.writestr(info, src.read_bytes())
        else:
            with tmp.open("wb") as raw, gzip.GzipFile(
                filename="", mode="wb", fileobj=raw, mtime=mtime
            ) as gz, tarfile.open(fileobj=gz, mode="w", format=tarfile.PAX_FORMAT) as tf:
                for name, src, executable in members:
                    data = src.read_bytes()
                    info = tarfile.TarInfo(name)
                    info.size = len(data)
                    info.mode = 0o755 if executable else 0o644
                    info.mtime = mtime
                    info.uid = info.gid = 0
                    info.uname = info.gname = ""
                    tf.addfile(info, io.BytesIO(data))
        tmp.replace(archive)
    except BaseException:
        if tmp.exists():
            tmp.unlink()
        raise


def package(args: argparse.Namespace) -> Path:
    root = args.root.resolve()
    version = verify_inputs(root, args.tag)
    files = collect_package_files(root)
    target = args.target or host_target()
    if target not in TARGETS:
        raise PackageError(f"unknown target {target!r}; known: {', '.join(TARGETS)}")
    _, fmt = TARGETS[target]
    binary_name = exe_name(target)

    if args.binary:
        binary = args.binary.resolve()
    else:
        release_dir = root / "target" / (target if args.target else "") / "release"
        binary = release_dir / binary_name
    if not binary.is_file() or binary.stat().st_size == 0:
        raise PackageError(f"binary not found or empty: {binary} (build with cargo build --release --locked)")

    members = [(binary_name, binary, True)]
    members.extend((doc, root / doc, False) for doc in files)

    out = args.out if args.out.is_absolute() else root / args.out
    out.mkdir(parents=True, exist_ok=True)
    archive = out / archive_name(version, target)
    build_archive(archive, members, fmt)

    checksum = out / (archive.name + ".sha256")
    checksum_tmp = checksum.with_name(checksum.name + ".partial")
    try:
        checksum_tmp.write_text(f"{sha256(archive)}  {archive.name}\n", encoding="utf-8", newline="\n")
        checksum_tmp.replace(checksum)
    except BaseException:
        if checksum_tmp.exists():
            checksum_tmp.unlink()
        raise
    return archive


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Package a braindead release archive.")
    parser.add_argument("--target", help="Rust target triple (default: host; reads target/<triple>/release)")
    parser.add_argument("--binary", type=Path, help="explicit path to the built executable")
    parser.add_argument("--out", type=Path, default=Path("dist"), help="output directory (default: dist)")
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root (default: this repo)")
    parser.add_argument("--tag", help="also require this git tag to equal v<version>")
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="check versions, plugin, notices and README-referenced archive files without building",
    )
    args = parser.parse_args(argv)
    try:
        if args.verify_only:
            root = args.root.resolve()
            version = verify_inputs(root, args.tag)
            files = collect_package_files(root)
            print(f"version {version} ok ({len(files)} inputs, {len(files) + 1} archive files including executable)")
            return 0
        archive = package(args)
    except PackageError as err:
        print(f"package.py: error: {err}", file=sys.stderr)
        return 1
    print(archive)
    print(archive.with_name(archive.name + ".sha256"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
