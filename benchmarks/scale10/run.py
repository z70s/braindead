"""Timed actions for the 5,000-module participant comparison."""
from contextlib import contextmanager
import json
import os
import sys
import time
from world import ROOT, GAME, SLOTS, TASKS, DEADLINE, SYMMETRIC, target
from setup import cli
from mission import attempt, choices, grep, read_module, relpath

LAUNCH = (
    "Work only in {root}. You are participant {slot}. Use only individual commands of the "
    "form `python -B run.py {slot} ACTION ...` in that directory. Run `python -B run.py "
    "{slot} prompt` first and follow its instructions. Complete both tasks promptly without "
    "commentary. Report only the final two task statuses. Important: a tool may return a "
    "running command or job ID. Use the same tool session's wait or completion mechanism "
    "until it exits and read the complete output. Do not send a waiting message, finish your "
    "turn, repeat start, or issue another shell command while a command is running. Set a "
    "180-second command timeout if supported. After it exits, continue with the active task, "
    + ("using the other commands if a lookup timed out." if SYMMETRIC else
       "using local tools if the automatic brief timed out.")
)

PROMPT = """Solve A then B. Use only python -B run.py {slot} ACTION ... here, one command at a time.
Run start A now. When A ends, run start B. Wait for each command to finish even if the question appears first. Start may take 120 seconds. Resume the same command session if needed. Never repeat start. Each task allows 480 seconds.
Both arms have identical authoritative project notes and source. An automatic Braindead brief is added to start only when enabled. Local tools always work.
Commands during the active task (no task letter):
  notes [TEXT]                  Search notes.txt by literal substring or show all.
  grep TEXT [--offset N]        Search Luau paths and lines. Up to 40 matches per page.
  read PATH [PATH]              Show one or two entire numbered modules and allowed replacement options.
  brief [TEXT]                  Request another brief when enabled.
  patch PATH OPTION PATH OPTION Replace one expression in each module and run Lune. Use the short option names from read. Failed attempts never change the game.
  giveup                        End this task as failed.
Search ignores case. Use relative paths with forward slashes. Fix both connected modules together, following the documented rules. PASS ends the task. After B report only two lines: A STATUS and B STATUS."""

if SYMMETRIC:
    PROMPT = """Solve A then B. Use only python -B run.py {slot} ACTION ... here, one command at a time.
Run start A now. When A ends, run start B. Wait for each command to finish. A lookup can take 120 seconds. Resume the same command session if needed. Never repeat start. Each task allows 480 seconds.
After each start, first run notes TEXT with a search term or phrase of your choice. Search can return literal substring matches or ranked results from the same authoritative project rules. Refine or repeat as needed. Read the source before patching.
Commands during the active task (no task letter):
  notes TEXT                    Search the project rules. Supply at least one word.
  grep TEXT [--offset N]        Search Luau paths and lines. Up to 40 matches per page.
  read PATH [PATH]              Show one or two entire numbered modules and allowed replacement options.
  patch PATH OPTION PATH OPTION Replace one expression in each module and run Lune. Failed attempts never change the game.
  giveup                        End this task as failed.
Use relative paths with forward slashes. Fix both connected modules together, following the documented rules. PASS ends the task. After B report only two lines: A STATUS and B STATUS."""


def assisted(slot, job):
    return (job == "A") == (int(slot[-1]) % 2 == 0)


@contextmanager
def lock(base):
    with (base / "lock").open("a+b") as f:
        f.seek(0)
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(f.fileno(), msvcrt.LK_LOCK, 1)
        else:
            import fcntl
            fcntl.flock(f, fcntl.LOCK_EX)
        yield


def logs(base):
    file = base / "events.jsonl"
    if not file.exists():
        return []
    events = [json.loads(line) for line in file.read_bytes().splitlines()]
    finalized = {e.get("arrival_ns") for e in events if not e.get("pending")}
    return [e for e in events if not e.get("pending") or e["arrival_ns"] not in finalized]


def record(base, event):
    with (base / "events.jsonl").open("a", encoding="utf-8") as file:
        file.write(json.dumps(event, ensure_ascii=True, separators=(",", ":")) + "\n")


def lookup(q, event):
    out, seconds = cli("brief", "--query", q, "--budget", "900")
    event["brief_s"] = seconds
    event["brief_mode"] = out.get("mode", "indexed")
    event["estimated_tokens"] = out.get("estimated_tokens")
    event["code_paths"] = [r["path"] for r in out.get("memories", []) if r.get("path")]
    event["partial"] = out.get("partial", False)
    event["note_count"] = len(out.get("memories", []))
    event["file_count"] = len(out.get("files", []))
    return json.dumps(out, ensure_ascii=True, separators=(",", ":"))


def step(base, job, enabled, cmd, args, event):
    if cmd == "notes":
        text = " ".join(args)
        if SYMMETRIC and enabled:
            return lookup(text, event)
        q = text.casefold()
        rows = [row for row in (GAME / "notes.txt").read_text("utf8").splitlines() if q in row.casefold()]
        event["note_count"] = len(rows)
        return "\n".join(rows) or "No matches"
    if cmd == "grep" and args:
        offset = 0
        if len(args) >= 3 and args[-2] == "--offset":
            offset = int(args[-1])
            args = args[:-2]
        if offset < 0: raise ValueError("Invalid offset")
        return grep(" ".join(args), offset)
    if cmd == "read" and 1 <= len(args) <= 2:
        out = []
        for arg in args:
            path = relpath(arg)
            out.append(path)
            out.extend(f"{i}: {s}" for i, s in enumerate(read_module(path).splitlines(), 1))
            options = choices(path)
            if options:
                out.append("Options: " + " | ".join(f"{key} = {value}" for key, value in options))
        return "\n".join(out)
    if cmd == "brief" and not SYMMETRIC:
        if not enabled: raise ValueError("Use notes, grep and read in the local arm.")
        return lookup(" ".join(args) or TASKS[job]["question"], event)
    if cmd == "patch":
        if attempt(base, job, args, event):
            event["status"] = "PASS"
            return job + " PASS"
        return "The pair failed Lune. Original modules remain unchanged."
    if cmd == "giveup" and not args:
        event["status"] = "FAIL"
        return job + " FAIL"
    commands = "notes, grep, read, patch or giveup" if SYMMETRIC else "notes, grep, read, brief, patch or giveup"
    raise ValueError(f"Use {commands}. Do not include a task letter.")


def explicit_step(base, job, enabled, cmd, args, event, prev):
    if cmd == "notes":
        if not any(c.isalnum() for c in " ".join(args)):
            raise ValueError("Supply notes TEXT with a search term or phrase.")
        event["notes_requested"] = True
        # Preserve the input even if a process is interrupted during retrieval.
        record(base, dict(event, pending=True, output="", end_ns=time.perf_counter_ns()))
        before = time.perf_counter_ns()
        try:
            return step(base, job, enabled, cmd, args, event)
        finally:
            event["lookup_s"] = round((time.perf_counter_ns() - before) / 1e9, 6)
            event.setdefault("note_count", 0)
    if cmd != "giveup" and not any(e.get("notes_requested") for e in prev):
        raise ValueError("First run notes TEXT with a search term or phrase.")
    if cmd == "patch" and not any(e["cmd"] == "read" and "error" not in e for e in prev):
        raise ValueError("Read source with read PATH [PATH] before patching.")
    return step(base, job, enabled, cmd, args, event)


def execute(base, slot, cmd, args, arrival):
    event = dict(cmd=cmd, args=args, arrival_ns=arrival)
    history = logs(base)
    if cmd == "prompt" and not any(e.get("job") for e in history):
        event["output"] = PROMPT.format(slot=slot) + "\n"
        print(event["output"], end="", flush=True)
        record(base, event)
        return
    if not history:
        raise SystemExit("Run prompt first.")
    for job in TASKS:
        prev = [e for e in history if e.get("job") == job]
        if prev and prev[-1].get("status"): continue
        if prev and arrival - prev[0]["start_ns"] > DEADLINE * 10 ** 9:
            record(base, dict(job=job, cmd="timeout", args=[cmd, *args], start_ns=prev[0]["start_ns"],
                             end_ns=arrival, status="TIMEOUT", output=job + " TIMEOUT\n"))
            print(job + " TIMEOUT", flush=True)
            if cmd == "start" and args != [job]: continue
            return
        break
    else:
        print("Both tasks ended.")
        return
    start = not prev
    if start and (cmd != "start" or args != [job]):
        event["output"] = f"Run start {job} first.\n"
        event["before_job"] = job
        print(event["output"], end="", flush=True)
        record(base, event)
        return
    enabled = assisted(slot, job)
    automatic = enabled and not SYMMETRIC
    event.update(job=job, assisted=enabled)
    question = ""
    if start:
        label = job if SYMMETRIC else job + " | " + ("automatic brief" if enabled else "local lookup")
        question = label + "\n" + TASKS[job]["question"] + "\n"
        event["start_ns"] = time.perf_counter_ns()
        print(question, end="", flush=True)
        if automatic:
            # If a participant stops while waiting, charge the question
            # that was already flushed without claiming the CLI returned.
            record(base, dict(event, pending=True, output=question, end_ns=time.perf_counter_ns()))
    else:
        event["start_ns"] = prev[0]["start_ns"]
    try:
        if start:
            answer = lookup(TASKS[job]["question"], event) if automatic else ""
        elif SYMMETRIC:
            answer = explicit_step(base, job, enabled, cmd, args, event, prev)
        else:
            answer = step(base, job, enabled, cmd, args, event)
    except ValueError as exc:
        event["error"] = "arguments"
        answer = "ERROR: " + str(exc)
    except Exception as exc:
        event["error"] = type(exc).__name__
        answer = "ERROR: " + type(exc).__name__ + ". Continue with local tools or report the runner failure."
    if time.perf_counter_ns() - event["start_ns"] > DEADLINE * 10 ** 9:
        event["status"] = "TIMEOUT"
        answer = job + " TIMEOUT"
    if answer: print(answer, flush=True)
    event["end_ns"] = time.perf_counter_ns()
    event["output"] = question + (answer + "\n" if answer else "")
    event["pairs"] = [i for i in range(2) if target(job, i) in answer and TASKS[job]["rules"][i] in answer]
    record(base, event)


if __name__ == "__main__":
    arrival = time.perf_counter_ns()
    if len(sys.argv) < 3 or sys.argv[1] not in SLOTS:
        raise SystemExit("Use your assigned ID and action.")
    slot, cmd, *args = sys.argv[1:]
    if not (ROOT / "preflight.json").is_file():
        raise SystemExit("Waiting for preflight.")
    base = ROOT / "runs" / slot
    with lock(base):
        execute(base, slot, cmd, args, arrival)
