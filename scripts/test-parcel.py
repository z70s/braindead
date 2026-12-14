"""Exercise the real Parcel Shop spec and Braindead CLI without Studio.

Lune runs the actual Luau assertions with the example's simulated module tree.
The rbx test double separately simulates Renium's protocol, including timeout.
No live playtest or Studio source-revision check is implied by these results.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
SAMPLE = ROOT / "examples/parcel-shop"
DEFAULT_EXE = ROOT / "target/debug" / ("braindead.exe" if os.name == "nt" else "braindead")
CATALOG = "src/shared/ItemCatalog.luau"
PRICING = "src/server/Pricing.luau"
SHOP = "src/server/ShopService.luau"
SPEC = "tests/ShopService.spec.luau"
ID = "p-0000000000000f1c"
TEST = "parcel_shop"
CHECK = "ParcelShopTestsPassed"
EXPECTED = ["--output-mode", "json", "test", "--until", f"shared.{CHECK} == true", "--timeout", "120"]
RAW = b"STUB_RAW_SENTINEL_d41c"


def command(args, *, cwd, env, timeout=30):
    return subprocess.run(args, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=timeout)


def lune_assertions(lune, game, env, price):
    """Only real Lune output can satisfy the pass/fail expectations."""
    run = command([lune, "run", ROOT / "scripts/parcel-spec.luau", game], cwd=game, env=env)
    output = (run.stdout + run.stderr).decode("utf-8", errors="replace")
    passed = run.returncode == 0
    assert passed == (price == 15), output
    assert "PASS insufficient funds leave the wallet untouched" in output, output
    assert "PASS malformed client input is rejected" in output, output
    if passed:
        assert "PASS bulk purchase gets ten percent off and a receipt" in output, output
        assert "All 3 shop tests passed" in output and "FAIL " not in output, output
        detail = "3/3 test cases passed"
    else:
        assert run.returncode == 1 and "1 of 3 shop tests failed" in output, output
        assert "ShopService.spec.luau" in output and "total: expected 68, got 72" in output, output
        detail = "2/3 test cases passed, spec detected total: expected 68, got 72"
    print(f"  REAL Lune assertions: price {price}, exit {run.returncode}, {detail}", flush=True)
    return passed


def experiment(work, binary, only_luau):
    game, home, tools = work / "Parcel Shop", work / "local", work / "bin"
    shutil.copytree(SAMPLE, game, ignore=shutil.ignore_patterns(".git", ".lock", "*.lock"))
    # Model an isolated checkout. The trusted test double lives outside this boundary.
    (game / ".git").mkdir()
    tools.mkdir()
    catalog = game / CATALOG
    original = catalog.read_bytes()
    assert original.count(b'price = 15,') == 1
    altered = original.replace(b'price = 15,', b'price = 16,')
    assert len(altered) == len(original)
    source_memory = game / ".braindead" / "entries" / f"{ID}.json"
    memory_bytes = source_memory.read_bytes()
    log = work / "simulated-renium.log"
    stub = tools / ("rbx.exe" if os.name == "nt" else "rbx")
    lune = shutil.which("lune")
    if not lune:
        raise SystemExit("Install Lune before running the Parcel Shop experiment")
    lune = Path(lune).resolve(strict=True)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("BRAINDEAD_", "RENIUM_"))}
    env.update(BRAINDEAD_HOME=str(home), RENIUM_PLUGIN_HOME=str(work / "plugin"),
               TEMP=str(work), TMP=str(work), TMPDIR=str(work))
    if not only_luau:
        binary = binary.resolve(strict=True)
        # Only the compiler and linker need the normal toolchain PATH.
        source = ROOT / "tests/fixtures/rbx_stub.rs"
        rustc = shutil.which("rustc")
        if not rustc:
            raise SystemExit("rustc is needed for the isolated rbx test double")
        build = command([rustc, "--edition", "2021", "-o", stub, source], cwd=work, env=env, timeout=90)
        assert build.returncode == 0 and stub.is_file(), build.stderr.decode(errors="replace")
    env.update(PATH=str(tools), BRAINDEAD_RBX_TEST_DOUBLE="1", BRAINDEAD_STUB_LOG=str(log))
    env[f"BRAINDEAD_STUB_{CHECK}"] = "abort"
    print("Studio is never started. " + ("PATH has no rbx." if only_luau else
          "Only the isolated rbx test double is on PATH."), flush=True)

    def cli(*args, expected=0, simulation="abort"):
        child_env = dict(env)
        child_env[f"BRAINDEAD_STUB_{CHECK}"] = simulation
        out = command([binary, "--root", game, "--json", *args], env=child_env, cwd=game)
        assert out.returncode == expected, (args, out.returncode, out.stdout, out.stderr)
        assert RAW not in out.stdout + out.stderr
        return json.loads(out.stdout)

    def calls():
        if not log.exists():
            return 0
        lines = log.read_text(encoding="utf-8").rstrip("\r\n").split("\n")
        for line in lines:
            cwd, argv = line.split("\x1e", 1)
            assert Path(cwd).samefile(game) and argv.split("\x1f") == EXPECTED, line
        return len(lines)

    if not only_luau:
        package = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
        expected = f"{package['name']} {package['version']}"
        name = command([binary, "--version"], env=env, cwd=game)
        assert name.returncode == 0 and name.stdout.decode().strip() == expected, name.stdout
        print(f"Testing {expected}", flush=True)
        cli("init")
        memory = cli("get", "--id", ID)
        assert memory["scope"] == "project" and memory["source_status"] == "unchanged", memory
        assert memory["helpful"] == memory["unhelpful"] == 0
        assert cli("results")["total"] == 0
    accepted_backup = None
    records = []
    for step, price in enumerate((15, 16, 15)):
        stage = ("baseline", "price change", "restoration")[step]
        print(stage.upper(), flush=True)
        if step:
            catalog.write_bytes(altered if step == 1 else original)
        if not only_luau:
            automatic = cli("plan")
            assert automatic["baseline"] == ("none" if step == 0 else "accepted"), automatic
            force = ["--changed", CATALOG] if step == 2 else []
            if force:
                # Back to the accepted digest. A retest now requires explicit selection.
                assert automatic["selected"] == [] and automatic["digest"] == initial_digest, automatic
            # The impact preview shares its limit with the test selection.
            plan = cli("plan", *force, "--limit", "50", "--offset", "0")
            assert plan["next_offset"] is None and calls() == step, plan
            preview = cli("regress", *force)
            assert preview["selected"] == plan["selected"] and calls() == step
            assert [r["id"] for r in plan["selected"]] == [TEST], plan
            check = plan["selected"][0]
            assert check["memories"] == [ID] and check["expression"] == EXPECTED[4], check
            if step == 0:
                initial_digest = plan["digest"]
            if step == 1:
                assert plan["digest"] != initial_digest
                assert any(row["path"] == CATALOG for row in plan["changed"]), plan
                impact = {item["path"]: item for item in plan["impacted"]}
                for depth, path in enumerate([PRICING, SHOP, SPEC], 1):
                    assert impact[path]["depth"] == depth and impact[path]["from"] == CATALOG, impact
                assert any(reason.startswith(f"impacted:{SPEC} by {CATALOG} depth 3")
                           for reason in check["reasons"]), check
                print("  REAL CLI impact: ItemCatalog -> Pricing -> ShopService -> ShopService.spec", flush=True)
            print(f"  REAL CLI selected {TEST} with project memory {ID}", flush=True)

        passed = lune_assertions(lune, game, env, price)
        if only_luau:
            continue
        # The Lune test cannot create CLI results or promote a baseline on its own.
        assert calls() == step and cli("results")["total"] == step * 2
        run = cli("regress", "--run", *force, expected=0 if passed else 1,
                  simulation="pass" if passed else "fail")
        assert calls() == step + 1 and run["selected"] == 1, run
        assert run["passed"] is passed and run["accepted"] is passed and run["digest"] == plan["digest"], run
        outcome = "passed" if passed else "failed"
        result = run["results"][0]
        assert result["id"] == TEST and result["outcome"] == outcome, result
        assert result["memories"] == [ID] and result["expression"] == EXPECTED[4]
        record = cli("get", "--id", result["record"])
        assert record["scope"] == "private" and record["kind"] == "playtest", record
        assert f"memory={ID}" in record["text"] and f"outcome={outcome}" in record["text"]
        records.append(record["id"])
        baselines = list(home.rglob("baseline-v1.json"))
        assert len(baselines) == 1 and not list(game.rglob("baseline-v1.json"))
        if not step:
            accepted_backup = baselines[0].read_bytes()
        if not passed:
            assert baselines[0].read_bytes() == accepted_backup
        after = cli("plan")
        assert after["baseline"] == "accepted" and bool(after["selected"]) is not passed, after
        print(f"  SIMULATED Renium {'wait success' if passed else 'timeout'}: "
              f"real CLI result {outcome}, accepted={run['accepted']}, private evidence stored", flush=True)

    assert catalog.read_bytes() == original and source_memory.read_bytes() == memory_bytes
    if only_luau:
        print("PASS Lune only. Braindead CLI and simulated Renium were not exercised.")
        return
    tests = cli("results", "--query", TEST, "--limit", "100")["results"]
    matching = [r for r in tests if r["fields"].get("test") == TEST]
    assert len(matching) == len(set(records)) == 3 and {r["id"] for r in matching} == set(records), matching
    assert cli("results")["total"] == 6 and cli("get", "--id", ID) == memory
    assert calls() == 3
    before = cli("results", "--limit", "100")
    restored_baseline = baselines[0].read_bytes()
    empty = cli("regress", "--run")
    assert empty["selected"] == 0 and empty["accept"] == "no_tests", empty
    assert empty["passed"] is None and empty["accepted"] is False, empty
    assert empty["run"] is None and empty["summary"] is None and empty["results"] == [], empty
    assert calls() == 3 and cli("results", "--limit", "100") == before
    assert baselines[0].read_bytes() == restored_baseline
    print("  REAL CLI no-op: no selected tests, no stub call, no new evidence or baseline change.")
    for d in (game / ".braindead", home):
        assert all(RAW not in f.read_bytes() for f in d.rglob("*") if f.is_file())
    assert {f.stem for f in (game / ".braindead/entries").glob("*.json")} == {ID}
    print("PASS 3 Lune runs, 3 simulated Renium responses, 6 private records. "
          "Failure preserved the accepted baseline. Project fix and votes unchanged.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so validation is enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, default=DEFAULT_EXE,
                        help="Braindead binary (defaults to the local debug build)")
    parser.add_argument("--luau-only", action="store_true", help="run just the example assertions")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="parcel-e2e-") as tmp:
        experiment(Path(tmp).resolve(), args.binary, args.luau_only)
