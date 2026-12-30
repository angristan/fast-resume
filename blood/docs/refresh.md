# How refresh works in fr-blood

[Local sessions](../README.md#local-sessions) explains what the index
contains. This guide covers how the picker and CLI read it, publish
changes and recover from incomplete scans.

## Background refresh in the picker

By default the local picker paints the first screen before starting the refresh
child. If the cache is available, that screen already shows the
matching sessions. The child refreshes all available stores, even
with `-a`. The header shows when the child is waiting for another refresh,
how many stores it is scanning, and how many changes it has written during a
progressive update. On completion it shows the session count, changes,
deletions and elapsed time when space permits.

If a store fails, the picker reports a reason and identifies the store
when possible. With `-a` it retries just the requested agent if that
store or the whole refresh failed, within the same two-minute deadline.
A successful retry still shows why the first attempt failed. Closing the
picker stops the child.

The picker checks the child's progress about every 16 ms for the first
half second. It polls every 100 ms after that, during a merge or while a
confirmation is open. A reported commit prompts a check for a newer
index generation. The picker also checks about every 250 ms and reloads
on success. It handles queued actions and open confirmations before
replacing the page.

An updated row can appear before the refresh finishes. If you quit
then, the next refresh picks up any sessions still to be written.
While a writer holds the index lock, you can still type and navigate
the last page. Before the first snapshot, the picker
accepts input on an empty list marked `refreshing session stores`. It tries again
after 16 ms and keeps that shorter interval only while the lock is
busy. It can still open the cache within the two-minute deadline if
both refresh attempts fail. The picker reports the failure even if
it recovers the cached results. `--no-refresh` skips the background
process and waits for a consistent snapshot.

A pending prompt keeps its original target. If the selected
agent and ID disappear from the loaded page, or the directory or bypass
flag changes, Enter and Ctrl-Y stay disabled until you navigate on the
new page, click a row or edit the query. A wheel event queued for the
old layout cannot select a replacement session.

## Measuring refresh

Listings, statistics and rebuilds refresh synchronously. `--rebuild` alone
reports the count on stderr and exits. `--no-refresh` skips the scan and
can return stale sessions; it cannot be combined with `--rebuild`.

Set `FAST_RESUME_TRACE_REFRESH` to see the scan time, changes and
deletions for each store after the scans have been reconciled. Scan times
can overlap and exclude the index write. `changed` counts documents
queued for indexing. The picker prints the timings after it restores the
terminal. Listings send them to stderr, so stdout still contains one JSON
value with `--json`:

```sh
FAST_RESUME_TRACE_REFRESH=1 "$frb" --json --limit 5
```

## Reading a snapshot

The app creates `fast-resume-blood/` with mode 0700 under an absolute
`$XDG_CACHE_HOME` or `~/.cache/`. Keep this directory private.

The shared local index lives in `fast-resume-blood/tallyho-v2/` under the
cache directory. Cached searches open just the `agent` and `dir_lower`
tags alongside numeric fields. On large caches the app can decode
segment directories in parallel. This requires at least two mapped
segments of 256 KiB or more, at most 1,024 maps and multiple workers.
`BLOOD_THREADS=1` keeps this step serial. The app fetches complete
headers for the displayed page and retrieves each preview by stable ID
from that same generation. Refresh streams the original source paths and change markers
from the same reader. Older segments can still decode all tags on open.

Tallyho applies agent, directory and relative date filters using indexed
columns. `today` and `yesterday` follow the local calendar, including
daylight-saving transitions. Very long directory lists can require
a scan of the directory column. See [how filters combine](query-compatibility.md#how-filters-combine).
Statistics scan the inventory. `--stats` counts bytes for the whole index,
even with `-a`. The demo uses memory only.

## What a Tallyho refresh changes

1. The refresher takes the exclusive `REFRESH` lock before discovering
   stores and opening the latest generation. Its checkpoint records one
   root per agent in the commit payload (schema 6) and a source path and
   change marker in each session header. OpenCode, Hermes and Crush keep
   one fingerprint per shared database in the checkpoint. When it changes,
   the app compares the new records with the pinned generation and queues
   only changed sessions on incremental refresh. Session keys include the
   agent so two agents can use the same ID.
2. For listings, statistics and a standalone rebuild, `-a` limits discovery
   and refresh to one agent. Inline filters and `-d` only narrow results.
   The scanner compares markers at the same root; `--rebuild` forces a reparse.
   Switching to a different available root replaces that agent's indexed
   sessions after a successful scan.
3. After a complete scan, the app removes sessions from vanished files
   and IDs that a changed source no longer returns. An unscoped incremental
   refresh can skip a failed store and publish healthy ones. It reports
   skipped stores on stderr and keeps cached results for matching roots.
   If all scans fail, the command fails. A failed scoped scan, rebuild,
   root replacement or identity check still stops publication. The lock
   coordinates refreshers; agents can still write their files during a scan.
4. The scanner needs a valid agent, path and change marker for each
   cached session, even on `--rebuild`. Missing identity information
   stops the scan. If a lowercase directory or timestamp is missing,
   the refresh can proceed only if it replaces or deletes every
   affected session in one commit. Otherwise the previous generation
   stays in place.
5. Normally the app commits replacements, deletions and the checkpoint
   together. An unchanged ordinary refresh reuses the generation. The
   app reopens the final generation before releasing the lock. After an
   incremental or progressive refresh with at least eight segments, it
   can request maintenance outside the lock. A maintenance failure
   leaves the commit in place.

## Scanning files

Codex and Claude accept a symlink as the configured store root. They
reject symlink entries found while listing it. A scanner checks the
identity and timestamps of the directories it visited before inferring
deletions. These checks can detect a move between directories during
discovery. They cannot provide an atomic filesystem snapshot.

Stores scan concurrently. The app combines results in agent order
under the refresh lock. File readers can also split changed files into
bounded batches. `BLOOD_THREADS=1` keeps scans serial. Pi streams its
transcripts in 256 KiB chunks and decodes only relevant fields. Kimi
reads the fallback session index once per scan, only when needed.

An incremental refresh can use up to six workers to decode markers
when the cache has only a Codex store, at least 8,192 documents and
at least two segments. Selecting `-a codex` on a mixed cache still
decodes markers serially.

Separately, up to eight workers check Codex transcript metadata across
sibling directories or entries in one large directory. The scanner
still checks each file. A growing regular transcript with the same
identity can wait for the next scan. An unexpected replacement during
a read aborts that store's scan.

For new or changed Codex files up to 256 KiB, batches of 32 to 1,024
files can use up to four readers. Larger files and smaller batches parse
serially. The scanner combines results in discovery order. An incomplete
file defers deletions until a complete scan; a reader error aborts the scan.

## Publishing in batches

Only a background picker refresh can publish in stages. After scanning
and checking IDs, it can split independent Codex or Claude changes with
one session per file, at least two sessions and either **8,192 sessions
or 8 MiB of conversation text**. Deletions, moves, root replacements,
incomplete scans or changes to other agents keep the whole batch atomic.

The picker publishes newest sessions first, cutting the first group at
1,024 sessions or 1 MiB and later groups at 8,192 sessions or 8 MiB,
whichever comes first. Each group commits atomically with the checkpoint
and file markers. If interrupted, committed groups remain searchable;
the next refresh picks up unwritten files.

If you quit during staging, an interrupted writer can leave `.txn-*`
directories behind. The next refresh can recover the session inventory
without reclaiming all of that space. A live writer uses the same naming
pattern, so the name alone does not establish that a directory is abandoned.

## Incomplete scans and missing stores

The scanner defers deletions inferred from missing files if it skips an
incomplete transcript. For example, a renamed Codex log
with a partial last line keeps its previous entry, even on `--rebuild`.
Other complete files can still update. A complete move replaces the old
entry by agent and session ID; two present files with the same ID conflict.
A persistently unreadable transcript can delay removal of unrelated stale
entries for that agent. Switching roots requires a complete scan of the new
store. If it fails, restore the previous root to read its cached results.

A missing **store root** is hidden during live discovery. Its cached
sessions survive. `--no-refresh` skips the source existence check and
shows only roots matching the current configuration. A committed empty
inventory can be reopened without an agent filter. A missing index or
a nonempty inventory with no matching cached root fails. Cached listings
and statistics also fail if the agent selected with `-a` has no matching
checkpoint. The picker can open on an empty tab when another configured
agent is cached. Choose **All** to see those sessions.

A malformed JSON line in a conversation log can often be skipped when a
later complete record confirms that writing continued. A torn last line
or malformed message structure can preserve the cached version. Kimi
and Grok defer positional undo or rewind after a gap, since a missing
prompt can change the target. A clean file that no longer contains a
qualifying conversation can retire a cached result.

## Reader details

Search covers conversation text. The readers exclude Codex reasoning,
Antigravity planner thoughts and Crush tool summaries. In Claude Code,
command-only prompts do not count as messages. A prompt with both a
command and typed text counts once and keeps the text. For older Hermes
sessions, the reader can recover a user steering message from `api_content`
when the row is marked `steer` and the text has the full user-message wrapper.

**Pi** uses `PI_CODING_AGENT_DIR` (default `~/.pi/agent`). By default it
reads only `sessions/<workspace>/*.jsonl`. A nonblank
`PI_CODING_AGENT_SESSION_DIR` takes precedence over `sessionDir` in the
agent directory's `settings.json`. Either override selects only `*.jsonl`
directly in that directory, even if it points to the default sessions root.
Switching layouts requires a complete scan. Missing settings or an omitted
key select the default. Unreadable or malformed settings, broken links and
invalid or duplicate `sessionDir` values leave Pi's root unknown. An
unscoped listing or picker hides that cache and can still use the other
stores. A Pi-only listing or a rebuild reports an error.

A damaged Claude title sidecar affects its own session. An unreadable
project title index can defer updates for the entire project.

For Crush, a listed database that disappears or becomes unreadable keeps
its cached session IDs. Other readable projects can update, but the
scanner retries changed databases before inferring deletions. Removing a
project from the registry allows a complete scan to remove its old rows.
If `CRUSH_GLOBAL_DATA` changes and the new registry lists a missing
database with cached rows, the refresh keeps the previous checkpoint.

Vibe sessions with a `CURRENT` pointer contribute text blocks from user and assistant
messages. When IDs repeat, a journal replacement updates the first match
and removal drops all matches. A complete history with no such blocks
removes the old result.

A damaged replacement snapshot keeps the cached session. If the generation,
manifest and projection stay the same, the reader also keeps the cached
session when a previously populated journal disappears, becomes empty,
ends mid-record or contains malformed JSON. This includes bookkeeping
records that do not contribute text. A record nested more than 128 levels
can defer the update until the journal or snapshot changes.
Legacy `session_*/messages.jsonl` files also accept plain strings.

OpenCode can switch between SQLite and legacy JSON when the corresponding
layout is available. A dangling database symlink causes a scan error.
Legacy sessions keep an inventory of messages and parts by session ID.
Moving a session between projects does not discard that inventory.

Markers use file size and modification time, including relevant sidecars.
Codex rollouts, SQLite databases and their WALs also use change time.
An edit preserving all recorded metadata can require `--rebuild`.
SQLite readers open the source read-only; WAL coordination may require
access to `-shm`.

The OpenCode reader uses a single SQLite transaction. When a v2
assistant message has an empty `content` array, it reads text parts
from `session_part` in ordinal order for that session and message.
Inline messages take precedence. Tool and reasoning parts are excluded.

If some OpenCode, Hermes or Crush messages are malformed but the owner
is known, an incremental scan can still update complete sessions. It keeps
cached versions of affected sessions, skips new incomplete ones and
defers deletions. It retries the database on each refresh until a
complete read succeeds.
A partial read fails if no healthy sessions remain, during `--rebuild`,
or when replacing a root or indexed legacy tree. Schema, identity,
migration and SQL errors, or a changed database/WAL marker during the
read, still stop the affected scan. A message pointing to an unknown
session also stops that database read because the reader cannot tell
which session lost it.

## Rebuilds and recovery

A rebuild opens the previous generation to preserve other agents and
handle incomplete scans. If the batch replaces or deletes every live
session, Tallyho publishes just the new segments. Otherwise it keeps
the older segments and appends the changes. For example, rebuilding
only Codex keeps cached Claude sessions, even when both stores use the
same session ID. Tallyho checks coverage again if another commit wins
the race. Old files are removed on a best-effort basis after publication.

If the index is corrupt, even `--rebuild` can fail. Keep the existing
directory for diagnosis. To reindex into an empty cache, use a fresh,
private absolute `XDG_CACHE_HOME` with the original
source roots available. Query or index errors never trigger another
search engine. Tallyho limits a serialized document to 16 MiB and a
segment file to 256 MiB.

`--fixtures DIR` requires `DIR/.fr-fixtures` and treats Codex, Claude and
OpenCode as a single synthetic source. Its Tallyho index lives in
`DIR/fr-tallyho-v2/`. `-a` filters results but the scan covers the
combined tree. Both fixture and demo selections print argument arrays.

See [search compatibility](query-compatibility.md) for the tested Rust
queries, differences in tie handling and limits on expressions.
