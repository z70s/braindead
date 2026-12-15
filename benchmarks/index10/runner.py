"""Fresh-process timing, offline token counts and bounded local workspaces."""

from __future__ import annotations

import ctypes
from ctypes import wintypes
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import tiktoken
import tiktoken.load


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verified(path, expected):
    require(path.is_absolute() and not str(path).startswith("\\\\"),
            "Supply an absolute local path for the executable")
    require(path.resolve(strict=True) == path and path.is_file()
            and path.suffix.lower() == ".exe", "Use a resolved regular executable")
    require(digest(path) == expected.lower(), "Unexpected executable digest")
    return path


def local_folder(path):
    require(path.is_absolute() and not str(path).startswith("\\\\")
            and path.resolve(strict=True) == path and path.is_dir()
            and not path.is_relative_to(Path(__file__).resolve().parents[2]),
            "Use a resolved, existing local directory outside the repository")
    return path


def isolated(parent):
    return tempfile.TemporaryDirectory(dir=local_folder(parent), prefix="index10-")


def fixture_path(game, relative, existing=False):
    path = game / relative
    require(game.is_absolute() and path.is_relative_to(game)
            and not Path(relative).is_absolute() and ".." not in Path(relative).parts
            and ":" not in relative, "Unexpected fixture path")
    require(path.resolve(strict=existing) == path, "Unexpected filesystem redirection")
    if existing:
        require(path.is_file() and path.stat().st_nlink == 1, "Expected one regular file")
    else:
        require(not path.exists(), "Duplicate fixture")
    return path


def environment(root):
    home = root / "home"
    home.mkdir()
    keep = {"PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "LANG", "LC_ALL"}
    env = {k: v for k, v in os.environ.items() if k.upper() in keep}
    for key in ("BRAINDEAD_HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA",
                "HOME", "TEMP", "TMP"):
        env[key] = str(home)
    return env


def offline_encoding():
    cache = Path(os.environ["TIKTOKEN_CACHE_DIR"]).resolve(strict=True)

    def cached(url, expected_hash=None):
        require(url.endswith("/cl100k_base.tiktoken"), "Unexpected token vocabulary")
        key = hashlib.sha1(url.encode(), usedforsecurity=False).hexdigest()
        data = (cache / key).read_bytes()
        require(hashlib.sha256(data).hexdigest() == expected_hash,
                "Prepopulate the official cl100k_base cache")
        return data

    # Intercept the exact cache reader before asking tiktoken for an encoding.
    original = tiktoken.load.read_file_cached
    try:
        tiktoken.load.read_file_cached = cached
        return tiktoken.get_encoding("cl100k_base")
    finally:
        tiktoken.load.read_file_cached = original


class Memory(ctypes.Structure):
    _fields_ = [("length", wintypes.DWORD), ("load", wintypes.DWORD)] + [
        (n, ctypes.c_ulonglong)
        for n in ("total", "free", "page", "freepage", "va", "freeva", "ext")
    ]


def guard(parent, size):
    memory = Memory()
    memory.length = ctypes.sizeof(memory)
    require(ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory)),
            "No available memory reading")
    free = memory.free // 2**20
    disk = shutil.disk_usage(parent).free // 2**20
    limits = {
        20: (256, 200),
        500: (700, 500),
        5000: (1400, 1100),
        10000: (2000, 1600),
        32769: (3000, 2200),
        50000: (4000, 3000),
    }
    ram_min, disk_min = limits[size]
    require(free >= ram_min and disk >= disk_min,
            f"Local reserve reached at {free} MiB RAM and {disk} MiB disk")
    return free


class Counters(ctypes.Structure):
    _fields_ = [("length", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (n, ctypes.c_size_t)
        for n in ("peak", "current", "pp", "p", "npp", "np", "pf", "pfpeak")
    ]


def call(binary, args, game, env, tok, timeout, local=False):
    """Time creation through exit, then count the returned text and command."""
    start = time.perf_counter_ns()
    proc = subprocess.Popen(
        [binary, *args], cwd=game, env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    timed_out = False
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        proc.kill()
        out, err = proc.communicate()
    elapsed = time.perf_counter_ns() - start
    peak = Counters()
    peak.length = ctypes.sizeof(peak)
    measured = ctypes.windll.psapi.GetProcessMemoryInfo(
        wintypes.HANDLE(int(proc._handle)), ctypes.byref(peak), peak.length
    )
    name = "rg.exe" if local else "braindead.exe"
    text = subprocess.list2cmdline([name, *args])
    meta = dict(
        ns=elapsed, code=proc.returncode, timeout=timed_out,
        peak_bytes=peak.peak if measured else None,
        input=len(tok.encode_ordinary(text)),
        output=len(tok.encode_ordinary((out + err).decode(errors="replace"))),
        stderr_bytes=len(err),
    )
    return meta, out
