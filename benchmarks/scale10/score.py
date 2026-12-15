"""Aggregate completed attempts. Raw launches, prompts and machine paths stay private."""
from __future__ import annotations
import argparse
import json
import subprocess
from statistics import median, mean
from world import ROOT, TASKS, DEADLINE, ROLES, SLOTS, SYMMETRIC, target
from run import logs, assisted, LAUNCH
from mission import verify, test_source, read_module
import tiktoken
from tiktoken import load as tikload
# Never fetch an encoding during scoring.


def offline_only(*a, **kw):
    raise RuntimeError("The offline encoding cache is missing.")
tikload.read_file = offline_only
enc = tiktoken.get_encoding("cl100k_base")


def tokens(s):
    return len(enc.encode_ordinary(s))


def command(slot, row):
    if row["cmd"] == "timeout":
        return subprocess.list2cmdline(["python", "-B", "run.py", slot, *row["args"]])
    return subprocess.list2cmdline(["python", "-B", "run.py", slot, row["cmd"], *row["args"]])


def count_event(slot, row):
    return dict(action=row["cmd"], input=tokens(command(slot, row)), output=tokens(row["output"]))


def inspect(slot, info, recheck):
    rows = logs(ROOT / "runs" / slot)
    assert rows and rows[0]["cmd"] == "prompt"
    startup = [count_event(slot, row) for row in rows if not row.get("job") and not row.get("before_job")]
    shared = dict(launch=tokens(info.get("launch", LAUNCH.format(root=ROOT, slot=slot))),
                final=tokens(info["final"]), other_input=sum(tokens(x) for x in info.get("other_input", [])),
                other_output=sum(tokens(x) for x in info.get("other_output", [])),
                startup_input=sum(e["input"] for e in startup), startup_output=sum(e["output"] for e in startup))
    result = []
    for job in TASKS:
        group = [r for r in rows if r.get("job") == job]
        before = [count_event(slot, r) for r in rows if r.get("before_job") == job]
        enabled = assisted(slot, job)
        entry = dict(slot=slot, job=job, arm="brief" if enabled else "local", actions=before, shared_half=sum(shared.values()) / 2)
        if not group:
            if not info.get("ended"): raise ValueError("Participant has not ended")
            entry.update(status="NO_RECORDED_START", calls=len(before), time_lower_bound=True, patches=0, first_pass=False, failed_patches=0)
        else:
            start = group[0]["start_ns"]
            elapsed = lambda ns: round((ns - start) / 1e9, 6)
            last = group[-1]
            status = last.get("status")
            if status is None:
                if not info.get("ended"): raise ValueError(f"{slot} {job} incomplete")
                status = "INTERRUPTED"
            entry.update(status=status, errors=[], first_evidence_s=None, full_evidence_s=None, first_write_s=None, verified_s=None)
            evidence = set()
            for row in group:
                act = count_event(slot, row)
                act["at_s"] = elapsed(row["end_ns"])
                for key in ["pairs", "note_count", "file_count", "brief_s", "lookup_s", "brief_mode",
                            "pending", "partial", "error", "correct_target_count", "lune_pass"]:
                    if key in row: act[key] = row[key]
                if row.get("notes_requested"):
                    act["query_tokens"] = tokens(" ".join(row["args"]))
                    act["query_words"] = len(" ".join(row["args"]).split())
                    act["requested_at_s"] = elapsed(row["arrival_ns"])
                if row.get("error"): entry["errors"].append(row["error"])
                evidence.update(row.get("pairs", []))
                if evidence and entry["first_evidence_s"] is None: entry["first_evidence_s"] = act["at_s"]
                if len(evidence) == 2 and entry["full_evidence_s"] is None: entry["full_evidence_s"] = act["at_s"]
                entry["actions"].append(act)
            look = next((x for x in entry["actions"] if "note_count" in x), None)
            if look:
                entry["first_lookup_pairs"] = len(look.get("pairs", []))
                entry["first_lookup_notes"] = look["note_count"]
            if SYMMETRIC:
                requests = [a for a in entry["actions"] if "query_tokens" in a]
                entry["lookups"] = len(requests)
                entry["lookup_s"] = round(sum(a.get("lookup_s", 0) for a in requests), 6)
                if requests:
                    entry["first_request_s"] = requests[0]["requested_at_s"]
                    entry["first_lookup_s"] = requests[0].get("lookup_s")
            patches = [r for r in group if r["cmd"] == "patch"]
            entry.update(calls=len(entry["actions"]), patches=len(patches), first_pass=bool(patches and patches[0].get("lune_pass")),
                failed_patches=sum(not r.get("lune_pass") for r in patches), evidence_pairs=len(evidence),
                charged_s=DEADLINE if status == "TIMEOUT" else elapsed(last["end_ns"]),
                time_lower_bound=status == "INTERRUPTED")
            if status == "PASS":
                assert last.get("lune_pass")
                if SYMMETRIC:
                    assert group[0]["output"] == job + "\n" + TASKS[job]["question"] + "\n"
                    assert requests and any(r["cmd"] == "read" and "error" not in r for r in group)
                entry["first_write_s"] = elapsed(last["write_ns"])
                entry["verified_s"] = elapsed(last["test_ns"])
                if recheck:
                    path = ROOT / "runs" / slot / last["work"]
                    safe = (path / "check.luau").read_bytes() == test_source(job).encode()
                    for i, (old, new) in enumerate(TASKS[job]["changes"]):
                        expected = read_module(target(job, i)).replace(old, new)
                        safe = safe and (path / (ROLES[i] + ".luau")).read_bytes() == expected.encode()
                    entry["verified_sources"] = safe
                    entry["lune_rechecked"] = safe and verify(path)
        entry["tool_input"] = sum(a["input"] for a in entry["actions"])
        entry["tool_output"] = sum(a["output"] for a in entry["actions"])
        entry["normalized_tokens"] = entry["tool_input"] + entry["tool_output"] + entry["shared_half"]
        result.append(entry)
    return shared, result


def summarize(rows):
    n = len(rows)
    passing = [r for r in rows if r["status"] == "PASS"]
    out = dict(tasks=n, passed=len(passing), first_pass=sum(r["first_pass"] for r in rows),
             timeouts=sum(r["status"] == "TIMEOUT" for r in rows), failed_patches=sum(r["failed_patches"] for r in rows))
    for k in ("calls", "tool_input", "tool_output", "shared_half", "normalized_tokens", "charged_s"):
        out[k] = round(sum(r.get(k, 0) for r in rows), 6)
    for k in ("normalized_tokens", "charged_s"):
        out[k + "_per_success"] = round(out[k] / len(passing), 6) if passing else None
    metrics = ["first_evidence_s", "full_evidence_s", "first_write_s", "verified_s", "normalized_tokens"]
    if SYMMETRIC:
        metrics.extend(["first_request_s", "first_lookup_s", "lookup_s"])
        out["lookups"] = sum(r.get("lookups", 0) for r in rows)
    for k in metrics:
        values = [r[k] for r in rows if r.get(k) is not None]
        out[k + "_stats"] = dict(n=len(values), median=round(median(values), 6) if values else None,
                            mean=round(mean(values), 6) if values else None)
    pairs = sum(r.get("first_lookup_pairs", 0) for r in rows)
    notes = sum(r.get("first_lookup_notes", 0) for r in rows)
    out.update(first_lookup_pairs=pairs, first_lookup_notes=notes, first_lookup_recall=pairs / (2 * n),
               first_lookup_precision=pairs / notes if notes else None,
               full_evidence=sum(r.get("evidence_pairs") == 2 for r in rows),
               rechecked=sum(bool(r.get("lune_rechecked")) for r in rows))
    return out


def report(info, recheck):
    assert info and all(k in SLOTS for k in info)
    data = dict(setup=json.loads((ROOT / "setup.json").read_bytes()), preflight=json.loads((ROOT / "preflight.json").read_bytes()), encoding="cl100k_base", tiktoken=tiktoken.__version__, fixture=json.loads((ROOT / "world.json").read_bytes()),
              shared={}, tasks=[], summary={}, pairs=[])
    for slot, record in info.items():
        data["shared"][slot], rows = inspect(slot, record, recheck)
        data["tasks"].extend(rows)
    for arm in ("local", "brief"):
        data["summary"][arm] = summarize([r for r in data["tasks"] if r["arm"] == arm])
    for slot in info:
        if int(slot[-1]) % 2 == 0: continue
        counterpart = slot[0] + str(int(slot[-1]) + 1)
        if counterpart not in info: continue
        for job in TASKS:
            pair = {r["arm"]: r for r in data["tasks"] if r["job"] == job and r["slot"] in (slot, counterpart)}
            a, b = pair["local"], pair["brief"]
            if a["status"] != "PASS" or b["status"] != "PASS": continue
            metrics = ["first_evidence_s", "full_evidence_s", "first_write_s", "verified_s", "normalized_tokens", "calls"]
            data["pairs"].append(dict(job=job, local=a["slot"], brief=b["slot"], brief_minus_local={
                key: round(b[key] - a[key], 6) if a.get(key) is not None and b.get(key) is not None else None for key in metrics}))
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--recheck", action="store_true")
    parser.add_argument("--save", action="store_true")
    args = parser.parse_args()
    info = json.loads((ROOT / "participants.json").read_bytes())
    data = report(info, args.recheck)
    print(json.dumps(data["summary"], indent=2))
    if args.save:
        with (ROOT / "results.json").open("xb") as file:
            file.write((json.dumps(data, indent=2) + "\n").encode())
