"""Check 14 synthetic local readers in the isolated Linux sandbox from measure.md."""

import argparse
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing
from pathlib import Path

CODEX_ID = "00000000-0000-4000-8000-000000000001"
# Agent -> (session ID, directory under /repo, unique searchable word).
CASES = {
    "antigravity": ("a1", "landing", "starfield"),
    "claude": ("example", "web", "navbar"),
    "codex": (CODEX_ID, "api", "failure"),
    "copilot-cli": ("c1", "copilot", "dependencies"),
    "copilot-vscode": ("vs1", "vscode", "snippets"),
    "crush": ("cr1", "crush", "shipment"),
    "cursor": ("cu1", "cursor", "evaluate"),
    "fx": ("f1", "fx", "rollback"),
    "grok": ("g1", "grok", "regressions"),
    "hermes": ("h1", "hermes", "outline"),
    "kimi": ("k1", "kimi", "changelog"),
    "opencode": ("ses_a", "db", "constraint"),
    "pi": ("p1", "pi", "packages"),
    "vibe": ("v1", "vibe", "journalreply"),
}
FIELDS = {"id", "agent", "title", "directory", "timestamp", "message_count", "resume_command"}


def environment(home):
    env = {"HOME": str(home), "TZ": "UTC", "LANG": "C", "PATH": "/nonexistent"}
    for key in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "TMPDIR"):
        directory = home / key
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    return env


def write(path, *rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def msg(role, content):
    return {"role": role, "content": content}


def vscode_user(home):
    return home / ("Library/Application Support/Code/User" if sys.platform == "darwin" else ".config/Code/User")


def fixtures(home):
    sid = CODEX_ID
    prompt = "Review tokens"
    path = home / f".codex/sessions/2026/06/28/rollout-2026-06-28T12-00-00-{sid}.jsonl"
    write(path,
          {"type": "session_meta", "payload": {"id": sid, "cwd": "/repo/api"}},
          {"type": "event_msg", "payload": {"type": "user_message", "message": prompt}},
          {"type": "response_item", "payload": {"role": "assistant", "content": [
              {"type": "output_text", "text": "refresh token failure"}]}},
          {"type": "response_item", "payload": {"role": "tool", "content": [
              {"text": "hiddenpayload"}]}})

    claude = home / ".claude/projects/project/example.jsonl"
    write(claude,
          {"type": "user", "cwd": "/repo/web", "message": {"content": "Fix layout"}},
          {"type": "assistant", "message": {"content": [
              {"type": "text", "text": "Fixed the navbar"},
              {"type": "tool_use", "input": "hiddenpayload"}]}})

    db = home / "XDG_DATA_HOME/opencode/opencode.db"
    db.parent.mkdir(parents=True)
    with closing(sqlite3.connect(db)) as con:
        con.executescript("""
            CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                title TEXT, time_created INTEGER, time_updated INTEGER);
            CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
            INSERT INTO session_v2 VALUES
                ('ses_a',NULL,'/repo/db','SQL notes',1784110800000,1784110801987),
                ('ses_b','ses_a','/repo/db','hiddenpayload',1784110800000,1784110801000);
            INSERT INTO session_message VALUES
                ('m1','ses_a','user',0,1784110800000,1784110800000,'{"text":"Inspect migration"}'),
                ('m2','ses_a','assistant',1,1784110801000,1784110801000,
                 '{"content":[{"type":"text","text":"Added constraint"},{"type":"tool","text":"hiddenpayload"}]}');
        """)

    pi = home / ".pi/agent/sessions/--repo-pi--/2026-07-15T10-00-00-000Z_p1.jsonl"
    write(pi, {"type": "session", "id": "p1", "cwd": "/repo/pi"},
          {"type": "message", "message": msg("user", "Inspect packages")},
          {"type": "message", "message": msg("toolResult", "hiddenpayload")})
    write(pi.parent / "subagents/child.jsonl",
          {"type": "session", "id": "p2"}, {"type": "message", "message": msg("user", "hiddenpayload")})
    write(home / ".copilot/session-state/c1/events.jsonl",
          {"type": "session.start", "data": {"sessionId": "c1", "context": {"cwd": "/repo/copilot"}}},
          {"type": "user.message", "data": {"content": "Check dependencies"}},
          {"type": "assistant.message", "data": {"content": "hiddenpayload", "agentId": "child"}})

    fx = home / ".fx/sessions/f1"
    write(fx / "session.json", {"id": "f1", "workspace_root": "/repo/fx"})
    write(fx / "events.jsonl", {"event": {"user": {"text": "Test rollback"}}})

    grok = home / ".grok/sessions/project/g1"
    write(grok / "summary.json", {"info": {"id": "g1", "cwd": "/repo/grok"}})
    write(grok / "updates.jsonl", *[{"params": {"update": {"sessionUpdate": "user_message_chunk",
          "content": {"text": part}}}} for part in ["Find ", "regressions"]])

    kimi = home / ".kimi-code/sessions/project/k1"
    write(home / ".kimi-code/session_index.jsonl", {"sessionId": "k1", "sessionDir": str(kimi), "workDir": "/repo/kimi"})
    write(kimi / "state.json", {"id": "k1"})
    write(kimi / "agents/main/wire.jsonl", {"type": "context.append_message",
          "message": msg("user", "Read the changelog")})

    vibe = home / ".vibe/logs/session/unified/v1"
    gen = vibe / "generations/0000000000000001"
    write(vibe / "CURRENT", {"generation": gen.name, "session_id": "v1"})
    write(gen / "manifest.json", {"session_id": "v1", "runtime_state": {"path": "runtime-state.json"},
          "projection_state": {"path": "projection-state.json"},
          "recovery_journal_segment": {"path": "journal/1.jsonl"}})
    write(gen / "runtime-state.json", {"session_id": "v1", "identity": {"kind": "root"},
          "session_metadata": {"agent_name": "auto-approve", "cwd": "/repo/vibe"}})
    write(gen / "projection-state.json", {"snapshot": {"history": {"entries": [
          {"type": "message", **msg("user", [{"type": "text", "text": "Refactor parser"}])}]}}})
    write(vibe / "journal/1.jsonl", {"type": "projection_delta", "payload": {"delta": [{"op": "append_entry",
          "entry": {"type": "message", "id": "assistant", **msg("assistant", [{"type": "text", "text": "Journalreply"}])}}]}})

    write(home / ".gemini/antigravity-cli/cache/last_conversations.json",
          {"/repo/landing": {"conversationId": "a1"}})
    write(home / ".gemini/antigravity-cli/brain/a1/.system_generated/logs/transcript.jsonl",
          {"source": "USER_EXPLICIT", "type": "USER_INPUT", "content": "<USER_REQUEST>Starfield page</USER_REQUEST>"})

    vscode = vscode_user(home) / "workspaceStorage/abc"
    write(vscode / "workspace.json", {"folder": "file:///repo/vscode"})
    write(vscode / "chatSessions/vs1.jsonl", {"kind": 0, "v": {"requests": []}},
          {"kind": 2, "k": ["requests"], "v": [{"message": {"text": "Show snippets"}}]})

    cursor = home / ".cursor/chats/%2Frepo%2Fcursor/cu1/store.db"
    cursor.parent.mkdir(parents=True)
    with closing(sqlite3.connect(cursor)) as db, db:
        db.execute("CREATE TABLE meta(key TEXT, value BLOB)")
        db.execute("CREATE TABLE blobs(key TEXT, value BLOB)")
        db.execute("INSERT INTO blobs VALUES ('user',?)", (json.dumps(msg("user", "Evaluate cursor")),))

    hermes = home / ".hermes/state.db"
    hermes.parent.mkdir()
    with closing(sqlite3.connect(hermes)) as db:
        db.executescript("""
            CREATE TABLE sessions(id TEXT,source TEXT,title TEXT,cwd TEXT,started_at REAL,hidden INTEGER);
            CREATE TABLE messages(id INTEGER,session_id TEXT,role TEXT,content TEXT,active INTEGER);
            INSERT INTO sessions VALUES('h1','cli','Summarize','/repo/hermes',1784111000,0);
            INSERT INTO messages VALUES(1,'h1','user','Outline changes',1),(2,'h1','user','hiddenpayload',0);
        """)

    crush = home / "XDG_DATA_HOME/crush"
    write(crush / "projects.json", {"projects": [{"path": "/repo/crush", "data_dir": str(crush)}]})
    with closing(sqlite3.connect(crush / "crush.db")) as db:
        db.executescript("""
            CREATE TABLE sessions(id TEXT,parent_session_id TEXT,title TEXT,message_count INTEGER,updated_at INTEGER,created_at INTEGER);
            CREATE TABLE messages(session_id TEXT,role TEXT,parts TEXT,created_at INTEGER,updated_at INTEGER);
            INSERT INTO sessions VALUES('cr1',NULL,'Release',1,1784111000,1784111000);
            INSERT INTO messages VALUES('cr1','user','[{"type":"text","data":{"text":"Shipment ready"}}]',1784111000,1784111000);
        """)
    for path in home.rglob("*"):
        if path.is_file():
            os.utime(path, (1784111000, 1784111000))


def check(name, command, reference, *, rust_version=None):
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        home = Path(tmp)
        env = environment(home)
        if name == "rust":
            version = subprocess.run([*command, "--version"], env=env, cwd=home,
                                     stdin=subprocess.DEVNULL, capture_output=True,
                                     timeout=10, check=True)
            if version.stdout.split() != [b"fr", rust_version.encode("ascii")]:
                raise SystemExit(f"Expected fr {rust_version}")
        fixtures(home)

        def search(expected, *args):
            result = subprocess.run([*command, "--json", "--all", *args], env=env,
                                    cwd=home, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=30, check=False)
            label = f"{name} {args or 'inventory'}"
            if result.returncode:
                raise SystemExit(f"{label}: CLI failure")
            output = json.loads(result.stdout)
            sessions = output["sessions"]
            meta = output["meta"]
            if (output["schema_version"] != 1 or meta["total"] != len(expected)
                    or meta["returned"] != len(sessions) or len(sessions) != len(expected)):
                missing = sorted(set(expected) - {row["agent"] for row in sessions})
                raise SystemExit(f"{label}: expected {len(expected)} hits, "
                                 f"got {len(sessions)} (total {meta['total']}), missing {missing}")
            rows = {}
            for row in sessions:
                agent = row["agent"]
                if agent not in expected or agent in rows or set(row) != FIELDS:
                    raise SystemExit(f"{label}: unexpected or duplicate row for {agent}")
                sid, directory, _ = CASES[agent]
                if row["id"] != sid or row["directory"] != f"/repo/{directory}":
                    raise SystemExit(f"{label}: wrong ID or directory for {agent}")
                row["timestamp"] = row["timestamp"].replace("+00:00", "Z")
                rows[agent] = row
            return rows

        inventory = search(CASES)
        for agent, (_, directory, word) in CASES.items():
            for args in [(word,), ("-d", f"/repo/{directory}")]:
                hit = search({agent}, "--no-refresh", *args)
                if hit[agent] != inventory[agent]:
                    raise SystemExit(f"{name}: summary changed for {agent} on {args}")
        search(set(), "--no-refresh", "hiddenpayload")
        if reference is not None:
            differences = {agent: sorted(k for k in FIELDS if row[k] != reference[agent][k])
                           for agent, row in inventory.items() if row != reference[agent]}
            if differences:
                raise SystemExit(f"{name}: summary fields differing from Rust: {differences}")
        print(f"{name}: {len(inventory)} readers passed", flush=True)
        return inventory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("blood", type=Path)
    parser.add_argument("rust", type=Path)
    parser.add_argument("--rust-version", default="2.17.1", help="expected version of the reference binary")
    args = parser.parse_args()
    if not (Path("/.dockerenv").exists() or Path("/run/.containerenv").exists()
            or os.environ.get("FR_BENCH_SANDBOX") == "1"):
        parser.error("requires an isolated container; see measure.md")
    if any(line.split(":")[0].strip() != "lo"
           for line in Path("/proc/net/dev").read_text().splitlines()[2:]):
        parser.error("disable sandbox networking")
    os.umask(0o077)
    blood = str(args.blood.resolve(strict=True))
    rust = str(args.rust.resolve(strict=True))
    reference = check("rust", [rust], None, rust_version=args.rust_version)
    check("blood", [blood], reference)


if __name__ == "__main__":
    main()
