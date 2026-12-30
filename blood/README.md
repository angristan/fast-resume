# fast-resume in Blood

`fr-blood` is an experimental, standalone build of fast-resume. It reads
local agent sessions, indexes them with [Tallyho](https://github.com/angristan/tallyho)
and lets you search, preview and resume them from the terminal. The
readers, CLI and picker run in [Blood](https://github.com/anomalyco/blood).
Search runs locally without a model download or a background service.

The default `fr` command still uses Rust and Tantivy. You can try
`fr-blood` alongside it. Each executable maintains its own index.

[Try it](#try-it) · [Local sessions](#local-sessions) · [Picker](#picker) · [Stores and refresh](#stores-and-refresh) · [Build and test](#build-and-test)

## Try it

From the repository root, build the executable with Nix and open the
demo. The first build fetches the pinned dependencies. See
[build and test](#build-and-test) for supported hosts and targets.

```sh
out=$(nix-build --no-out-link blood/default.nix)
frb="$out/bin/fr-blood"
"$frb" --demo
"$frb" --demo --json tokem
"$frb" --demo --json --limit 2 'agent:codex date:<2d'
```

The demo builds an in-memory Tallyho index over six sessions. Try `tokem`
to find `token` in the Codex conversation. Press Enter to print the selected
command as a JSON argument array. The demo reads no session stores and
writes no cache.

## Local sessions

Without `--demo`, the app reads your session stores and writes an index
to `fast-resume-blood/tallyho-v2/` under `$XDG_CACHE_HOME` (default
`~/.cache`). **The index contains unencrypted conversation text.**
Keep it and any backups private. JSON listings omit message bodies but
include titles, directories, session IDs and resume arguments.

**Enter launches the selected agent.** Start with `--print-command` to
inspect the argument array instead. Check for automatic approval flags:
Cursor and Vibe can inherit an older permission setting from the cache,
including while a refresh is running. See [resume permissions](#resume-permissions).

```sh
"$frb" --print-command
"$frb" --list 'dir:api,!test date:week'
"$frb" --json --limit 10 'agent:claude,codex refresh token'
"$frb" --json --no-refresh --offset 10 --limit 10 'agent:claude,codex refresh token'
"$frb" --stats
"$frb" --agent-context
```

`--json` and `--list` return results without launching an agent.
`--no-tui` aliases `--list`. The default page holds 50 results. Read
`meta.next_offset` while `meta.state` is `more`, or use `--all` without
`--limit`. The [version 1 JSON envelope](../docs/usage.md#json-output)
contains summaries and argument arrays. Timestamps use UTC (`Z`) and whole
seconds. Sorting and date filters retain the original precision.
A refresh or segment merge can reorder matches between pages. For a
consistent inventory, request `--json --all` in a single call.

Diagnostics go to stderr. `--stats` reports counts, content and index sizes,
local weekday and hour activity, and sessions and messages per directory.
It uses `-a` and `-d`, ignores search text and takes precedence over `--list`
and `--no-tui`. Combining it with `--json` is an error. File sizes count the
primary sources of matching sessions and omit sidecars. `--no-refresh`
statistics show `n/a` for source sizes.

## Tallyho search

The CLI and picker run the same query. In listings and statistics, `-a`
limits discovery and refresh to one agent. An inline `agent:` filter only
narrows results. The picker refreshes all available stores even with `-a`.
For example, refresh only Codex, then browse the cached results:

```sh
"$frb" -a codex --json 'title:refresh AND token'
"$frb" -a codex --no-refresh --list 'refresh NOT expired'
"$frb" -a codex --no-refresh --print-command
```

Tallyho combines a 5× boosted BM25 expression over titles and conversation
text with one-edit fuzzy prefixes and single-token directory substrings.
Any branch can admit a result. For example, `amber -plume` can still find
“Amber plume” because the fuzzy branch can delete the minus. Recency
affects ranking before pagination. For plain queries with identifiers like
`OPS-7124`, exact spellings get priority among matching sessions.
See [query compatibility](docs/query-compatibility.md) for operators,
filters and differences from Rust.

## Picker

In the picker, `-a` sets the initial agent. Choose a tab (including **All**)
or type an agent filter to replace it. An inline `dir:` overrides `-d` until
you remove it. In listings, the flags take precedence.

Type to search. In the same box, use `agent:` and `dir:` for one or more
comma-separated agents or directory substrings. `date:` takes one value.
Prefix a value with `!` to exclude it. Examples:

```text
agent:claude,codex dir:backend,!test auth
-agent:vibe date:yesterday
dir:"project with spaces" date:<2d
date:>1mo
```

`today` and `yesterday` follow the local calendar. `week` and `month` cover
the last 7 and 30 days. Relative units are `m`, `h`, `d`, `w`, `mo` and `y`.

| Action | Keys or mouse |
|---|---|
| Move between results | ↑ / ↓, Ctrl-K / Ctrl-J, Page Up / Page Down (10 rows), wheel |
| Edit the query | ← / →, Home / End, Ctrl-A / E / B / F, Backspace, Delete, Ctrl-D / W / U |
| Complete an agent or date, or cycle available agents | Tab / Shift-Tab, click an agent tab |
| Toggle or scroll the preview | Ctrl-P, `Alt` + `+` (up), `Alt` + `-` (down), wheel over preview |
| Request a clipboard copy of the shell-quoted resume command | Ctrl-Y |
| Select | Enter or double-click |
| Help / quit | F1 / Esc or Ctrl-C |

With multiple workers, the editor accepts typing and pastes while a search
runs. New edits cancel obsolete searches. A single worker searches
synchronously. Wait for the results to appear before pressing Enter or
Ctrl-Y. If you send either key during the first paint or with a query
edit, the picker asks you to press it again.

The minimum window is 24 columns by 10 rows. At 116 columns the preview
opens beside the results. In narrower windows it appears below them if
there are at least 17 rows. It opens near a match in the best passage.
For bodies over 512 KiB or when no passage matches, it tries a first-match
snippet, then starts at the top. Manual scrolling survives resizing until
you change the query or session.

`--theme light` or `--theme dark` overrides `FAST_RESUME_THEME` and
automatic background detection. Agent tabs show counts when space allows.

The executable includes all 14 agent logos. The picker uses terminal
hints for the first frame and accepts graphics replies while you type.
If SSH drops the hints, the picker can still recognize Kitty graphics,
iTerm2, WezTerm or sixel. Without a hint or a positive reply it shows
text labels. Automatic detection skips graphics in multiplexers.
Use `--image-protocol kitty`, `iterm2` or `sixel` to force a protocol,
or `--no-images` to keep text labels. These choices skip the graphics probe.

Rex (`TERM_PROGRAM=rex` or `TERM=xterm-rex`), Ghostty and Kitty use the
Kitty graphics protocol. Tabs, results and the preview share each
agent's 64×64 PNG. Moving the selection leaves unchanged logos in place.
On terminals that report synchronized output support, the picker sends
text and logo changes in the same update.

### Resume permissions

For agents that offer a permission choice, the prompt shows the command
for resume or copy. **No** (default) keeps permission checks; **Yolo**
requests bypass. Use the arrows or Tab and Enter, click an answer, or press
`n` or `y`. Esc cancels. The picker discards answers queued before the
prompt finishes drawing. A recorded bypass or `--yolo` skips the prompt,
as do Pi, OpenCode, fx, VS Code and Vibe. Check `resume_command` in
`--json` before proceeding.

Codex inherits a bypass only from an unambiguous latest turn context
with `approval_policy: never` and full sandbox access. A later restrictive
or ambiguous context cancels it. When preparing a command, even with
`--no-refresh`, the app checks that the rollout's size, modification time
and change time still match the current reader's record. An old cache,
a changed file or a failed check leaves permissions enabled. Explicit
`--yolo` still takes precedence.

For Cursor and Vibe, a cached permission setting can still enable
`--yolo` or `--agent auto-approve` after the source has changed.
This can happen during a background refresh, after an incomplete scan
or with `--no-refresh`. Inspect the command with `--print-command`
before resuming if the recorded setting may be out of date.

### Copy and launch

Ctrl-Y copies a shell-quoted command prefixed with `cd -- … &&` when
there is a working directory. Locally it tries `pbcopy` on macOS, `wl-copy`
on Wayland or `xclip` on X11. The Linux helper serves paste requests until
another selection replaces it or the picker closes. Without a clipboard
manager, paste before closing the picker. Over SSH, or if the helper is
unavailable at startup, the picker asks the terminal to copy via OSC 52.
“Copy requested” means the picker cannot verify the clipboard contents.

Copy and launch reject relative directories, empty IDs, embedded NULs
and leading-dash IDs (except for fx). On launch, the picker stops its
refresh child, restores the terminal, resolves the executable on `PATH`,
changes to the recorded directory if present and replaces itself with
the agent, preserving the PID. VS Code opens the workspace.

## Stores and refresh

See the [Rust adapter guide](../docs/how-it-works.md#session-adapters)
for common paths. Agent data overrides accept absolute paths, `~` and
`~/…`. Blank environment overrides are ignored. VS Code uses
`~/.config/Code/User` on Linux and `~/Library/Application Support/Code/User`
on macOS. A JSONL log takes precedence over its JSON counterpart.

| Agent | Sources |
|---|---|
| Antigravity | SQLite conversation steps with protobuf payloads, generated transcripts and workspace history |
| Claude Code | Project JSONL, title sidecars and project indexes |
| Codex | Rollouts, thread names and turn permissions |
| Copilot CLI | Session events and `workspace.yaml` |
| Copilot in VS Code | Workspace and empty-window JSON or JSONL logs |
| Crush | Project registry and project SQLite databases |
| Cursor CLI | Chat databases, metadata and workspace hints from project logs |
| fx | Session metadata, display names and events |
| Grok | Summaries, streamed updates and rewind markers |
| Hermes | SQLite sessions and messages, including compression chains |
| Kimi Code | Session index, current or legacy state, main-agent wire events and undo |
| OpenCode | v2 inline and split replies, v1 SQLite tables, migration state, or legacy split JSON when the database is absent |
| Pi | Session headers, messages, visible extension records and summaries |
| Vibe | Legacy metadata and messages, or `CURRENT` snapshots, chunks and journal operations |

**Vibe:** This port reads legacy logs and generations published through
`unified/<id>/CURRENT`. Sessions stored only in `unified/<id>/target/`
will be missing. [Rust 2.17.2 added that format](../src/adapters/vibe/target.rs)
after the 2.17.1 comparison.

The picker shows cached results while a child process refreshes the
index. It checks for a new committed generation as batches arrive and
can display new sessions before the child exits. If a refresh changes
the selected command, select the row again before resuming or copying.

Listings, statistics and rebuilds refresh synchronously. `--rebuild` on
its own reparses the sources, reports a count on stderr and exits.
`--no-refresh` skips scanning and can return stale sessions. The two
flags conflict. For per-store scan times, run:

```sh
FAST_RESUME_TRACE_REFRESH=1 "$frb" --json --limit 5
```

See [how refresh works](docs/refresh.md) for locking, partial files,
changes to source directories, cache recovery and timing details.

## Build and test

[default.nix](default.nix) builds a standalone native executable with
[Blood 0.0.28](https://github.com/anomalyco/blood/releases/tag/v0.0.28)
via [grisetio/blood-nix at `f4be4e1`](https://github.com/grisetio/blood-nix/commit/f4be4e1a9e4cd33d650528ee950029fcf42f47b3).
[pkgs.nix](pkgs.nix) selects the compiler and matching standard library
for fast-resume. Tallyho supplies the library, nixpkgs and build targets.
The pinned Tallyho revision uses Blood 0.0.25 for its own builds.
The build takes `bsqlite`, `time`, `terminal`, `image` and dependencies
from the matching source. It points Tallyho's `regex` dependency at the
same workspace so the compiler can build offline. Only `fr.main` targets
the requested CPU.

The [Tallyho pin](tallyho.nix) selects
[revision `c6919c3`](https://github.com/angristan/tallyho/commit/c6919c3d193c4208eb2deb4ec95220277956237a).
For a local checkout, add `--arg tallyhoSrc /absolute/path/to/tallyho`
to either Nix build. Use a trusted checkout: Nix evaluates its build
scripts and uses its nixpkgs pin, library and license files.

The host builds the artwork converter at `--opt 3`. It generates
`app/embedded.blood` from the agent PNGs before running
`blood test app/*_tests.blood`. The build also type-checks and lints
`fr` and `artwork`. The integration tests compare the
embedded artwork with reference files in `share/fr-blood/`. You can
copy `bin/fr-blood` alone to run the picker. The package installs the
app license in `share/doc/fr-blood/` and Tallyho, Blood and runtime
notices under `share/doc/tallyho/`.

Use `--argstr target` to change the host default and `--argstr opt` to
select release optimization `3` (default), `s` or `z`. For example:

```sh
nix-build --no-out-link blood/default.nix --argstr target aarch64-linux --argstr opt s
```

- On x86-64 or ARM64 Linux, `x86_64-linux` and `aarch64-linux` produce
  static musl executables for generic CPUs. An x86-64 build host needs
  x86-64-v3 to run the compiler, including when targeting ARM64. The
  executables passed checks on x86-64 hardware and under QEMU for ARM64.
- The Nix targets `aarch64-darwin` and `x86_64-darwin` require an Apple
  Silicon Mac running macOS 15+. Nix supplies Apple's SDK 15.5. Intel
  targets use full LTO to work around a cross-module relocation error.
  A separate Linux cross-build linked both executables with LLD 21.1.8
  and the [macOS 15.5 libSystem exports](https://github.com/ziglang/zig/blob/e4cbd752c8c05f131051f8c873cff7823177d7d3/lib/libc/darwin/libSystem.tbd).
  We combined the two slices with `llvm-lipo` and verified their ad-hoc
  signature page hashes. Both target macOS 15.0 and link only to
  `/usr/lib/libSystem.B.dylib`.

Python drives the separate integration checks:

```sh
nix-build --no-out-link blood/checks.nix
```

[checks.nix](checks.nix) runs the CLI, persistence and picker checks against
Blood. The integrity suites check retention of cached sessions after malformed
updates and recovery after repair.
On Linux, inotify checks cover legacy OpenCode replacement during a read
and progressive picker publication. Rust comparisons and timings run separately.

### What still needs verification

The Linux picker has been exercised with its input and output attached
to pipes during testing. The full terminal tests need a pseudo-terminal
to verify raw mode, terminal restoration and hangup handling. Native
macOS execution and the full Nix builds also remain unverified.

### Run the checks directly

For direct runs, use the [offline sandbox](measure.md) with the `blood/`
scripts and both release binaries available inside it. From the repository
root inside the sandbox:

```sh
frb=/path/to/fr-blood
rust=/path/to/fr
python3 -ISB blood/query_test.py "$frb" "$rust" --transpositions
python3 -ISB blood/readers.py "$frb" "$rust"
python3 -ISB blood/persistent.py "$frb"
python3 -ISB blood/strict_transcript.py "$frb"
python3 -ISB blood/adapter_integrity.py "$frb"
python3 -ISB blood/database_integrity.py "$frb"
python3 -ISB blood/preview_test.py "$frb"
python3 -ISB blood/progressive.py "$frb"  # Linux only
# Repeat with explicit worker counts in the synthetic child environment.
BLOOD_THREADS=1 python3 -ISB blood/progressive.py "$frb"
BLOOD_THREADS=4 python3 -ISB blood/progressive.py "$frb"
python3 -ISB blood/compare.py "$frb" --rust "$rust"
python3 -ISB blood/interactive.py "$frb" --artwork
```

`query_test.py` compares rankings and pagination with Rust. `readers.py`
compares the 14 adapters and checks for
[Rust 2.17.1](https://github.com/angristan/fast-resume/releases/tag/v2.17.1)
by default. Pass `--rust-version 2.17.0` to `readers.py` for the older
release. The separate [CLI benchmark](measure.md) expects Rust 2.17.0.

For `compare.py`, omit `--rust "$rust"` to test Blood alone. The checks
use UTC and temporary homes. The reader comparison uses one synthetic
session per agent, normalizes `+00:00` to `Z` and checks forced permission
arguments. Other cases cover pagination, ranking, metadata updates,
migration, log replay and retention of incomplete input.

The pseudo-terminal tests use recording stubs on a private
`PATH`. They check terminal restoration, delayed paste,
clipboard helper cleanup, split terminal replies, standalone artwork,
refresh diagnostics and child cleanup. They also send keys while the
first frame is blocked. They use synthetic histories and agent stubs.
Visual checks still need a terminal emulator.

### Validate on macOS

If you have a universal test build for macOS 15 or later, run the check
from the repository root. Set `out` to the directory containing `bin/`
and `share/`. The short check uses only system tools and requires no
Nix, Python or compiler.

```sh
out=/absolute/path/to/universal-build
sh blood/check-binary.sh "$out/bin/fr-blood"
"$out/bin/fr-blood" --demo
```

The script checks both architectures and their code signatures, runs a
typo search, then indexes a synthetic conversation in a temporary home.
It checks that an incomplete write preserves the result, reopens the cache
with the source removed and verifies that a fresh scan removes the session.
The demo opens the picker with six built-in conversations. Press Esc to quit.

For the full integration suite, run `sh blood/check-binary.sh "$out/bin/fr-blood" --full`.
It requires Python 3.9+ with SQLite 3.25+ and the packaged artwork. The
picker checks use private pseudo-terminals and a stub for agent handoff.
They capture clipboard output inside the test.

**To build from source**, use a private Apple Silicon macOS 15+ environment
with native Nix and local builds. Nix downloads the pinned Tallyho sources,
Blood toolchain, Apple SDK and Python on first use. From the repository root:

```sh
sh blood/check-macos.sh
```

Each run repeats the native integration suite, even when Nix reuses a
cached executable. The tests use synthetic histories, temporary homes
and a private pseudo-terminal for the picker. The script then builds the
Intel executable and checks its Mach-O headers. To run the same suite
against the Intel executable, pass `--rosetta` on a machine that already
has Rosetta. The default run skips Intel execution.

The two Nix outputs each contain one architecture. To make a universal
test executable on the same Mac, use Apple's command-line tools from
the repository root:

```sh
(
  set -eu
  arm=$(nix-build --no-out-link blood/default.nix --argstr target aarch64-darwin)
  intel=$(nix-build --no-out-link blood/default.nix --argstr target x86_64-darwin)
  out=$(mktemp -d "$HOME/fr-universal.XXXXXXXX")
  mkdir "$out/bin"
  cp -R "$arm/share" "$out/"
  xcrun lipo -create "$arm/bin/fr-blood" "$intel/bin/fr-blood" -output "$out/bin/fr-blood"
  chmod 755 "$out/bin/fr-blood"
  codesign --force --sign - "$out/bin/fr-blood"
  sh blood/check-binary.sh "$out/bin/fr-blood"
  printf 'Universal test build: %s\n' "$out"
)
```

The check verifies both signatures and runs the native slice. Ad-hoc
signing provides no distribution identity or Apple notarization. Keep
the license files and notices under `share/doc/` with the executable.
