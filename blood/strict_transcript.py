"""Synthetic regressions: python3 -ISB strict_transcript.py ./fr-blood."""
import json
import os
import runpy
import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory


def transcript(home, run, agent):
    if agent == "claude":
        path = home / ".claude/projects/project/example.jsonl"
        prompt = {"type": "user", "message": {"content": "first"}}
        tag, key = "assistant", "message"
    else:
        path = home / ".codex/sessions/2026/06/28/rollout-example.jsonl"
        prompt = {"type": "event_msg", "payload": {"type": "user_message", "message": "first"}}
        tag, key = "response_item", "payload"

    def wrap(message):
        return {"type": tag, key: message}

    path.parent.mkdir(parents=True)
    tick = 1784110000

    def replace(*rows):
        nonlocal tick
        tick += 1
        path.write_text("".join(json.dumps(row) + "\n" for row in (prompt, *rows)))
        os.utime(path, (tick, tick))

    replace(wrap({"role": "assistant", "content": ["evergreen"]}))
    args = ("-a", agent)
    previous = run(*args, "evergreen")["sessions"]
    assert len(previous) == 1
    for bad in (123, True, None, [], "bad"):
        cases = [bad, wrap(bad)]
        if not isinstance(bad, str):
            cases.extend([{"type": bad}, wrap({"role": bad}), wrap({"type": bad})])
            for role in ("assistant", "user"):
                for part in (bad, {"type": bad, "text": "replacement"}, {"role": bad}):
                    cases.append(wrap({"role": role, "content": [part]}))
        for row in cases:
            replace(row)
            assert run(*args, "evergreen")["sessions"] == previous, (agent, row)

    rows = [wrap({"role": "assistant", "content": [{}, {"text": None}, ""]}),
            wrap({"role": "assistant"}),
            wrap({"role": "assistant", "content": ["riverbank", {"type": "tool", "text": 1}]})]
    if agent == "claude":
        rows.extend([{"type": "custom-title", "customTitle": "  "},
                     {"type": "ai-title", "aiTitle": "\t"},
                     {"type": "user", "origin": {"kind": "human"},
                      "message": {"content": "<task-notification>visible</task-notification>"}},
                     {"type": "user", "message": {"content": "<task-notification>hidden"}}])
    replace(*rows)
    result, = run(*args, "riverbank")["sessions"]
    assert result["title"] == "first"
    assert result["message_count"] == (3 if agent == "claude" else 1), result
    if agent == "claude":
        assert run(*args, "visible")["sessions"]
        assert not run(*args, "hidden")["sessions"]

    # Exercise the rebuild and incremental parsers and the deletion guard with
    # a real missing sibling. A blank line never completes a torn write.
    def write(raw):
        nonlocal tick
        tick += 1
        path.write_bytes(raw)
        os.utime(path, (tick, tick))

    def line(obj):
        return json.dumps(obj).encode() + b"\n"

    later = line(wrap({"role": "assistant", "content": "marigold"}))
    partial = line(prompt) + b"{\ninvalid\n" + later
    write(partial)
    recovered, = run(*args, "marigold")["sessions"]
    assert recovered["title"] == "first"
    assert recovered["message_count"] == (2 if agent == "claude" else 1)
    assert run(*args, "--rebuild", "marigold")["sessions"] == [recovered]
    missing = path.with_name("rollout-missing.jsonl")
    missing.write_bytes(line(prompt))
    assert len(run(*args)["sessions"]) == 2
    missing.unlink()
    invalid = [partial + b"{\n \t\n", b"{\ninvalid\n", b"", b"\xff\n" + later, b"{\n" + later,
               line(prompt) + line(wrap({"role": False})) + later,
               line(prompt) + b"[]\n" + later]
    if agent == "codex":
        hidden = line({"type": "session_meta", "payload": {"source": {"subagent": {}}}})
        invalid.extend([hidden + b"{", b"{\n" + hidden, hidden + b"[]\n"])
    else:
        invalid.append(line(prompt) + line({"type": "custom-title", "customTitle": []}) + later)
    for raw in invalid:
        write(raw)
        rows = run(*args)["sessions"]
        assert len(rows) == 2 and recovered in rows, (agent, raw, rows)
    write(b"{\n" + line(prompt))
    repaired, = run(*args)["sessions"]
    assert repaired["title"] == "first" and repaired["message_count"] == 1
    assert not run(*args, "--no-refresh", "marigold")["sessions"]

    # A regular file blocking an indexed directory does not prove that
    # every transcript under that directory has been deleted.
    blocked = path.parent
    saved = home / "offline"
    blocked.rename(saved)
    blocked.write_text("unavailable")
    for flags in ((), ("--rebuild",)):
        assert run(*args, *flags)["sessions"] == [repaired]
    blocked.unlink()
    assert not run(*args)["sessions"]
    saved.rename(blocked)
    assert run(*args)["sessions"] == [repaired]


def claude_titles(home, run):
    root = home / ".claude/projects"
    project = root / "project"
    sidecar = project / "example/custom-title.json"
    sidecar.parent.mkdir()
    index = project / "sessions-index.json"
    args = ("-a", "claude")

    def prompt(path, title):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"type": "user", "message": {"content": title}}))

    def titles(*flags):
        return {row["id"]: row["title"] for row in run(*args, *flags)["sessions"]}

    sidecar.write_text('{"customTitle":"Old name"}')
    assert titles() == {"example": "Old name"}
    prompt(project / "example.jsonl", "Replacement")
    for n, bad in enumerate((b"{", b"[]", b'{"customTitle":42}', b"\xff")):
        sidecar.write_bytes(bad)
        peer = f"Healthy sibling {n}" + "!" * n
        prompt(project / "peer.jsonl", peer)
        assert titles() == {"example": "Old name", "peer": peer}
        assert not run(*args, "--no-refresh", "Replacement")["sessions"]
    sidecar.write_text('{"customTitle":"Repaired sidecar"}')
    assert titles() == {"example": "Repaired sidecar", "peer": peer}
    assert run(*args, "--no-refresh", "Replacement")["sessions"]

    sidecar.unlink()
    index.write_text('{"entries":[{"sessionId":"example","summary":"Indexed"}]}')
    assert titles()["example"] == "Indexed"
    index.write_text('{"entries":[{"sessionId":"example","summary":false},'
                     '{"sessionId":"peer","summary":"New peer title"}]}')
    assert titles() == {"example": "Indexed", "peer": "New peer title"}
    index.write_text("{")
    (project / "peer.jsonl").unlink()
    prompt(root / "other/neighbor.jsonl", "Healthy neighbor")
    assert titles("--rebuild") == {"example": "Indexed", "peer": "New peer title",
                                    "neighbor": "Healthy neighbor"}
    index.write_text('{"entries":[{"sessionId":"example","summary":"Repaired index"}]}')
    assert titles() == {"example": "Repaired index", "neighbor": "Healthy neighbor"}


def opencode(home, run):
    root = home / "XDG_DATA_HOME/opencode"
    root.mkdir()
    db = root / "opencode.db"
    args = ("-a", "opencode", "--rebuild")
    with closing(sqlite3.connect(db)) as con:
        con.executescript("""
            CREATE TABLE session_v2(id TEXT, parent_id TEXT, directory TEXT, title TEXT,
                                    time_created INTEGER, time_updated INTEGER);
            INSERT INTO session_v2 VALUES ('a',NULL,NULL,'  ',NULL,10000);
            CREATE TABLE session_message(session_id TEXT,type TEXT,seq INTEGER,data TEXT);
            INSERT INTO session_message VALUES ('a','assistant',0,'{"content":["evergreen"]}');
            INSERT INTO session_message VALUES ('a','tool',1,NULL);
            CREATE TABLE kv(key TEXT,value TEXT);
            INSERT INTO kv VALUES ('migration.v1-v2',NULL);
            CREATE TABLE session AS SELECT * FROM session_v2;
            UPDATE session SET id='b',title='Legacy',time_updated=NULL;
            CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
            INSERT INTO message VALUES ('msg_one','b',0,'{"role":"user"}');
            CREATE TABLE part(message_id TEXT,time_created INTEGER,data TEXT);
            INSERT INTO part VALUES ('msg_one',0,'{"type":"text","text":"evergreen"}');
        """)
        rows = run(*args, "evergreen")["sessions"]
        assert {row["title"] for row in rows} == {"Untitled session", "Legacy"}
        # Numeric values in a TEXT column are stored as strings.
        for kind in (None, 42, "42", "1.5"):
            con.execute("UPDATE session_message SET type=? WHERE seq=0", (kind,))
            con.commit()
            run(*args, reject=True)
        con.execute("UPDATE session_message SET type='assistant' WHERE seq=0")
        for table, valid, cases in (
            ("session_message", {"content": ["evergreen"]},
             [{"role": False}, {"type": None}, *({"content": [v]} for v in (1, True, [], None, {"type": 2}, {"role": 1}))]),
            ("message", {"role": "user"}, [{}, {"role": None}, {"role": 1}]),
            ("part", {"type": "text", "text": "evergreen"}, [{}, {"type": None}, {"type": 1}, {"role": 1, "type": "text"}]),
        ):
            for bad in cases:
                con.execute(f"UPDATE {table} SET data=?", (json.dumps(bad),))
                con.commit()
                run(*args, reject=True)
            con.execute(f"UPDATE {table} SET data=?", (json.dumps(valid),))
        con.commit()
    assert len(run(*args, "evergreen")["sessions"]) == 2

    db.unlink()
    session = root / "storage/session/project/ses_b.json"
    message = root / "storage/message/b/msg_one.json"
    part = root / "storage/part/msg_one/text.json"
    for path, obj in ((session, {"id": "b"}), (message, {"id": "msg_one", "role": "user"}),
                      (part, {"type": "text", "text": "evergreen"})):
        path.parent.mkdir(parents=True)
        path.write_text(json.dumps(obj))
    assert len(run(*args, "evergreen")["sessions"]) == 1
    for path, key in ((message, "role"), (part, "type")):
        original = json.loads(path.read_text())
        invalid = original.copy()
        del invalid[key]
        for bad in (invalid, {**invalid, key: None}, {**invalid, key: True}):
            path.write_text(json.dumps(bad))
            run(*args, reject=True)
        path.write_text(json.dumps(original))


if __name__ == "__main__":
    cli = runpy.run_path(str(Path(__file__).with_name("persistent.py")))["cli"]
    binary = Path(sys.argv[1]).resolve(strict=True)
    for agent in ("claude", "codex", "opencode"):
        with TemporaryDirectory() as tmp:
            home = Path(tmp).resolve()
            run = cli(binary, home)
            if agent == "opencode":
                opencode(home, run)
            else:
                transcript(home, run, agent)
                if agent == "claude":
                    claude_titles(home, run)
            print(agent, "strict transcript checks passed")
