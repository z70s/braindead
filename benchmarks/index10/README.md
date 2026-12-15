# Index, retrieval and cache probes

Run one verified Windows binary and one disposable game per invocation.
Use Python 3.13, tiktoken 0.14.0 with a populated `cl100k_base` cache in
`TIKTOKEN_CACHE_DIR`, and ripgrep with PCRE2 on PATH. The script reads
the vocabulary offline. Keep the executable, report and temporary work
outside the checkout. Supply an independently verified digest.

From this directory, set `$exe` to the canonical absolute path of a
trusted build, `$sha` to its SHA-256 and `$out` to an existing absolute
local directory. Each JSON report requires a new file name.

```powershell
$build = @("--binary", $exe, "--sha256", $sha, "--version", "1.0.0")
python -B benchmark.py @build --report "$out\smoke.json"
python -B benchmark.py @build --size 500 --rounds 2 --report "$out\small.json"
python -B benchmark.py @build --size 5000 --rounds 2 --report "$out\medium.json"
python -B benchmark.py @build --size 10000 --rounds 2 --report "$out\large.json"
```

Check the previous run before increasing size. For an independent 0.9.0
run change the executable, digest, version and report name. Repeat in
reverse order to assess machine load and filesystem warming. No Studio,
network, AI model or game script execution is involved.

## Read the evidence

- The smoke game has 20 modules and four linked rules. Larger games use
  96 rules regardless of scale. Every five-module cluster shares file
  names with its neighbors and has six local dependencies. The families
  have overlapping vocabulary. These are synthetic, sparse memories.
- A separate fixture authors the rules. Check matching `notes_sha256`
  and source sizes across versions. Note IDs and creation times can
  differ. The timed game gets its own project and local home. Cold
  `index`, repeated `index`, warm queries and mutations have separate
  events. Cold means no prior Braindead index. OS caches are unmanaged.
- Each round shuffles twelve positive and four negative tasks with a
  fixed seed. Ripgrep matches all query words in any order in an
  equivalent TSV of paths, titles and rules. The CLI starts with a
  default `brief`. With no notes both try once more without the last
  word. Missing or truncated text can trigger `get` on at most the first
  two notes. Scoring uses exact source path and rule text. The local
  control runs first and has no index setup.
- Summaries separate positive recall and pair precision from negative
  empty results. `first` counts correct first candidates. `paths` and
  `notes` count unique candidates per task. The cost per success charges
  all attempts in that group, including fallbacks and failed tasks.
  Timers cover child process creation through exit. Tokens count
  normalized Windows command lines and output including stderr. A p95
  is reported only for 20 or more observations. Small samples and
  repeated queries are descriptive. No agent reasoning time is measured.
- Checks cover a changed symbol, an equal-length rename with restored
  modification time, deletion, a new module, stale note status and an
  independent game with a conflicting symbol at the same path. Inspect
  `checks`, `events`, `completed` and any `stopped` before comparing arms.
  Retrieval misses remain in the report. An unmet consistency check,
  invalid process result or deadline yields a nonzero exit.

## Resource limits

The default deadlines are 120 seconds for the initial index, 30 per
later call and 300 for each timed arm. A 0.9.0 run at 5,000 or more
modules caps these at 90, 15 and 150 seconds respectively. Rule
preparation has its own 120-second deadline. Use `--work` to select
another existing, absolute local temporary parent. The runner checks
available RAM and disk before creation and indexing and monitors
reserves between commands. These checks cannot bound peak memory inside a child process.

`--size 32769` runs only a source-limit probe, with minimal files and
no retrieval comparison. It checks for 32,768 indexed sources and a
visible scan-limit warning. The separate 50,000-module workload is
optional. An incomplete cold index stops that workload before retrieval.
Use the limit probe when appropriate and skip both large fixtures on a
constrained machine.
