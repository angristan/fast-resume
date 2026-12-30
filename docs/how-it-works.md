# How fast-resume works

## Overview

fast-resume normalizes local session data from each supported coding agent, stores searchable fields in Tantivy, and hands the selected session back to its original agent CLI.

```text
Agent stores ──► adapters ──► normalized sessions ──► Tantivy index
                                                        │
Terminal ◄──── resume handoff ◄──── TUI/search ◄────────┘
```

The TUI opens against the current index immediately. A background refresh scans for changes, commits batched updates about once per second, reloads the search reader, and preserves the current selection where possible.

## Session adapters

Each adapter maps an agent-specific format into the shared `Session` model.

| Agent | Format | Parsing strategy |
| --- | --- | --- |
| Antigravity CLI | `~/.gemini/antigravity-cli/conversations/<id>.db` or `brain/<id>/.system_generated/logs/*.jsonl` | Reads native protobuf-backed SQLite conversations with WAL support, falls back to generated transcripts, and excludes tool results |
| Claude Code | `~/.claude/projects/<project>/*.jsonl`, title sidecars, and `sessions-index.json` | Reads user and assistant entries, excludes injected skill text and background-task notifications, prefers explicit custom titles, and skips agent subprocess files |
| Codex | `~/.codex/sessions/**/*.jsonl` | Reads `session_meta`, `response_item`, and `event_msg` records, excludes context that Codex injects as user messages, such as AGENTS.md instructions, drops the labels around pasted images, and skips subagent sessions |
| Copilot CLI | `~/.copilot/session-state/**/*.jsonl` and `workspace.yaml` | Reads session identity, user messages, and assistant messages, and skips detached sessions and subagent turns. Like Copilot, it titles sessions with their `workspace.yaml` name, set by a rename or generated, or else the first prompt |
| Copilot in VS Code | VS Code chat-session JSON, or `.jsonl` session logs since VS Code 1.109 | Replays session logs, skipping an unfinished last line, and reads request text, response values, and workspace references |
| Crush | Per-project SQLite database | Queries sessions and messages, parses JSON message parts, and skips subagent sessions |
| Cursor CLI | `~/.cursor/chats/*/*/store.db` | Reads session metadata and user/assistant records from Cursor's local SQLite stores, mapping hashed workspace directories through Cursor project logs. Indexes the typed prompt inside `<user_query>` and drops the injected `<user_info>` and `<timestamp>` context |
| fx | `~/.fx/sessions/<id>/{session.json,events.jsonl}` | Reads session metadata and the event log, indexes user, steering, and assistant text, excludes tool calls, tool results, and compaction summaries, and skips subagent sessions. The experimental `--sessions-v2` store under `~/.fx/sessions/v2/` is not read yet |
| Grok Build | `$GROK_HOME/sessions/<workspace>/<id>/{summary.json,updates.jsonl}` | Reads session metadata, combines streamed ACP message chunks, applies rewind markers, and skips sessions Grok hides, such as subagent sessions |
| Hermes | `$HERMES_HOME/state.db` | Reads `sessions` and `messages` from SQLite with WAL support, collapses compression lineages onto their live tip, indexes active and compaction-archived user, steering, and assistant text, excludes tool output, rewound rows, compaction summaries, and internal notifications, keeps archived human threads resumable, and skips subagent, automated (`cron`, `webhook`, `push`, `kanban`, `tool`, `oneshot`), and hidden sessions |
| Kimi Code | `$KIMI_CODE_HOME/session_index.jsonl`, session `state.json`, and `agents/main/wire.jsonl` | Reads working directories, session metadata, user messages, and streamed assistant text |
| OpenCode | `~/.local/share/opencode/opencode.db` or legacy split JSON | Reads OpenCode 2 `session_v2` and `session_message` rows with assistant text stored inline or in ordered `session_part` rows, or joins OpenCode 1 sessions, messages, and text parts. While OpenCode 2 is still copying 1.x history, it also reads the 1.x sessions not copied yet. Indexes user prompts and assistant text only, and skips subagent sessions |
| Pi | `~/.pi/agent/sessions/<workspace>/*.jsonl`, or a custom session directory | Reads session headers, user and assistant messages, names, visible custom messages, and summaries. Like Pi, it skips sessions nested deeper, such as subagent sessions from extensions |
| Vibe | `~/.vibe/logs/session/unified/<id>/` or legacy `session_*/{meta.json,messages.jsonl}` | Reads the Unified Harness store (either the target runtime's `target/session.record.json` and `target/pins.json`, or the published generation snapshot and journal replay) and legacy `session_*` folders. Indexes user and assistant text, filters host-injected and hook-context blocks, records the auto-approve agent, and skips subagent and ephemeral sessions |

Session discovery follows the environment inherited by `fr`:

| Agent | Override | Default |
| --- | --- | --- |
| Claude Code | `CLAUDE_CONFIG_DIR` | `~/.claude` |
| Codex | `CODEX_HOME` (sessions and session title index) | `~/.codex` |
| Copilot CLI | `COPILOT_HOME` | `~/.copilot` |
| fx | `FX_HOME` (absolute path) | `~/.fx` |
| Grok | `GROK_HOME` | `~/.grok` |
| Hermes | `HERMES_HOME` | `~/.hermes` |
| Kimi Code | `KIMI_CODE_HOME` | `~/.kimi-code` |
| OpenCode | `XDG_DATA_HOME` + `/opencode` | `~/.local/share/opencode` |
| Crush | `CRUSH_GLOBAL_DATA`, then `XDG_DATA_HOME` + `/crush` | `~/.local/share/crush` |
| Vibe | `VIBE_HOME` | `~/.vibe` |

Empty overrides use the default. `XDG_DATA_HOME` must be absolute; relative values are ignored. These variables select one store per agent, not multiple named profiles. Resuming directly from the TUI inherits the same environment. A copied resume command needs that environment in the destination shell too.

Pi discovery respects `PI_CODING_AGENT_SESSION_DIR`, `PI_CODING_AGENT_DIR`, and the global `settings.json` `sessionDir`. Project-local `sessionDir` overrides outside that configured store cannot be discovered automatically.

Hermes reads `state.db` from `HERMES_HOME`. To read a non-default Hermes profile, set `HERMES_HOME` to `~/.hermes/profiles/<name>`.

The normalized model contains:

```rust
pub struct Session {
    pub id: String,
    pub agent: String,
    pub title: String,
    pub directory: String,
    pub timestamp: DateTime<Local>,
    pub content: String,
    pub message_count: usize,
    pub mtime: f64,
    pub yolo: bool,
}
```

The index focuses on conversation text: prompts and assistant responses. Most large tool results, system metadata, context payloads, and local command output are excluded. Crush may include short tool-call or result summaries when they are stored as ordinary message parts.

## Indexing and refresh

The persistent index follows the XDG Base Directory specification. It lives at `$XDG_CACHE_HOME/fast-resume/tantivy_index` when `XDG_CACHE_HOME` is an absolute path. Otherwise, it lives at:

```text
~/.cache/fast-resume/tantivy_index
```

On an incremental refresh, fast-resume:

1. Acquires a cross-process refresh lock.
2. Reloads the latest committed index state.
3. Loads indexed session IDs and refresh markers.
4. Scans each adapter concurrently.
5. Parses new or changed sessions. File-backed adapters parse changed files in parallel.
6. Retains old documents when a source is temporarily incomplete or malformed.
7. Infers deletions only when the relevant scan is complete.
8. Applies changes through one index writer and reports progress to the TUI. A TUI refresh commits about once per second so new results appear while it runs; non-interactive refreshes commit once at the end.

Only one process refreshes the index at a time. Concurrent `fr --list` and `fr --json` calls wait for exclusive access, reload the latest committed index, and then run their own incremental refresh. This keeps every invocation current without allowing refresh batches to interleave. Cold initialization uses the same lock, so its source scan also runs serially. A call that has to wait prints a notice on stderr; `--no-refresh` skips the refresh entirely and serves the last committed index immediately.

OpenCode reads session metadata, messages, and activity timestamps in one read-only SQLite transaction. If a message or part contains malformed JSON, incremental refresh keeps that session’s previous entry and updates healthy sessions. A full rebuild indexes the readable parts and retries the incomplete session on the next refresh.

File-backed adapters normally use modification times. Copilot CLI includes `workspace.yaml`, which a rename rewrites. Antigravity and Cursor include SQLite WAL modification times, while database-backed adapters include their relevant message and part activity; Crush also fingerprints the final indexed projection so same-second edits are detected. Hermes fingerprints session metadata and message activity into its refresh marker, so same-second edits and renames are detected.

Cursor discovery maps the MD5 workspace hash used under `~/.cursor/chats/` back to a workspace path using `~/.cursor/projects/*/worker.log` when Cursor did not store the workspace directly in the chat database. Newer Cursor releases write a `meta.json` sidecar next to `store.db` with the generated title and `cwd`; those values take precedence. For older chats with neither, the `Workspace Path:` line from Cursor's injected `<user_info>` block is used when it hashes to the chat's workspace directory. A chat's update marker includes the `meta.json` modification time and, for chats without a recorded `cwd`, the newest matching `worker.log`, so late titles and late workspace mappings are picked up by incremental refreshes.

JSONL sources distinguish three states:

- Clean logs follow normal update and deletion semantics.
- Recoverable partial logs can apply valid later records.
- Trailing or wholly invalid data retains the previous document until the writer completes it.

This prevents a transient write, inaccessible directory, or malformed companion file from erasing good indexed content.

The index schema has an explicit version. A mismatch triggers a complete rebuild instead of trying to read incompatible documents.

## Search

[Tantivy](https://github.com/quickwit-oss/tantivy) provides full-text indexing and ranking.

Search combines:

- Boosted exact matching over titles and conversation content
- Fuzzy prefix matching for common typos
- Bounded, single-token directory/path matching
- Structured agent, directory, and date filters

Text relevance remains the primary ranking signal, but recent sessions receive a smooth, bounded boost. The multiplier follows `1 + 1.5 × 2^(-age / 14 days)`: it starts at 2.5 for a current session, falls to 1.75 after 14 days, and approaches 1 for old sessions. Strong exact matches can still outrank weaker recent matches, while similarly relevant results favor recent activity. Equal scores list the newer session first, so repeated and paginated searches return the same order.

Queries such as `auth midleware` can still find “authentication middleware,” and a token such as `backend` can match `/work/backend`.

Queries run in a worker thread. Each request receives a generation number; results from an older generation are ignored after the user types something newer.

```text
Keystroke ──► redraw input ──► search worker ──► Tantivy
    ▲                                                │
    └──────────── apply latest generation ◄──────────┘
```

## TUI refresh lifecycle

- **Warm path:** render and search the existing index immediately.
- **Refresh path:** scan adapters in the background and commit changed sessions in batches.
- **Reload path:** refresh the Tantivy reader and re-run the active query.
- **Failure path:** keep the current results and show the error instead of presenting an empty successful search.

The preview renders roles and code blocks, highlights query terms, and scrolls independently from the result list. Scrolling stops when the last line reaches the bottom of the pane, and a scroll thumb on the pane's right border shows the position. Each scroll step moves a target offset. The shown offset then glides there over a few 16 ms frames, covering 30% of the remaining distance per frame. The event loop handles all queued input before it draws, so a burst of trackpad events costs one frame. The result list keeps its scroll position and moves only when the selection would leave the screen. It shows a scroll thumb on its right border too. The list loads 100 results at a time and counts all matches in the same search. When the selection gets near the last loaded result, the TUI runs the same search again with a limit 100 higher. It does not fetch the next page by offset, because a refresh or the recency boost could shift results between two pages and show a session twice or skip it. Background refreshes keep the current limit, and a new query or filter starts again at 100. Each frame also records the clickable areas it draws: result rows, agent tabs, and dialog buttons. A click acts on the topmost area under the pointer, so hit-testing always matches the screen. Mouse moves use the same areas for hover highlights and the pointer shape, and fast-resume restores the default pointer on exit. Agent artwork uses the terminal's supported image protocol and compensates for terminal cell geometry.

## Resume handoff

Each adapter returns the command needed to continue its session:

| Agent | Resume command | Yolo variant |
| --- | --- | --- |
| Antigravity CLI | `agy --conversation <id>` | `agy --dangerously-skip-permissions --conversation <id>` |
| Claude | `claude --resume <id>` | `claude --dangerously-skip-permissions --resume <id>` |
| Codex | `codex resume <id>` | `codex --dangerously-bypass-approvals-and-sandbox resume <id>` |
| Copilot CLI | `copilot --resume <id>` | `copilot --yolo --resume <id>` |
| Copilot in VS Code | `code <directory>` | No change |
| Crush | `crush --session <id>` | `crush --yolo --session <id>` |
| Cursor CLI | `agent --resume <id>` | `agent --yolo --resume <id>` |
| fx | `fx resume --id <id>` | No change |
| Grok Build | `grok --resume <id>` | `grok --always-approve --resume <id>` |
| Hermes | `hermes --resume <id>` | `hermes --yolo --resume <id>` |
| Kimi Code | `kimi --session <id>` | `kimi --yolo --session <id>` |
| OpenCode | `opencode <directory> --session <id>` | No change |
| Pi | `pi --session <id>` | No change |
| Vibe | `vibe --resume <id>` | `vibe --agent auto-approve --resume <id>` |

`exec()` replaces fast-resume with the agent process, and the agent receives the session's working directory.

## Performance

fast-resume avoids a full parse on ordinary launches:

- Adapters scan concurrently.
- The current index is searchable before refresh finishes.
- Launch reads indexed session markers from columnar fast fields, not from stored conversation content.
- Unchanged sessions are not re-parsed.
- Changed sessions flow through one index writer with periodic commits.
- Search and index reloads stay off the input path.
- Obsolete search generations are discarded.

Cold-start time depends on the size and format of local agent history. Warm searches are typically measured in milliseconds once the Tantivy reader is loaded.

See the [usage guide](usage.md) for query syntax or [development](development.md) for the code layout and validation commands.
