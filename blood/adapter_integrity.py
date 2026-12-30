"""Synthetic refresh checks. Run beside readers.py and persistent.py with python3 -ISB."""

import json
import os
import runpy
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing
from pathlib import Path


def histories(home, text, tag="text", role="assistant"):
    """Keep the prompt valid so dropping a bad reply would still publish a session."""
    part = {"type": tag, "text": text}
    content = ["prefix", {"text": None}, {"type": "text"}, {"type": "tool", "text": {}}, part]
    reply = {"role": role, "content": content}
    prompt = {"role": "user", "content": "question"}
    pi = home / ".pi/agent/sessions/--repo-pi--"
    write(pi / "2026-07-15T10-00-00-000Z_p1.jsonl", {"type": "message", "message": prompt},
          {"type": "message", "message": reply}, {"type": "message", "message": {"role": "toolResult", "content": {}}})
    write(home / ".vibe/logs/session/unified/v1/journal/1.jsonl",
          {"type": "projection_delta", "payload": {"delta": [
              {"op": "append_entry", "entry": {"type": "message", **reply}}]}})
    write(home / ".kimi-code/sessions/project/k1/agents/main/wire.jsonl",
          {"type": "context.append_message", "message": prompt},
          {"type": "context.append_loop_event", "event": {"type": "step.begin", "uuid": "s"}},
          {"type": "context.append_loop_event", "event": {"type": "content.part", "stepUuid": "s", "part": part}})
    write(home / ".copilot/session-state/c1/events.jsonl",
          {"type": "user.message", "data": {"content": "question"}},
          {"type": "assistant.message", "data": {"content": text}},
          {"type": "assistant.message", "data": {"agentId": "child", "content": {}}})
    write(readers["vscode_user"](home) / "workspaceStorage/abc/chatSessions/vs1.jsonl",
          {"kind": 0, "v": {"requests": [{"message": {"text": "question"}, "response": [
              {"kind": "toolInvocation", "value": {}}, {"value": text}]}]}})
    write(home / ".fx/sessions/f1/events.jsonl", {"event": {"user": {"text": "question"}}},
          {"event": {"interrupted": {"partial_text": text}}})
    write(home / ".grok/sessions/project/g1/updates.jsonl",
          {"params": {"update": {"sessionUpdate": "user_message_chunk", "content": "question"}}},
          {"params": {"update": {"sessionUpdate": "agent_message_chunk", "content": part}}})
    write(home / ".gemini/antigravity-cli/brain/a1/.system_generated/logs/transcript.jsonl",
          {"source": "USER", "type": "USER_INPUT", "content": "question"},
          {"source": "MODEL", "type": "PLANNER_RESPONSE", "content": text})
    with closing(sqlite3.connect(home / ".cursor/chats/%2Frepo%2Fcursor/cu1/store.db")) as db, db:
        db.execute("DELETE FROM blobs WHERE key='reply'")
        db.execute("INSERT INTO blobs VALUES ('reply',?)", (json.dumps({"type": 2, "text": text}),))
    with closing(sqlite3.connect(home / "XDG_DATA_HOME/crush/crush.db")) as db, db:
        db.execute("DELETE FROM messages WHERE role='assistant'")
        db.execute("INSERT INTO messages VALUES ('cr1','assistant',?,2,2)",
                   (json.dumps([{"type": tag, "data": {"text": text}}]),))


def discovery(binary, home):
    env = readers["environment"](home)
    readers["fixtures"](home)

    def query(*args, reject=False, **overrides):
        result = subprocess.run([binary, "--json", "--all", *args], env={**env, **overrides},
                                cwd=home, stdin=subprocess.DEVNULL, capture_output=True, timeout=30, check=False)
        if reject:
            assert result.returncode > 0 and not result.stdout and result.stderr, result
            return
        assert result.returncode == 0, result
        return json.loads(result.stdout)

    def unchanged(agent, sid, **cached):
        root = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
        before = persistent["snapshot"](root)
        for flags in ((), ("--rebuild",)):
            query("-a", agent, *flags, reject=True)
            assert persistent["snapshot"](root) == before
            expect(query("-a", agent, "--no-refresh", **cached), sid)

    # A store whose only changed transcript cannot be opened reports a
    # failure. In an unscoped refresh, other stores remain available.
    grok = home / ".grok/sessions/project/g1/updates.jsonl"
    expect(query("-a", "grok"), "g1")
    with grok.open("a") as out:
        print("{}", file=out)
    if os.geteuid() != 0:
        grok.chmod(0)
        try:
            unchanged("grok", "g1")
            assert {row["agent"] for row in query()["sessions"]} == set(readers["CASES"])
        finally:
            grok.chmod(0o600)
        expect(query("-a", "grok"), "g1")

    # A missing projection or pooled chunk is a read error. A scoped
    # refresh must report it and keep the last complete Vibe snapshot.
    session = home / ".vibe/logs/session/unified/v1"
    gen = session / "generations/0000000000000001"
    projection = gen / "projection-state.json"
    expect(query("-a", "vibe", "journalreply"), "v1")
    saved = projection.rename(home / "projection")
    unchanged("vibe", "v1")
    saved.rename(projection)
    manifest = gen / "manifest.json"
    metadata = json.loads(manifest.read_text())
    digest = "a" * 64
    metadata["projection_state"]["chunks"] = [digest]
    write(manifest, metadata)
    unchanged("vibe", "v1")
    chunk = session / "chunks" / (digest + ".json")
    write(chunk, [{"type": "message", "role": "user", "content": [{"type": "text", "text": "Seafoam"}]}])
    write(manifest, {**metadata, "session_id": "rotating"})
    expect(query("-a", "vibe", "seafoam"))
    expect(query("-a", "vibe", "--no-refresh", "journalreply"), "v1")
    write(manifest, metadata)
    expect(query("-a", "vibe", "seafoam"), "v1")

    # Changing a profile removes the old database fingerprint. It must
    # not accumulate in the manifest once its sessions have been replaced.
    original = home / ".hermes/state.db"
    alternate = home / "other-hermes/state.db"
    alternate.parent.mkdir()
    alternate.write_bytes(original.read_bytes())
    checkpoint = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2/CURRENT"
    for path, old in ((original, alternate), (alternate, original), (original, alternate)):
        expect(query("-a", "hermes", HERMES_HOME=str(path.parent)), "h1")
        manifest, _ = persistent["frame"](checkpoint.read_bytes(), b"THCM")
        markers = json.loads(manifest["payload"])["databases"]
        assert str(path) in markers and str(old) not in markers

    pi = home / ".pi/agent/sessions"
    # A directory is valid at workspace depth, even with a .jsonl suffix.
    workspace = pi / "workspace.jsonl"
    (pi / "--repo-pi--").rename(workspace)
    for agent, path in (("pi", next(workspace.glob("*.jsonl"))),
                        ("claude", home / ".claude/projects/project/example.jsonl"),
                        ("codex", next((home / ".codex/sessions").rglob("*.jsonl")))):
        sid = readers["CASES"][agent][0]
        expect(query("-a", agent), sid)
        saved = path.rename(home / "saved")
        path.mkdir()
        unchanged(agent, sid)
        path.rmdir()
        path.symlink_to(saved)
        unchanged(agent, sid)
        path.unlink()
        expect(query("-a", agent))
        saved.rename(path)
        expect(query("-a", agent), sid)

    # A directory at the preferred path cannot supersede a legacy file.
    state = home / ".kimi-code/sessions/project/k1/state.json"
    legacy = state.parent / "session-meta/state.json"
    legacy.parent.mkdir()
    state.rename(legacy)
    expect(query("-a", "kimi"), "k1")
    state.mkdir()
    unchanged("kimi", "k1")
    state.rmdir()
    legacy.rename(state)

    flat = pi / "flat.jsonl"
    flat.write_text('{"type":')
    overrides = {"PI_CODING_AGENT_SESSION_DIR": "~/.pi/agent/sessions"}
    expect(query("-a", "pi"), "p1")
    # Same path, different layout: incomplete replacement must not evict p1.
    query("-a", "pi", reject=True, **overrides)
    expect(query("-a", "pi", "--no-refresh"), "p1")
    write(flat, {"type": "session", "id": "flat"},
          {"type": "message", "message": {"role": "user", "content": "flat prompt"}})
    expect(query("-a", "pi", **overrides), "flat")
    expect(query("-a", "pi", "--no-refresh", PI_CODING_AGENT_SESSION_DIR=str(pi)), "flat")
    flat.write_text('{"type":')
    expect(query("-a", "pi", "--rebuild", **overrides), "flat")
    write(flat, {"type": "session", "id": "repaired"},
          {"type": "message", "message": {"role": "user", "content": "updated prompt"}})
    expect(query("-a", "pi", **overrides), "repaired")
    query("-a", "pi", "--no-refresh", reject=True)
    # The default store is populated. Bad settings must not switch back to it.
    settings = pi.parent / "settings.json"
    target = home / "pi-settings.json"
    write(target, {"sessionDir": "~/.pi/agent/sessions"})
    settings.symlink_to(target)
    expect(query("-a", "pi"), "repaired")
    target.unlink()
    unchanged("pi", "repaired", **overrides)
    target.mkdir()
    unchanged("pi", "repaired", **overrides)
    target.rmdir()
    target.symlink_to(settings)
    unchanged("pi", "repaired", **overrides)
    target.unlink()
    settings.unlink()
    settings.symlink_to("../../pi-settings.json")
    for raw in ('{"sessionDir":', '[]', '{"sessionDir":null}', '{"sessionDir":" "}',
                '{"sessionDir":"~","sessionDir":"~/.pi/agent/sessions"}'):
        target.write_text(raw)
        unchanged("pi", "repaired", **overrides)
    for raw in ('{"sessionDir":', '{"sessionDir":"relative"}'):
        target.write_text(raw)
        for flags in ((), ("--no-refresh",)):
            listed = query(*flags)["sessions"]
            assert {row["agent"] for row in listed} == set(readers["CASES"]) - {"pi"}
            query("-a", "pi", *flags, reject=True)
    expect(query("-a", "pi", "--no-refresh", **overrides), "repaired")
    write(target, {"sessionDir": "~/.pi/agent/sessions"})
    expect(query("-a", "pi", "--rebuild"), "repaired")
    write(target, {})
    expect(query("-a", "pi"), "p1")
    settings.unlink()
    expect(query("-a", "pi"), "p1")
    write(home / "agent config/settings.json", {"sessionDir": "~/.pi/agent/sessions"})
    expect(query("-a", "pi", PI_CODING_AGENT_DIR="~/agent config"), "repaired")
    write(home / "top.jsonl", {"type": "session", "id": "top"},
          {"type": "message", "message": {"role": "user", "content": "top prompt"}})
    expect(query("-a", "pi", PI_CODING_AGENT_DIR="~/agent config", PI_CODING_AGENT_SESSION_DIR="~"), "top")
    expect(query("-a", "pi", PI_CODING_AGENT_DIR="~/.pi/agent", PI_CODING_AGENT_SESSION_DIR="   "), "p1")

    # Different registries can refer to the same database. A missing file
    # cannot authorize a root replacement or the loss of its session IDs.
    registry = home / "other-registry"
    crush = home / "XDG_DATA_HOME/crush"
    db = crush / "crush.db"
    write(registry / "projects.json", {"projects": [{"path": "/repo/crush", "data_dir": str(crush)}]})
    expect(query("-a", "crush"), "cr1")
    saved = db.rename(home / "offline.db")
    manifest = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2/CURRENT"
    before = manifest.read_bytes()
    for flags in ((), ("--rebuild",)):
        query("-a", "crush", *flags, CRUSH_GLOBAL_DATA=str(registry), reject=True)
        assert manifest.read_bytes() == before
        expect(query("-a", "crush", "--no-refresh"), "cr1")
    saved.rename(db)
    expect(query("-a", "crush", CRUSH_GLOBAL_DATA=str(registry)), "cr1")
    expect(query("-a", "crush", "--no-refresh", CRUSH_GLOBAL_DATA=str(registry)), "cr1")
    query("-a", "crush", "--no-refresh", reject=True)

    # Use non-default locations to catch accidental fallback to the default store.
    for name in ("codex", "claude", "fx", "copilot"):
        (home / f".{name}").rename(home / f"{name} data")
    paths = {"CODEX_HOME": "~/codex data", "CLAUDE_CONFIG_DIR": "~/claude data",
             "FX_HOME": "~/fx data", "COPILOT_HOME": "~/copilot data", "XDG_DATA_HOME": "~/XDG_DATA_HOME"}
    for args in ((), ("--no-refresh",)):
        result = query(*args, **paths)
        assert {row["agent"] for row in result["sessions"]} == set(readers["CASES"]), result
    query("-a", "codex", CODEX_HOME="relative", reject=True)
    expect(query("-a", "codex", "--no-refresh", **paths), readers["CODEX_ID"])


def check(home, run):
    readers["fixtures"](home)
    pi = home / ".pi/agent/sessions"
    histories(home, "sunrise")
    ids = ("p1", "v1", "k1", "c1", "vs1", "f1", "g1", "a1", "cu1", "cr1")
    expect(run("sunrise"), *ids)
    histories(home, 1234)
    write(pi / "project/session_peer.jsonl", {"type": "message", "message": {"role": "user", "content": "sibling"}})
    for agent, sid in zip(("pi", "vibe", "kimi", "copilot-cli", "copilot-vscode", "fx", "grok"), ids):
        expect(run("-a", agent, "sunrise"), sid)
    expect(run("--no-refresh", "sibling"), "peer")
    for agent in ("antigravity", "cursor", "crush"):
        run("-a", agent, "--rebuild", reject=True)
    expect(run("--no-refresh", "sunrise"), *ids)
    histories(home, "damaged", tag=False)
    for agent, sid in (("pi", "p1"), ("vibe", "v1"), ("kimi", "k1"), ("grok", "g1")):
        expect(run("-a", agent, "--rebuild", "sunrise"), sid)
    run("-a", "crush", "--rebuild", reject=True)
    histories(home, "damaged", role=None)
    expect(run("-a", "pi", "--rebuild", "sunrise"), "p1")
    histories(home, None)
    expect(run("--rebuild", "sunrise"))
    histories(home, "moonlight")
    expect(run("moonlight"), *ids)
    with closing(sqlite3.connect(home / "XDG_DATA_HOME/crush/crush.db")) as db, db:
        db.execute("UPDATE messages SET role=123 WHERE role='assistant'")
    run("-a", "crush", "--rebuild", reject=True)
    expect(run("--no-refresh", "moonlight"), *ids)


def parity(home, run):
    readers["fixtures"](home)

    def rows(agent):
        return {r["id"]: r for r in run("-a", agent, "--all")["sessions"]}

    copilot = home / ".copilot/session-state"
    (copilot / "workspace.yaml").write_text("name: unrelated\n")
    for sid in ("flat.alpha", "flat.beta"):
        write(copilot / f"{sid}.jsonl", {"type": "user.message", "data": {"content": "Prompt"}})
        (copilot / sid).mkdir()
        (copilot / sid / "workspace.yaml").write_text(f"name: {sid}\n")
    assert rows("copilot-cli")["flat.alpha"]["title"] == "flat.alpha"
    sidecar = copilot / "flat.alpha/workspace.yaml"
    sidecar.write_text("name: Renamed session\n")
    current = rows("copilot-cli")
    assert current["flat.alpha"]["title"] == "Renamed session" and current["flat.beta"]["title"] == "flat.beta"
    sidecar.unlink()
    assert rows("copilot-cli")["flat.alpha"]["title"] == "Prompt"
    events = copilot / "c1/events.jsonl"
    start = {"type": "session.start", "data": {"sessionId": "c1"}}
    for kind in ("user.message", "assistant.message"):
        write(events, start, {"type": kind})
        expect(run("-a", "copilot-cli", "dependencies"), "c1")
    write(events, start)
    assert "c1" not in rows("copilot-cli")

    fx = home / ".fx/sessions/f1"
    write(fx / "session.json", {"created_at_ms": 1000})
    write(fx / "events.jsonl", {"timestamp_ms": 3000, "event": {"tool_result": {}}},
          {"timestamp_ms": 2000, "event": {"user": {"text": "Question"}}})
    assert rows("fx")["f1"]["timestamp"].replace("+00:00", "Z") == "1970-01-01T00:00:03Z"
    write(fx / "session.json", {"created_at_ms": 1000, "updated_at_ms": 2000})
    assert rows("fx")["f1"]["timestamp"].replace("+00:00", "Z") == "1970-01-01T00:00:02Z"

    vibe = home / ".vibe/logs/session"
    legacy = vibe / "session_old"
    write(legacy / "meta.json", {"session_id": "old"})
    write(legacy / "messages.jsonl", {"role": "user", "content": ["First", {"input_text": "Second"}]},
          {"role": "assistant", "content": [{"text": "Third"}]})
    journal = vibe / "unified/v1/journal/1.jsonl"
    reply = {"type": "message", "role": "assistant", "content": [
        {"type": "text", "text": "Seawater"}, {"type": "file", "text": "hiddenpayload"},
        {"type": "text", "text": "Lighthouse"}]}
    # Vibe can emit the same entry twice during catch-up. Replacement
    # targets the first matching ID, while removal drops every match.
    first = {"id": "dup", **reply, "content": [{"type": "text", "text": "Drydock"}]}
    duplicate = {"id": "dup", **reply}
    fixed = {"type": "message", "id": "fixed", "role": "user",
             "content": [{"type": "text", "text": "Breakwater"}]}
    edits = [{"op": "set_history_entries", "entries": [first, duplicate]},
             {"op": "replace_entry", "id": "dup", "entry": fixed}]
    write(journal, {"type": "projection_delta", "payload": {"delta": edits}})
    assert rows("vibe")["v1"]["message_count"] == 3
    expect(run("-a", "vibe", "--no-refresh", "drydock"))
    expect(run("-a", "vibe", "--no-refresh", "lighthouse"), "v1")
    edits.extend([{"op": "append_entry", "entry": duplicate}, {"op": "remove_entry", "id": "dup"}])
    write(journal, {"type": "projection_delta", "payload": {"delta": edits}})
    expect(run("-a", "vibe", "lighthouse"))
    expect(run("-a", "vibe", "--no-refresh", "breakwater"), "v1")

    write(journal, {"type": "projection_delta", "payload": {"delta": [
        {"op": "set_history_entries", "entries": [
            reply, {"type": "message", "role": "assistant", "content": "hiddenpayload"}]}]}})
    current = rows("vibe")
    assert current["old"]["title"] == "First" and current["old"]["message_count"] == 3, current
    assert current["v1"]["title"] == "Vibe session" and current["v1"]["message_count"] == 2, current
    expect(run("-a", "vibe", "hiddenpayload"))
    expect(run("-a", "vibe", "lighthouse"), "v1")
    # Damage can leave the newline intact but erase the event type. Neither
    # a refresh nor a rebuild may roll the session back to the base snapshot.
    replay = journal.read_bytes()
    journal.unlink()
    for flags in ((), ("--rebuild",)):
        expect(run("-a", "vibe", *flags, "lighthouse"), "v1")
    for data in (
        b"", b"\n", b'{"type":', b'{"type":"runtime_event"}\n{',
        b"{\n", b"{}garbage\n", b'{"type":"runtime_event","a":[1,]}\n',
        b'{"type":"runtime_event"}\n{\n',
    ):
        journal.write_bytes(data)
        for flags in ((), ("--rebuild",)):
            expect(run("-a", "vibe", *flags, "lighthouse"), "v1")
            expect(run("-a", "vibe", "--no-refresh", "lighthouse"), "v1")
    journal.write_bytes(replay)
    write(legacy / "messages.jsonl", {"role": "assistant", "content": "Seawater"})
    expect(run("-a", "vibe", "seawater"), "old", "v1")
    write(legacy / "messages.jsonl", {"role": "assistant", "content": ["partial", {"input_text": []}]})
    expect(run("-a", "vibe", "seawater"), "old", "v1")

    text = "title " + "x" * 85
    write(legacy / "messages.jsonl", {"role": "user", "content": text})
    write(journal, {"type": "projection_delta", "payload": {"delta": [
        {"op": "set_envelope", "state": {"session": {"title": "   ", "updatedAt": 1000, "createdAt": 2000}}},
        {"op": "set_history_entries", "entries": [
            {"type": "message", "role": "user", "content": [{"type": "text", "text": text}]}]}]}})
    current = rows("vibe")
    assert current["old"]["title"] == current["v1"]["title"] == text[:80] + "...", current
    assert current["v1"]["timestamp"].replace("+00:00", "Z") == "1970-01-01T00:00:02Z"
    # Only a successfully replayed history can retire an old result. A
    # string in unified content has no searchable text blocks, unlike legacy.
    typed = journal.read_bytes()
    for flags in ((), ("--rebuild",)):
        for snapshot in ({}, {"history": {}}, {"history": {"entries": False}}):
            write(journal, {"type": "projection_advanced", "payload": {"snapshot": snapshot}})
            expect(run("-a", "vibe", *flags), "old", "v1")
        for content, expected in (({"broken": True}, ("old", "v1")), ("untyped", ("old",))):
            write(journal, {"type": "projection_delta", "payload": {"delta": [
                {"op": "set_history_entries", "entries": [
                    {"type": "message", "role": "user", "content": content}]}]}})
            expect(run("-a", "vibe", *flags), *expected)
            expect(run("-a", "vibe", "--no-refresh"), *expected)
        journal.write_bytes(typed)
        expect(run("-a", "vibe"), "old", "v1")
    write(journal, {"type": "projection_advanced", "payload": {"snapshot": {"history": {"entries": []}}}})
    expect(run("-a", "vibe"), "old")
    # Pooled snapshots keep their transcript in the declared chunks.
    session = journal.parent.parent
    gen = session / "generations/0000000000000001"
    metadata = json.loads((gen / "manifest.json").read_text())
    metadata["projection_state"]["chunks"] = ["a" * 64]
    write(gen / "manifest.json", metadata)
    write(gen / "projection-state.json", {"snapshot": {"session": {"title": "Pooled"}}})
    write(session / "chunks" / ("a" * 64 + ".json"), [reply])
    journal.write_bytes(b"")
    assert rows("vibe")["v1"]["title"] == "Pooled"
    expect(run("-a", "vibe", "lighthouse"), "v1")
    unified = vibe / "unified"
    unified.rename(home / "offline")
    unified.write_text("unavailable")
    write(legacy / "messages.jsonl", {"role": "user", "content": "Healthy sibling"})
    current = rows("vibe")
    assert current["old"]["title"] == "Healthy sibling" and "v1" in current, current
    unified.unlink()
    assert set(rows("vibe")) == {"old"}

    crush = home / "XDG_DATA_HOME/crush"
    other = crush / "other"
    other.mkdir()
    projects = [{"path": "/repo/other", "data_dir": str(other)}, {"path": "/repo/crush", "data_dir": str(crush)}]
    write(crush / "projects.json", {"projects": projects})
    expect(run("-a", "crush"), "cr1")
    db_path = other / "crush.db"
    db_path.write_bytes((crush / "crush.db").read_bytes())
    with closing(sqlite3.connect(db_path)) as db, db:
        db.execute("UPDATE sessions SET id='cr2'")
        db.execute("UPDATE messages SET session_id='cr2'")
    expect(run("-a", "crush"), "cr1", "cr2")
    primary = crush / "crush.db"
    with closing(sqlite3.connect(primary)) as db, db:
        db.execute("INSERT INTO sessions SELECT 'cr3',NULL,'Another',1,updated_at,created_at FROM sessions")
        db.execute("INSERT INTO messages SELECT 'cr3',role,parts,created_at,updated_at FROM messages")
    expect(run("-a", "crush"), "cr1", "cr2", "cr3")
    good = primary.read_bytes()
    # One damaged row still owns its ID, even when its database has a
    # healthy sibling and another registered project presents the same ID.
    other_good = db_path.read_bytes()
    with closing(sqlite3.connect(primary)) as db, db:
        db.execute("UPDATE messages SET parts='{' WHERE session_id='cr1'")
    with closing(sqlite3.connect(db_path)) as db, db:
        db.execute("UPDATE sessions SET id='cr1',title='Impostor'")
        db.execute("UPDATE messages SET session_id='cr1'")
    run("-a", "crush", reject=True)
    expect(run("-a", "crush", "--no-refresh", "impostor"))
    expect(run("-a", "crush", "--no-refresh"), "cr1", "cr2", "cr3")
    primary.write_bytes(good)
    db_path.write_bytes(other_good)
    expect(run("-a", "crush"), "cr1", "cr2", "cr3")
    db_path.unlink()
    expect(run("-a", "crush"), "cr1", "cr2", "cr3")
    # An unavailable registered DB retains ownership of its existing IDs.
    with closing(sqlite3.connect(primary)) as db, db:
        db.execute("UPDATE sessions SET id='cr2' WHERE id='cr1'")
        db.execute("UPDATE messages SET session_id='cr2' WHERE session_id='cr1'")
    run("-a", "crush", reject=True)
    db_path.symlink_to(other / "unavailable")
    run("-a", "crush", "--rebuild", reject=True)
    expect(run("-a", "crush", "--no-refresh"), "cr1", "cr2", "cr3")
    primary.write_bytes(good)
    with closing(sqlite3.connect(primary)) as db, db:
        db.execute("DELETE FROM sessions WHERE id='cr3'")
        db.execute("DELETE FROM messages WHERE session_id='cr3'")
        db.execute("UPDATE sessions SET title='Healthy sibling'")

    projects[1]["path"] = "/repo/renamed"
    write(crush / "projects.json", {"projects": projects})
    current = rows("crush")
    assert current["cr1"]["directory"] == "/repo/renamed" and "cr2" in current, current
    assert current["cr1"]["title"] == "Healthy sibling" and "cr3" in current, current
    manifest = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2/CURRENT"
    before = manifest.read_bytes()
    assert rows("crush") == current
    assert manifest.read_bytes() == before
    db_path.unlink()
    db_path.write_bytes(b"invalid sqlite database")
    projects[1]["path"] = "/repo/repaired"
    write(crush / "projects.json", {"projects": projects})
    current = rows("crush")
    assert current["cr1"]["directory"] == "/repo/repaired" and set(current) == {"cr1", "cr2", "cr3"}, current
    write(crush / "projects.json", {"projects": projects[1:]})
    expect(run("-a", "crush"), "cr1")


def envelopes(home, run):
    """Distinguish a damaged message envelope from optional or ignored events."""
    readers["fixtures"](home)
    kimi = home / ".kimi-code/sessions/project/k1/agents/main/wire.jsonl"
    fx = home / ".fx/sessions/f1/events.jsonl"
    grok = home / ".grok/sessions/project/g1/updates.jsonl"

    def append(role, text, origin=None):
        return {"type": "context.append_message", "message": {"role": role, "content": text, "origin": origin}}

    def chunk(kind, text):
        return {"params": {"update": {"sessionUpdate": kind, "content": text}}}

    prompt = append("user", "question")
    reply = append("assistant", "daybreak")
    write(kimi, prompt, reply)
    write(fx, {"event": {"user": {"text": "question"}}}, {"event": {"assistant": {"text": "daybreak"}}})
    write(grok, chunk("user_message_chunk", "question"), chunk("agent_message_chunk", "daybreak"))
    expect(run("daybreak"), "k1", "f1", "g1")

    for bad in ({"type": "context.append_message", "message": {"content": "question"}},
                {"type": "context.append_message"}, append("", "question"),
                append("user", "question", []), append("user", "question", {"kind": False}),
                append("user", "question", {"kind": "shell_command", "phase": 1})):
        write(kimi, bad, reply)
        expect(run("-a", "kimi", "daybreak"), "k1")
    for event in (123, [], {"type": False}, {"role": 2}, {"assistant": {"role": []}}):
        write(fx, {"event": {"user": {"text": "question"}}}, {"event": event})
        expect(run("-a", "fx", "daybreak"), "f1")
    for params in ([], 123, {"role": False}, {"update": []}, {"update": {"type": 2}},
                   {"update": {"sessionUpdate": False}}, {"update": {"role": 1}}):
        write(grok, chunk("user_message_chunk", "question"), {"params": params})
        expect(run("-a", "grok", "daybreak"), "g1")
    expect(run("--no-refresh", "daybreak"), "k1", "f1", "g1")

    write(kimi, prompt, append("tool", {}), append("user", "ignored", {"kind": "injection"}),
          append("assistant", None), append("assistant", "twilight"))
    write(fx, {}, {"event": None}, {"event": {"tool_result": {"text": []}}},
          {"event": {"user": {"text": "question"}}}, {"event": {"assistant": None}},
          {"event": {"assistant": {"text": "twilight"}}})
    write(grok, {}, {"params": None}, {"params": {}}, {"params": {"update": None}},
          chunk("user_message_chunk", "question"), chunk("tool_call", {}),
          chunk("agent_message_chunk", None), chunk("agent_message_chunk", "twilight"))
    expect(run("twilight"), "k1", "f1", "g1")
    expect(run("--no-refresh", "daybreak"))

    # The missing row might have introduced a prompt. Replaying a
    # positional edit against the shorter history would remove the wrong one.
    for agent, sid, path, first, last in (
        ("kimi", "k1", kimi, prompt, {"type": "context.undo", "count": 1}),
        ("grok", "g1", grok, chunk("user_message_chunk", "question"),
         {"params": {"update": {"sessionUpdate": "rewind_marker", "targetPromptIndex": 0}}}),
    ):
        path.write_text(json.dumps(first) + "\n{\n" + json.dumps(last) + "\n")
        for flags in ((), ("--rebuild",)):
            expect(run("-a", agent, *flags, "twilight"), sid)
        write(path, first, last)
        expect(run("-a", agent))

    # An intentional undo may hide the session. Clear also disables stale fallback.
    write(kimi, prompt, reply, {"type": "context.undo", "count": 1})
    expect(run("-a", "kimi"))
    write(kimi.parent.parent.parent / "state.json", {"lastPrompt": "fallback"})
    write(kimi, prompt)
    expect(run("-a", "kimi", "question"), "k1")
    write(kimi, {"type": "context.clear"})
    expect(run("-a", "kimi"))


if __name__ == "__main__":
    readers = runpy.run_path(str(Path(__file__).with_name("readers.py")))
    persistent = runpy.run_path(str(Path(__file__).with_name("persistent.py")))
    write, expect = readers["write"], persistent["expect"]
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        binary = str(Path(sys.argv[1]).resolve(strict=True))
        check(home, persistent["cli"](binary, home))
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        envelopes(home, persistent["cli"](binary, home))
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        parity(home, persistent["cli"](binary, home))
    with tempfile.TemporaryDirectory() as tmp:
        discovery(binary, Path(tmp))
    print("adapter integrity checks passed")
