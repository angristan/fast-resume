"""Synthetic refresh checks: python3 -ISB database_integrity.py ./fr-blood."""

import ctypes
import gzip
import json
import os
import runpy
import select
import sqlite3
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory


def update(path, sql, *params):
    stamp = path.stat().st_mtime_ns + 1_000_000_000
    with closing(sqlite3.connect(path)) as db, db:
        db.execute(sql, params)
    # Force a different marker even on filesystems with coarse timestamps.
    os.utime(path, ns=(stamp, stamp))


def rollback(run, root, agent, term, sid):
    args = ("-a", agent)
    before = snapshot(root)
    run(*args, reject=True)
    assert snapshot(root) == before
    expect(run(*args, "--no-refresh", term), sid)


def selective(home, run, root):
    """Each shared database needs one marker but independently replaceable rows."""
    readers["fixtures"](home)
    cases = [
        ("crush", "XDG_DATA_HOME/crush/crush.db", "cr1", """
            INSERT INTO sessions SELECT 'peer',NULL,'Another',1,updated_at,created_at FROM sessions;
            INSERT INTO messages SELECT 'peer',role,parts,created_at,updated_at FROM messages;
        """, "UPDATE messages SET parts=? WHERE session_id='cr1'",
         '[{"type":"text","data":{"text":"Copper elm"}}]'),
        ("hermes", ".hermes/state.db", "h1", """
            INSERT INTO sessions SELECT 'peer',source,'Another',cwd,started_at,hidden FROM sessions;
            INSERT INTO messages VALUES (3,'peer','user','Standby',1);
        """, "UPDATE messages SET content=? WHERE id=1", "Copper elm"),
        ("opencode", "XDG_DATA_HOME/opencode/opencode.db", "ses_a", """
            INSERT INTO session_v2 VALUES ('peer',NULL,'/repo/db','Another',10000,11000);
            INSERT INTO session_message VALUES ('m3','peer','user',0,1,1,'{"text":"Standby"}');
        """, "UPDATE session_message SET data=? WHERE id='m1'", '{"text":"Copper elm"}'),
    ]
    # Seed in one generation. Keep the six subsequent edits below the
    # automatic merge threshold so the newest segment contains just that edit.
    for _, relative, _, seed, _, _ in cases:
        with closing(sqlite3.connect(home / relative)) as db:
            db.executescript(seed)
    run("--all")
    for agent, relative, sid, _, edit, content in cases:
        args = ("-a", agent)
        path = home / relative
        expect(run(*args), sid, "peer")
        update(path, edit, content)
        expect(run(*args, "copper"), sid)
        generation = persistent["segments"](root)[-1]
        row, _ = persistent["frame"]((root / f"seg-{generation}.th").read_bytes(), b"THSG")
        assert row["id"] == f"{agent}:{sid}", row
        # The second edit keeps the file length and restores the previous
        # mtime. The database change time must still trigger a comparison.
        previous = path.stat()
        update(path, edit, content.replace("Copper", "Golden"))
        os.utime(path, ns=(previous.st_atime_ns, previous.st_mtime_ns))
        assert path.stat().st_size == previous.st_size
        if path.stat().st_ctime_ns != previous.st_ctime_ns:
            expect(run(*args, "golden"), sid)
        else:
            expect(run(*args, "--rebuild", "golden"), sid)
        expect(run(*args, "--no-refresh", "copper"))
        before = snapshot(root)
        expect(run(*args), sid, "peer")
        assert snapshot(root) == before
    for agent, _, sid, *_ in cases:
        expect(run("-a", agent, "--rebuild"), sid, "peer")
        expect(run("--no-refresh", "golden"), "cr1", "h1", "ses_a")


def damaged_owner(home, run, root):
    """Healthy siblings publish; losing the owner makes the read unsafe."""
    readers["fixtures"](home)
    for agent, path, sid, seed, damage, restore in [
        ("crush", home / "XDG_DATA_HOME/crush/crush.db", "cr1", """
            INSERT INTO sessions SELECT 'peer',NULL,'Another',1,updated_at,created_at FROM sessions;
            INSERT INTO messages SELECT 'peer',role,parts,created_at,updated_at FROM messages;
        """, "UPDATE messages SET parts='{' WHERE session_id='cr1'",
         "UPDATE messages SET parts=(SELECT parts FROM messages WHERE session_id='peer') WHERE session_id='cr1'"),
        ("hermes", home / ".hermes/state.db", "h1", """
            INSERT INTO sessions SELECT 'peer',source,'Another',cwd,started_at,hidden FROM sessions;
            INSERT INTO messages VALUES (3,'peer','user','Standby',1);
        """, "UPDATE messages SET role=NULL WHERE id=1", "UPDATE messages SET role='user' WHERE id=1"),
    ]:
        args = ("-a", agent)
        with closing(sqlite3.connect(path)) as db:
            db.executescript(seed)
        expect(run(*args), sid, "peer")
        with closing(sqlite3.connect(path)) as db:
            db.executescript(f"""
                {damage};
                UPDATE sessions SET title='Unpublished' WHERE id='{sid}';
                UPDATE sessions SET title='Orchard' WHERE id='peer';
            """)
        expect(run(*args, "orchard"), "peer")
        expect(run(*args, "--no-refresh", "unpublished"))
        before = snapshot(root)
        run(*args, "--rebuild", reject=True)
        expect(run(*args), sid, "peer")
        assert snapshot(root) == before
        update(path, "UPDATE messages SET session_id='missing' WHERE session_id=?", sid)
        rollback(run, root, agent, "orchard", "peer")
        update(path, "UPDATE messages SET session_id=? WHERE session_id='missing'", sid)
        update(path, restore)
        expect(run(*args, "unpublished"), sid)


def hermes(home, run, root):
    readers["fixtures"](home)
    path = home / ".hermes/state.db"
    args = ("-a", "hermes")
    expect(run(*args, "outline"), "h1")
    for role in (None, b"user", 123, 1.5, "  "):
        update(path, "UPDATE messages SET role=? WHERE id=1", role)
        rollback(run, root, "hermes", "outline", "h1")
    update(path, "UPDATE messages SET role=NULL WHERE active=0")
    update(path, "INSERT INTO messages VALUES(3,'h1','tool',x'ff',1)")
    update(path, "INSERT INTO messages VALUES(4,'h1','system','hiddenpayload',1)")
    update(path, "INSERT INTO messages VALUES(5,'h1','assistant',NULL,1)")
    update(path, "UPDATE messages SET role='user',content='evergreen' WHERE id=1")
    expect(run(*args, "evergreen"), "h1")
    expect(run(*args, "outline"))
    expect(run(*args, "hiddenpayload"))

    # Legacy rows with no active flag remain visible in both schema variants.
    update(path, "UPDATE messages SET active=NULL,content='legacyquestion' WHERE id=1")
    expect(run(*args, "legacyquestion"), "h1")
    update(path, "ALTER TABLE messages ADD COLUMN compacted INTEGER")
    update(path, "UPDATE messages SET content='nullablequestion' WHERE id=1")
    update(path, "INSERT INTO messages VALUES(6,'h1','assistant','archivedreply',0,1)")
    expect(run(*args, "nullablequestion"), "h1")
    expect(run(*args, "archivedreply"), "h1")
    expect(run(*args, "hiddenpayload"))
    update(path, "UPDATE messages SET role=NULL WHERE id=1")
    rollback(run, root, "hermes", "nullablequestion", "h1")


def antigravity(home, run, root):
    readers["fixtures"](home)
    path = home / ".gemini/antigravity-cli/conversations/a1.db"
    path.parent.mkdir()
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE trajectory_meta (cascade_id TEXT);
            INSERT INTO trajectory_meta VALUES ('a1');
            CREATE TABLE trajectory_metadata_blob (id TEXT, data BLOB);
            CREATE TABLE steps(idx INTEGER,step_type INTEGER,status INTEGER,step_payload BLOB);
            INSERT INTO steps VALUES (1,14,3,x'9a0108120653746f726564');
        """)
    args = ("-a", "antigravity")
    expect(run(*args, "stored"), "a1")
    for payload in (123, None, "invalid"):
        update(path, "UPDATE steps SET step_payload=?", payload)
        rollback(run, root, "antigravity", "stored", "a1")
    update(path, "UPDATE steps SET step_payload=?", bytes.fromhex("9a01081206") + b"Meadow")
    update(path, "INSERT INTO steps VALUES (2,15,3,123)")
    rollback(run, root, "antigravity", "stored", "a1")
    update(path, "UPDATE steps SET status=1 WHERE idx=2")
    update(path, "INSERT INTO steps VALUES (3,99,3,NULL)")
    expect(run(*args, "meadow"), "a1")
    expect(run(*args, "stored"))
    update(path, "DELETE FROM steps")
    expect(run(*args, "starfield"), "a1")


def replace_on_open(run, path, old, new):
    # The scanner has the old file open. Give it enough JSON to parse for
    # the watcher to replace the path before the closing signature check.
    path.write_text(json.dumps({**old, "padding": " " * 4_000_000}))
    replacement = path.with_suffix(".next")
    replacement.write_text(json.dumps(new))
    libc = ctypes.CDLL(None)
    fd = libc.inotify_init()
    assert fd >= 0
    try:
        assert libc.inotify_add_watch(fd, os.fsencode(path), 0x20) >= 0  # IN_OPEN
        with ThreadPoolExecutor(1) as pool:
            result = pool.submit(run, "-a", "opencode", reject=True)
            assert select.select([fd], [], [], 10)[0], path
            replacement.replace(path)
            result.result()
    finally:
        os.close(fd)


def split_replies(home, run, root):
    data = home / "XDG_DATA_HOME/opencode"
    data.mkdir()
    path = data / "opencode.db"
    args = ("-a", "opencode")
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            PRAGMA journal_mode=WAL;
            CREATE TABLE session_v2(id TEXT, parent_id TEXT, directory TEXT, title TEXT,
                                    time_created INTEGER, time_updated INTEGER);
            INSERT INTO session_v2 VALUES ('a',NULL,'/repo','Notes',10000,11000);
            CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,data TEXT);
            INSERT INTO session_message VALUES
                ('u','a','user',0,'{"text":"question"}'),
                ('i','a','assistant',1,'{"content":[{"type":"text","text":"inline"}]}'),
                ('s','a','assistant',2,'{"content":[]}'),
                ('t','a','assistant',3,'{"content":[{"type":"tool"}]}');
        """)
        expect(run(*args, "inline"), "a")
        db.executescript("""
            CREATE TABLE session_part(message_id TEXT,session_id TEXT,ordinal INTEGER,type TEXT,data TEXT);
            INSERT INTO session_part VALUES
                ('s','a',3,'text','{"text":"orchard"}'),
                ('s','a',2,'tool','hidden'),
                ('s','a',1,'reasoning','{"text":"hidden"}'),
                ('s','a',0,'text','{"type":"text","text":"quasar"}'),
                ('s','b',4,'text','{"text":"hidden"}'),
                ('i','a',0,'text','{"text":"hidden"}'),
                ('t','a',0,'text','{"text":"hidden"}'),
                ('u','a',0,'text','{"text":"hidden"}');
        """)
        result = run(*args, "quasar")
        expect(result, "a")
        assert result["sessions"][0]["message_count"] == 4
        expect(run(*args, "hidden"))
        expect(run(*args, "--no-refresh", "orchard"), "a")
        generation = persistent["segments"](root)[-1]
        raw = (root / f"seg-{generation}.th").read_bytes()
        row, start = persistent["frame"](raw, b"THSG")
        assert row["id"] == "opencode:a"
        offset = start + row["offset"]
        record = raw[offset:offset + row["length"]]
        if row["compressed"]:
            record = gzip.decompress(record)
        assert "» question\n  inline\n  quasar\n  orchard\n".encode() in record

        # A part-only WAL change must be retried after failed validation.
        for payload in ("{", "{}", '{"text":null}', '{"text":1}', '{"type":"tool","text":"hidden"}'):
            db.execute("UPDATE session_part SET data=? WHERE message_id='s' AND ordinal=0", (payload,))
            db.commit()
            rollback(run, root, "opencode", "quasar", "a")
        db.execute("""UPDATE session_part SET data='{"text":"sunrise"}' WHERE message_id='s' AND ordinal=0""")
        db.commit()
        expect(run(*args, "sunrise"), "a")
        expect(run(*args, "quasar"))
        db.execute("DROP TABLE session_part")
        db.commit()
        expect(run(*args, "sunrise"))
        expect(run(*args, "inline"), "a")


def mixed_wal(home, run, root):
    data = home / "XDG_DATA_HOME/opencode"
    data.mkdir()
    path = data / "opencode.db"
    args = ("-a", "opencode")
    cached = (*args, "--no-refresh")
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            PRAGMA journal_mode=WAL;
            PRAGMA wal_autocheckpoint=0;
            CREATE TABLE session_v2(id TEXT, parent_id TEXT, directory TEXT, title TEXT,
                                    time_created INTEGER, time_updated INTEGER);
            INSERT INTO session_v2 VALUES ('a',NULL,'/repo','One',1,2),
                ('b',NULL,'/repo','Two',1,2),('c',NULL,'/repo','Three',1,2),
                ('d',NULL,'/repo','Four',1,2),('e','a','/repo','Hidden',1,2);
            CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,data TEXT);
            INSERT INTO session_message VALUES ('a','a','user',0,'{"text":"orchard"}'),
                ('b','b','user',0,'{"text":"sunrise"}'), ('c','c','user',0,'{"text":"morning"}'),
                ('e','e','user',0,'{"text":"secretchild"}'), ('t','c','tool',1,'{"text":"secrettool"}');
        """)
        expect(run(*args), "a", "b", "c", "d")
        db.executescript("""
            DELETE FROM session_v2 WHERE id='d';
            UPDATE session_message SET data='{' WHERE id='a';
            UPDATE session_message SET data='{"text":"evening"}' WHERE id='c';
        """)
        expect(run(*args, "evening"), "c")
        before = snapshot(root)
        for _ in range(2):
            expect(run(*args), "a", "b", "c", "d")
            assert snapshot(root) == before
        # The retry must still open the source even when stat markers match.
        path.chmod(0)
        try:
            if not os.access(path, os.R_OK):
                rollback(run, root, "opencode", "orchard", "a")
        finally:
            path.chmod(0o600)
        # WAL activity in ignored rows must not force another publication.
        db.execute("""UPDATE session_message SET data='{"text":"newtool"}' WHERE id='t'""")
        db.commit()
        expect(run(*args, "newtool"))
        assert snapshot(root) == before
        # A case-only directory edit changes an unprojected tag. Only that
        # row should be published, even though b is still healthy.
        db.execute("UPDATE session_v2 SET directory='/REPO' WHERE id='c'")
        db.commit()
        assert run(*args, "evening")["sessions"][0]["directory"] == "/REPO"
        generation = persistent["segments"](root)[-1]
        row, _ = persistent["frame"]((root / f"seg-{generation}.th").read_bytes(), b"THSG")
        assert row["id"] == "opencode:c"
        # Swap the healthy and malformed owners without checkpointing.
        db.executescript("""
            UPDATE session_message SET data='{"text":"meadows"}' WHERE id='a';
            UPDATE session_message SET data='{' WHERE id='b';
        """)
        expect(run(*args, "meadows"), "a")
        expect(run(*cached, "sunrise"), "b")
        expect(run(*cached, "secretchild"))
        expect(run(*cached, "secrettool"))
        before = snapshot(root)
        expect(run(*args), "a", "b", "c", "d")
        assert snapshot(root) == before
        db.execute("""UPDATE session_message SET data='{"text":"repaired"}' WHERE id='b'""")
        db.commit()
        expect(run(*args, "repaired"), "b")
        expect(run(*cached), "a", "b", "c")


def mixed(home, run, root):
    data = home / "XDG_DATA_HOME/opencode"
    data.mkdir()
    path = data / "opencode.db"
    args = ("-a", "opencode")
    cached = (*args, "--no-refresh")
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE session_v2(id TEXT, parent_id TEXT, directory TEXT, title TEXT,
                                    time_created INTEGER, time_updated INTEGER);
            INSERT INTO session_v2 VALUES ('a',NULL,'/repo','Notes',1,2),
                ('b',NULL,'/repo','Healthy',1,2),('c',NULL,'/repo','Removed',1,2);
            CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,data TEXT);
            INSERT INTO session_message VALUES ('u','a','user',0,'{"text":"mountainside"}'),
                ('s','a','assistant',1,'{"content":[]}'),('h','b','user',0,'{"text":"orchard"}');
            CREATE TABLE session_part(message_id TEXT,session_id TEXT,ordinal INTEGER,type TEXT,data TEXT);
            INSERT INTO session_part VALUES ('s','a',0,'text','{"text":"sunrise"}');
        """)
        # A partial database cannot replace an indexed legacy tree.
        offline = path.with_suffix(".offline")
        path.rename(offline)
        session = data / "storage/session/project/ses_old.json"
        readers["write"](session, {"id": "old", "title": "Original"})
        expect(run(*args, "original"), "old")
        offline.rename(path)
        update(path, "UPDATE session_part SET data='{'")
        rollback(run, root, "opencode", "original", "old")
        update(path, "UPDATE session_part SET data=?", '{"text":"sunrise"}')
        expect(run(*args), "a", "b", "c")
        original = path.stat()
        db.executescript("""
            DELETE FROM session_v2 WHERE id='c';
            UPDATE session_message SET data='{"text":"unfinished"}' WHERE id='u';
            UPDATE session_message SET data='{"text":"riverbank"}' WHERE id='h';
            UPDATE session_part SET data='{';
            INSERT INTO session_v2 VALUES ('d',NULL,'/repo','Unpublished',1,2);
            INSERT INTO session_message VALUES ('d','d','user',0,'{"text":123}');
        """)
        os.utime(path, (1784111100,) * 2)
        expect(run(*args, "riverbank"), "b")
        expect(run(*cached), "a", "b", "c")
        expect(run(*cached, "sunrise"), "a")
        expect(run(*cached, "unfinished"))
        expect(run(*cached, "orchard"))
        before = snapshot(root)
        run(*args, "--rebuild", reject=True)
        assert snapshot(root) == before

        # A local payload error must never mask a structural error.
        for sql, restore in (
            ("UPDATE session_message SET session_id=NULL WHERE id='d'",
             "UPDATE session_message SET session_id='d' WHERE id='d'"),
            # Losing b's only message behind WHERE must not replace the
            # cached transcript with a healthy-looking empty document.
            ("UPDATE session_message SET session_id='absent' WHERE id='h'",
             "UPDATE session_message SET session_id='b' WHERE id='h'"),
            ("UPDATE session_part SET message_id=''", "UPDATE session_part SET message_id='s'"),
            ("UPDATE session_message SET id='s' WHERE id='d'",
             "UPDATE session_message SET id='d' WHERE session_id='d'"),
            ("INSERT INTO session_v2 SELECT * FROM session_v2 WHERE id='b'",
             "DELETE FROM session_v2 WHERE rowid=(SELECT max(rowid) FROM session_v2)"),
            ("ALTER TABLE session_part RENAME COLUMN ordinal TO missing",
             "ALTER TABLE session_part RENAME COLUMN missing TO ordinal"),
        ):
            update(path, sql)
            rollback(run, root, "opencode", "sunrise", "a")
            expect(run(*cached, "riverbank"), "b")
            update(path, restore)

        db.executescript("""
            UPDATE session_part SET data='{"text":"meadow"}';
            UPDATE session_message SET data='{"text":"quasar"}' WHERE id='d';
        """)
        # A retained row's marker must not override a forced retry.
        assert path.stat().st_size == original.st_size
        os.utime(path, ns=(original.st_mtime_ns,) * 2)
        expect(run(*args, "meadow"), "a")
        expect(run(*cached), "a", "b", "d")
        expect(run(*cached, "quasar"), "d")
        expect(run(*cached, "sunrise"))

        db.executescript("""
            CREATE TABLE session AS SELECT * FROM session_v2 WHERE id='a';
            UPDATE session SET id='legacy';
            CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
            INSERT INTO message VALUES ('m','legacy',0,'{"role":"user"}');
            CREATE TABLE part(message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
            INSERT INTO part VALUES ('m','legacy',0,'{"type":"text","text":"birchwood"}');
            CREATE TABLE kv(key TEXT,value TEXT);
            INSERT INTO kv VALUES ('migration.v1-v2','{"phase":"sessions"}');
        """)
        expect(run(*args, "birchwood"), "legacy")
        update(path, "UPDATE message SET session_id='absent'")
        rollback(run, root, "opencode", "birchwood", "legacy")
        update(path, "UPDATE message SET session_id='legacy'")
        for table in ("part", "message"):
            text, = db.execute(f"SELECT data FROM {table}").fetchone()
            update(path, f"UPDATE {table} SET data='{{'")
            update(path, "UPDATE session_message SET data=? WHERE id='h'",
                   json.dumps({"text": f"healthy{table}"}))
            expect(run(*args, f"healthy{table}"), "b")
            expect(run(*cached, "birchwood"), "legacy")
            update(path, f"UPDATE {table} SET data=?", text)
        update(path, "UPDATE kv SET value=?", '{"phase":"sessions","cursor":1}')
        rollback(run, root, "opencode", "birchwood", "legacy")
        update(path, "UPDATE kv SET value=?", '{"phase":"completed"}')
        update(path, "UPDATE session_message SET data='{' WHERE id='s'")
        expect(run(*args, "birchwood"), "legacy")
        update(path, "UPDATE session_message SET data=? WHERE id='s'", '{"content":["repaired"]}')
        expect(run(*args, "repaired"), "a")
        expect(run(*cached, "birchwood"))
    path.write_bytes(b"corrupt header" * 100)
    rollback(run, root, "opencode", "repaired", "a")


def legacy(home, run, root):
    base = home / "XDG_DATA_HOME/opencode/storage"
    session = base / "session/project/ses_b.json"
    message = base / "message/b/msg_one.json"
    part = base / "part/msg_one/text.json"
    other = base / "part/msg_two/text.json"
    write = readers["write"]
    write(session, {"id": "b", "title": "Original"})
    write(message, {"id": "msg_one", "role": "user"})
    write(part, {"type": "text", "text": "orchard"})
    write(other, {"type": "text", "text": "sunrise"})
    # Identical part signatures make message identity the only change.
    for path in (part, other):
        os.utime(path, (1784111000, 1784111000))
    args = ("-a", "opencode")
    expect(run(*args, "orchard"), "b")
    # ENOTDIR under a previously reachable project is not a deletion.
    offline = session.parent.rename(home / "offline")
    session.parent.write_text("unavailable")
    rollback(run, root, "opencode", "orchard", "b")
    run(*args, "--rebuild", reject=True)
    expect(run(*args, "--no-refresh", "orchard"), "b")
    session.parent.unlink()
    offline.rename(session.parent)
    # The session ID owns the previous inventory across project moves.
    moved = base / "session/other/ses_b.json"
    moved.parent.mkdir()
    session.rename(moved)
    saved = message.rename(home / "saved")
    rollback(run, root, "opencode", "orchard", "b")
    run(*args, "--rebuild", reject=True)
    saved.rename(message)
    expect(run(*args, "orchard"), "b")
    moved.rename(session)
    expect(run(*args, "orchard"), "b")
    for path, old, new, previous, repaired in (
        (message, {"id": "msg_one", "role": "user"}, {"id": "msg_two", "role": "user"}, "orchard", "sunrise"),
        (session, {"id": "b", "title": "Stale"}, {"id": "b", "title": "Fresh"}, "original", "fresh"),
        (other, {"type": "text", "text": "Stale"}, {"type": "text", "text": "riverbank"}, "sunrise", "riverbank"),
    ):
        if sys.platform == "linux":
            before = snapshot(root)
            replace_on_open(run, path, old, new)
            assert snapshot(root) == before
        else:
            # The deterministic mid-read race needs inotify. Other hosts
            # still verify each replacement and the old cached snapshot.
            write(path, new)
        expect(run(*args, "--no-refresh", previous), "b")
        expect(run(*args, repaired), "b")
        expect(run(*args, previous))


if __name__ == "__main__":
    readers = runpy.run_path(str(Path(__file__).with_name("readers.py")))
    persistent = runpy.run_path(str(Path(__file__).with_name("persistent.py")))
    snapshot, expect = persistent["snapshot"], persistent["expect"]
    binary = Path(sys.argv[1]).resolve(strict=True)
    for check in (mixed, mixed_wal, split_replies, selective, damaged_owner, hermes, antigravity, legacy):
        with TemporaryDirectory() as tmp:
            home = Path(tmp)
            check(home, persistent["cli"](binary, home), home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2")
            print(check.__name__, "integrity checks passed")
