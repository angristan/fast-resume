# Synthetic end-to-end CLI benchmark

[measure.py](measure.py) compares `fr-blood` with a previous Blood build,
Rust `fr` 2.17.0 or both. Each uses normal local Codex discovery in its own
temporary home.

## Run in isolation

Build the [Blood release binary](README.md#try-it) with the pinned Tallyho
revision or use `--arg tallyhoSrc` to select the revision under test.
To include Rust, use the
[2.17.0 release](https://github.com/angristan/fast-resume/releases/tag/v2.17.0);
the harness checks `fr --version`. Record the source revisions, release
flags, runtime libraries, CPU and memory limits and filesystem with results.

Use a disposable Linux container with Python 3, private writable `/tmp`,
`/proc` and networking disabled. Provide the scripts and both binaries
with their runtime dependencies. Keep personal homes, credentials and agent
stores outside the container. `measure.py`, `readers.py` and `query_test.py`
check Docker or Podman markers and reject network interfaces other than
loopback. Set `FR_BENCH_SANDBOX=1` only inside another isolated sandbox to
skip the marker check. The scripts cannot verify mount isolation.

From the fast-resume repository root inside the sandbox:

```sh
frb=/path/to/fr-blood
rust=/path/to/fr
python3 -ISB blood/measure.py "$frb" "$rust" --sessions 500 --messages 10 --repeats 7
```

These are the defaults. Use at least two sessions, one message per session
and one repeat. Progress goes to stderr and the JSON report goes to stdout.
Run the [integration tests](README.md#build-and-test) separately.

## Varied 20-result pages

Use `--scale` to model session histories with varying conversation
lengths, eight recurring topics, project directories, issue numbers,
source locations and timeouts. `--messages 10` now sets the **maximum
number of user/assistant pairs**, giving 2–20 messages per transcript.
One session in ten contains `quartztrail`. Matches cycle through the
same range of lengths. Initial timestamps increase by one second per
session. The edited transcript becomes the newest.

```sh
for n in 10000 100000; do
  python3 -ISB blood/measure.py "$frb" "$rust" --scale --sessions "$n" \
    --messages 10 --repeats 3 > "scale-$n.json"
done
```

`--scale` defaults to 10,000 sessions. Below 512, no segment can use
separate tag columns. Add `--previous /path/to/old-fr-blood` to include
a previous Blood build. Each implementation uses a separate synthetic
home, in order: Rust if supplied, previous Blood if supplied, current Blood.
To compare just two Blood builds in the sandbox:

```sh
frb=/path/to/fr-blood
previous=/path/to/old-fr-blood
python3 -ISB blood/measure.py "$frb" --previous "$previous" \
  --scale --sessions 100000 --messages 10 --repeats 3 > blood-100k.json
```

Every timed launch requests `--json --limit 20 -a codex`. The phases
below also include `cached_search` (repeat the same query without
refresh) and `cached_recent` (latest sessions without refresh), both
before the edit. The final `cached_inventory` requests the most recent
page after deletion. The driver checks totals and recency order. Before
mutation and after each change, it runs an untimed `--no-refresh --all`
search, checks **every matching ID** and compares the first 20 in order
with all timed searches of that snapshot. Cross-implementation order is
reported separately. An untimed check can warm the cache for the next
phase. `cached_median_ms` and `cached_p95_ms` cover `cached_search`.

## What each run measures

Without `--scale` the harness generates identical Codex JSONL in
separate HOME and XDG trees.
Messages alternate between user and assistant, starting with the user.
Every launch runs `--json --all -a codex` in a fresh process. Only the
final inventory skips refresh.

| Phase | Operation | Expected rows with defaults |
|---|---|---:|
| `initial` | Build the index and list all sessions | 500 |
| `unchanged` | Search for `quartztrail` in the last message of every tenth session, seven times | 50 each |
| `updated` | Rewrite session 1 to add the word, then search | 51 |
| `deleted` | Remove session 0, then search | 50 |
| `cached_inventory` | List remaining sessions with `--no-refresh` | 499 |

The harness checks schema version, totals, returned IDs, agent and user
message counts. It requires a nonempty cache. The reference for each
phase is the first result from Rust, or from the previous Blood build
when Rust is absent. Order differences are informational; many timestamps tie.

- `ms` covers process spawn through exit, including refresh, search and
  writing JSON. Fixture generation, launcher startup, JSON validation and
  cache measurement fall outside the timer. Filesystem caches stay warm.
  The launcher runs in a private process group with the CLI. A 300-second
  timeout stops both and aborts the comparison.
- `unchanged_median_ms` and `unchanged_p95_ms` summarize repeated searches
  with refresh enabled. Nearest-rank p95 is the maximum of seven samples.
  Other phases have one sample each.
- `peak_rss_kib` is Linux `wait4` peak RSS per process. The small launcher
  can set a lower bound on reported memory.
- `input_bytes` counts initial JSONL bytes. `index_bytes` sums logical file
  sizes after each launch under `fast-resume/tantivy_index` for Rust or
  `fast-resume-blood/tallyho-v2` for Blood, including auxiliary files.

## More workloads

[compare.py](compare.py) times a first launch, unchanged refreshes,
a cached search and a single addition to a synthetic history. It can
compare both executables. [interactive.py](interactive.py) measures
typing in the Blood picker and requires a working pseudo-terminal.
Use the same isolated environment as above.

```sh
python3 -ISB blood/compare.py "$frb" --rust "$rust" --bench 1000
python3 -ISB blood/compare.py "$frb" --rust "$rust" --bench 100 --turns 100
python3 -ISB blood/compare.py "$frb" --rust "$rust" --bench 100 --turns 100 --varied
python3 -ISB blood/interactive.py "$frb" --artwork --bench
```

Cold refresh and adding one file are single launches. Warm refresh is the
median of five launches. Search is the median of nine `--no-refresh`
launches for `authentication` (one hit). All include starting the CLI and
reading its JSON output. A separate query checks that text in the last
reply remains searchable. Index size is measured after adding one session.

The picker test preloads the varied workload in local mode, then alternates
typing `authentication` and clearing the query. It reports the median of
ten input-to-title times after a warm-up, excluding startup and display by
the terminal emulator. The test measures Blood alone.
