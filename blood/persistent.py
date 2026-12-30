"""Synthetic persistent-index checks: python3 -ISB persistent.py ./fr-blood."""

import fcntl
import json
import os
import select
import sqlite3
import struct
import subprocess
import sys
import zlib
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier


def sid(n):
    return f"00000000-0000-4000-8000-{n:012d}"


def codex(home, n, prompt, reply="Inspect commonword"):
    path = home / f".codex/sessions/2026/06/28/rollout-2026-06-28T12-00-00-{sid(n)}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    rows = [
        {"type": "session_meta", "payload": {"id": sid(n), "cwd": "/repo/api"}},
        {"type": "event_msg", "payload": {"type": "user_message", "message": prompt}},
        {"type": "response_item", "payload": {"role": "assistant", "content": [
            {"type": "output_text", "text": reply}]}},
    ]
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    os.utime(path, (1784111000 + n,) * 2)
    return path


def cli(binary, home):
    env = {"HOME": str(home), "PATH": "/nonexistent", "TZ": "UTC", "LANG": "C"}
    for key in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME",
                "XDG_STATE_HOME", "XDG_RUNTIME_DIR", "TMPDIR"):
        directory = home / key
        directory.mkdir(mode=0o700)
        env[key] = str(directory)

    def run(*args, reject=False, codex_home=None, indexed=None, skipped=None):
        cmd = [binary, "--json"]
        if (home / ".fr-fixtures").exists():
            cmd.extend(["--fixtures", home])
        sources = env if codex_home is None else {**env, "CODEX_HOME": str(codex_home)}
        result = subprocess.run([*cmd, *args], env=sources, cwd=home, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=30, check=False)
        if reject:
            assert result.returncode > 0 and not result.stdout and result.stderr, result
            return
        assert result.returncode == 0, result
        if skipped:
            assert f"fr-blood: skipped {skipped}: " in result.stderr, result
        if indexed is not None:
            assert any(line.startswith(f"Indexed {indexed} sessions in ") and "ms (" in line
                       for line in result.stderr.splitlines()), result
        data = json.loads(result.stdout)
        assert data["schema_version"] == 1
        assert data["meta"]["returned"] == len(data["sessions"]), data
        return data

    return run


def expect(data, *ids):
    actual = [row["id"] for row in data["sessions"]]
    assert data["meta"]["total"] == len(ids) and sorted(actual) == sorted(ids), data


def frame(raw, magic):
    kind, version, size = struct.unpack_from("<4sII", raw)
    end = 12 + size
    assert kind == magic and version == 3
    assert zlib.crc32(raw[:end]) == struct.unpack_from("<I", raw, len(raw) - 4)[0]
    if magic == b"THCM":
        assert end + 4 == len(raw)
        return json.loads(raw[12:end]), end

    # These probes inspect the segment created by a single-session change.
    header = raw[12:end]
    _, offset, fst, _, count, _, _ = struct.unpack_from("<Q6I", header)
    assert count == 1

    def uint(at):
        n = 0
        for shift in range(0, 64, 7):
            byte = header[at]
            at += 1
            n |= (byte & 127) << shift
            if byte < 128:
                return n, at
        raise AssertionError("invalid varint")

    size, start = uint(32)
    key = header[start:start + size]
    flags, at = uint(start + size)
    length = flags >> 1
    crc, = struct.unpack_from("<I", header, at)
    assert end + offset + length + fst + 4 == len(raw)
    record = raw[end + offset:end + offset + length]
    assert zlib.crc32(record, zlib.crc32(key)) == crc
    return {"id": key.decode(), "offset": offset, "length": length, "crc": crc,
            "compressed": bool(flags & 1)}, end


def segments(root):
    manifest, _ = frame((root / "CURRENT").read_bytes(), b"THCM")
    generations = manifest["segments"]
    assert generations and generations == sorted(set(generations)), generations
    return generations


def expect_rebuilt(root, previous):
    current = segments(root)
    assert len(current) == 1 and current[0] > previous[-1], (previous, current)
    files = sorted(p.name for p in root.glob("seg-*.th"))
    assert files == [f"seg-{current[0]}.th"], files


def snapshot(root):
    return {p.name: (p.stat().st_ino, p.read_bytes())
            for p in [root / "CURRENT", *root.glob("seg-*.th")]}


def refresh(home, run, root):
    path = codex(home, 1, "oldtopic")
    tail = "fragment " * 2048 + "quartztrail"
    codex(home, 2, "Long conversation", tail)
    run("--no-refresh", reject=True)
    first = run()
    expect(first, sid(1), sid(2))
    before = snapshot(root)
    initial = segments(root)
    assert run() == first
    expect(run("--no-refresh", "quartztrail"), sid(2))
    assert snapshot(root) == before

    # A size change alone invalidates the marker.
    codex(home, 1, "replacement")
    assert run("--no-refresh") == first
    assert snapshot(root) == before
    expect(run("replacement"), sid(1))
    expect(run("--no-refresh", "oldtopic"))
    current = segments(root)
    assert current[:-1] == initial
    delta, _ = frame((root / f"seg-{current[-1]}.th").read_bytes(), b"THSG")
    assert delta["id"] == "codex:" + sid(1)

    # Codex checks ctime as well, even with identical size and mtime.
    ctime = path.stat().st_ctime_ns
    codex(home, 1, "wintergreen")
    if path.stat().st_ctime_ns != ctime:
        expect(run("wintergreen"), sid(1))
        current = segments(root)
    expect(run("--rebuild", "wintergreen"), sid(1))
    expect_rebuilt(root, current)
    current = segments(root)
    expect(run("--rebuild"), sid(1), sid(2))
    expect_rebuilt(root, current)
    expect(run("--no-refresh", "quartztrail"), sid(2))
    expect(run("--no-refresh", "replacement"))
    with path.open("a") as out:
        out.write('{"type":')
    expect(run("wintergreen"), sid(1))

    path.unlink()
    projects = home / ".claude/projects"
    projects.rename(home / "offline")
    before = snapshot(root)
    run(reject=True)
    expect(run("--no-refresh", "wintergreen"), sid(1))
    assert snapshot(root) == before
    (home / "offline").rename(projects)
    expect(run(), sid(2))
    expect(run("--no-refresh", "wintergreen"))
    expect(run("--no-refresh", "quartztrail"), sid(2))


def incomplete(home, run):
    """A partial scan cannot establish that a previous session disappeared."""
    root = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
    args = ("-a", "codex")
    original = codex(home, 1, "cedarbridge")
    expect(run(*args), sid(1))
    before = snapshot(root)

    moved = original.parent / "nested" / original.name
    moved.parent.mkdir()
    original.rename(moved)
    good = moved.read_bytes()
    moved.write_bytes(good + b'{"type":')
    for flags in ((), ("--rebuild",)):
        expect(run(*args, *flags, "cedarbridge"), sid(1))
        expect(run(*args, "--no-refresh"), sid(1))
    assert snapshot(root) == before

    # A complete sibling can still advance. The next complete scan resolves
    # the move, and a real removal must no longer leave a stale hit.
    codex(home, 2, "moonlight")
    expect(run(*args), sid(1), sid(2))
    moved.write_bytes(good)
    expect(run(*args), sid(1), sid(2))
    moved.unlink()
    expect(run(*args), sid(2))

    other = home / "other"
    alternate = other / ".codex"
    torn = codex(other, 3, "sunrise")
    torn.write_text('{"type":')
    before = snapshot(root)
    for flags in ((), ("--rebuild",)):
        run(*args, *flags, codex_home=alternate, reject=True)
        run(*args, "--no-refresh", codex_home=alternate, reject=True)
        expect(run(*args, "--no-refresh", "moonlight"), sid(2))
    assert snapshot(root) == before
    codex(other, 3, "sunrise")
    expect(run(*args, codex_home=alternate), sid(3))
    run(*args, "--no-refresh", reject=True)

    # A rebuild can accept a complete move even while a sibling is torn.
    sibling = codex(other, 4, "moonlight")
    expect(run(*args, codex_home=alternate), sid(3), sid(4))
    sibling.write_text('{"type":')
    destination = torn.parent / "moved" / torn.name
    destination.parent.mkdir()
    torn.rename(destination)
    destination.write_text(destination.read_text().replace("sunrise", "daylight"))
    expect(run(*args, "--rebuild", "daylight", codex_home=alternate), sid(3))
    expect(run(*args, "--no-refresh", "moonlight", codex_home=alternate), sid(4))

    # A torn checkpoint must not be overwritten during an incomplete rebuild.
    current = root / "CURRENT"
    original = current.read_bytes()
    current.write_bytes(original[:6])
    before = snapshot(root)
    run(*args, "--rebuild", codex_home=alternate, reject=True)
    assert snapshot(root) == before
    current.write_bytes(original)
    sibling.unlink()
    previous = segments(root)
    expect(run(*args, "--rebuild", codex_home=alternate), sid(3))
    expect_rebuilt(root, previous)
    expect(run(*args, "--no-refresh", "moonlight", codex_home=alternate))
    expect(run(*args, "--no-refresh", "daylight", codex_home=alternate), sid(3))


def corruption(home, run, root):
    codex(home, 1, "Corruption example")
    listed = run()
    expect(listed, sid(1))
    current = root / "CURRENT"
    segment = root / f"seg-{segments(root)[-1]}.th"
    raw = segment.read_bytes()
    row, start = frame(raw, b"THSG")
    offset = start + row["offset"]
    damaged = bytearray(raw)
    damaged[offset] ^= 1
    assert zlib.crc32(damaged[offset:offset + row["length"]], zlib.crc32(row["id"].encode())) != row["crc"]
    segment.write_bytes(damaged)
    assert run("--no-refresh") == listed
    expect(run("--no-refresh", "commonword"), sid(1))
    segment.write_bytes(raw)

    # A pending addition would publish a new generation if refresh ignored damage.
    codex(home, 2, "Pending addition")
    for path in (segment, current):
        original = path.read_bytes()
        damaged = bytearray(original)
        damaged[12] ^= 1
        path.write_bytes(damaged)
        before = snapshot(root)
        for args in (("--no-refresh",), (), ("--rebuild",)):
            run(*args, reject=True)
            assert snapshot(root) == before, (path.name, args)
        path.write_bytes(original)
        assert run("--no-refresh") == listed
    expect(run(), sid(1), sid(2))


def contention(binary, home, run, root):
    codex(home, 1, "First")
    expect(run(), sid(1))
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        cmd = [binary, "--fixtures", home, "--json"]
        proc = subprocess.Popen(cmd, cwd=home, env={"HOME": str(home), "PATH": "/nonexistent"},
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            assert select.select([proc.stderr], [], [], 5)[0], "no wait notice"
            notice = proc.stderr.readline()
            assert b"waiting" in notice and b"--no-refresh" in notice and proc.poll() is None, notice
            expect(run("--no-refresh"), sid(1))
            codex(home, 2, "Second")
            fcntl.flock(lock, fcntl.LOCK_UN)
            stdout, stderr = proc.communicate(timeout=10)
            assert proc.returncode == 0 and not stderr, (proc.returncode, stderr)
            expect(json.loads(stdout), sid(1), sid(2))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def maintenance(home, run, root):
    codex(home, 1, "First")
    expect(run(), sid(1))
    initial = segments(root)
    codex(home, 2, "Second")
    barrier = Barrier(4)

    def refresh_once():
        barrier.wait(timeout=10)
        expect(run(), sid(1), sid(2))

    with ThreadPoolExecutor(max_workers=4) as pool:
        jobs = [pool.submit(refresh_once) for _ in range(4)]
        for job in jobs:
            job.result()
    assert segments(root) == initial + [initial[-1] + 1]

    # Eight small publications should trigger a merge before the CLI exits.
    for n in range(3, 10):
        codex(home, n, f"Topic {n}")
        expect(run(), *(sid(i) for i in range(1, n + 1)))
        if n == 7:
            assert len(segments(root)) == 7
    merged = segments(root)
    assert len(merged) < 8 and merged[-1] > initial[-1] + 8, merged

    for query in ((), ("commonword",)):
        full = run("--no-refresh", "--all", *query)
        expect(full, *(sid(i) for i in range(1, 10)))
        for offset in range(0, 9, 2):
            page = run("--no-refresh", "--limit", "2", "--offset", str(offset), *query)
            assert page["sessions"] == full["sessions"][offset:offset + 2], page
            assert page["meta"]["total"] == 9
            if offset < 8:
                assert page["meta"]["state"] == "more"
                assert page["meta"]["next_offset"] == offset + 2
        past = run("--no-refresh", "--offset", "10", *query)
        assert not past["sessions"] and past["meta"]["state"] == "past_end"
    assert segments(root) == merged


def agents(home, run):
    # Exercise normal discovery with a private HOME and explicit agent filters.
    path = codex(home, 1, "cedarbridge")
    claude = home / f".claude/projects/project/{sid(1)}.jsonl"
    claude.parent.mkdir(parents=True)
    claude.write_text(json.dumps({"type": "user", "cwd": "/repo/web",
                                  "message": {"content": "sunflower"}}) + "\n")
    root = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
    codex_args = ("-a", "codex")
    claude_args = ("-a", "claude")
    run(*codex_args, "--no-refresh", reject=True)
    expect(run(*codex_args, "cedarbridge"), sid(1))
    # Update the marker as well: both prompts have eleven bytes.
    codex(home, 1, "mapleforest")
    os.utime(path, (1784111100,) * 2)
    expect(run(*codex_args, "mapleforest"), sid(1))
    expect(run(*claude_args, "sunflower"), sid(1))
    expect(run(*codex_args, "--rebuild", "-d", "/nonexistent", indexed=1))
    expect(run(*claude_args, "--no-refresh", "sunflower"), sid(1))
    before = snapshot(root)
    expect(run(*codex_args, "--no-refresh", "cedarbridge"))
    expect(run(*codex_args, "--no-refresh", "mapleforest"), sid(1))
    assert snapshot(root) == before

    path.unlink()
    expect(run(*claude_args, "--rebuild"), sid(1))
    expect(run(*codex_args, "--no-refresh", "mapleforest"), sid(1))
    expect(run(*claude_args, "--no-refresh", "mapleforest"))
    expect(run(*codex_args))
    remaining = run(*claude_args, "--no-refresh", "sunflower")
    expect(remaining, sid(1))
    assert remaining["sessions"][0]["agent"] == "claude"
    previous = segments(root)
    expect(run("--rebuild"), sid(1))
    expect_rebuilt(root, previous)
    expect(run(*claude_args, "--no-refresh", "sunflower"), sid(1))

    # An empty live set can still have old records and tombstones on disk.
    claude.unlink()
    expect(run())
    previous = segments(root)
    assert len(previous) == 2
    expect(run("--rebuild", indexed=0))
    expect_rebuilt(root, previous)
    expect(run("--no-refresh"))


def combined(home, run):
    """Same ID, separate stores. Moving a match out of the title changes rank."""
    root = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
    path = codex(home, 1, "quartztrail")
    claude = home / f".claude/projects/project/{sid(1)}.jsonl"
    claude.parent.mkdir(parents=True)
    claude.write_text(json.dumps({"type": "user", "cwd": "/repo/web",
                                  "message": {"content": "sunflower quartztrail"}}) + "\n")
    os.utime(claude, (1784111002,) * 2)

    def order(*args):
        data = run(*args, "quartztrail")
        expect(data, sid(1), sid(1))
        return [row["agent"] for row in data["sessions"]]

    assert order() == ["codex", "claude"]
    codex(home, 1, "different title", "quartztrail")
    assert order() == ["claude", "codex"]
    before = snapshot(root)
    codex(home, 1, "pending title", 1234)
    assert order() == ["claude", "codex"]
    assert snapshot(root) == before
    expect(run("--no-refresh", "pending"))

    codex(home, 1, "pending title")
    rows = path.read_text().splitlines()
    for bad in ({"type": "response_item", "payload": {"role": "assistant", "content": [123]}},
                {"type": "response_item", "payload": 123}, 123):
        path.write_text("\n".join([*rows[:-1], json.dumps(bad)]) + "\n")
        assert order() == ["claude", "codex"]
        assert snapshot(root) == before
        expect(run("--no-refresh", "pending"))

    # An offline top hit must not consume the first page. Cached reads still
    # see both sources, including the last complete Codex reply.
    claude.parents[1].rename(home / "offline")
    page = run("--limit", "1", "quartztrail")
    expect(page, sid(1))
    assert page["sessions"][0]["agent"] == "codex"
    assert order("--no-refresh") == ["claude", "codex"]
    (home / "offline").rename(claude.parents[1])
    codex(home, 1, "pending title", "waterfall")
    with path.open("a") as out:
        for content in (None, [{"type": "output_text"}, {"type": "output_text", "text": None},
                               {"type": "tool", "text": 123}]):
            out.write(json.dumps({"type": "response_item", "payload": {
                "role": "assistant", "content": content}}) + "\n")
    expect(run("waterfall"), sid(1))
    remaining = run("--no-refresh", "quartztrail")
    expect(remaining, sid(1))
    assert remaining["sessions"][0]["agent"] == "claude"

    def user(content):
        return {"type": "user", "message": {"content": content}}

    claude.write_text(json.dumps(user("unpublished")) + '\n{"type":"assistant","message":123}\n')
    expect(run("sunflower"), sid(1))
    expect(run("--no-refresh", "unpublished"))
    empty = [{"type": "text", "text": value} for value in ("", None)]
    rows = [user(empty), user([*empty, {"type": "text", "text": "<command>hiddencommand"}]),
            user("lighthouse")]
    claude.write_text("".join(json.dumps(row) + "\n" for row in rows))
    repaired = run("lighthouse")
    expect(repaired, sid(1))
    assert repaired["sessions"][0]["message_count"] == 1
    expect(run("--no-refresh", "hiddencommand"))
    expect(run("--no-refresh", "sunflower"))


def pi(home, run):
    path = home / ".pi/agent/sessions/--repo-pi--/2026-07-15T10-00-00-000Z_p1.jsonl"
    path.parent.mkdir(parents=True)
    for reply, hit in (("sunrise", "sunrise"), (123, "sunrise"), ("moonlight", "moonlight")):
        rows = [{"type": "session", "id": "p1", "cwd": "/repo/pi"},
                {"type": "message", "message": {"role": "user", "content": "Inspect packages"}},
                {"type": "message", "message": {"role": "assistant", "content": [
                    {"type": "text", "text": reply}]}}]
        path.write_text("".join(json.dumps(row) + "\n" for row in rows))
        expect(run("-a", "pi", hit), "p1")
        expect(run("-a", "pi", "--no-refresh", hit), "p1")
    expect(run("-a", "pi", "--no-refresh", "sunrise"))
    moved = path.parents[1] / "moved" / path.name
    moved.parent.mkdir()
    path.rename(moved)
    intact = moved.read_bytes()
    moved.write_bytes(intact + b'{"type":')
    expect(run("-a", "pi", "--rebuild", "moonlight"), "p1")
    moved.write_bytes(intact)
    expect(run("-a", "pi", "moonlight"), "p1")
    moved.unlink()
    expect(run("-a", "pi"))


def modes(home, run):
    live = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
    fixture = home / "fr-tallyho-v2"
    marker = home / ".fr-fixtures"
    (home / ".claude/projects").mkdir(parents=True)

    def select(root):
        if root == fixture:
            marker.touch()
        else:
            marker.unlink(missing_ok=True)

    for original, other in ((live, fixture), (fixture, live)):
        select(original)
        codex(home, 1, "original")
        expect(run("original"), sid(1))
        before = snapshot(original)
        codex(home, 1, "replacement")
        # Present a valid checkpoint to the opposite mode at its expected path.
        original.rename(other)
        select(other)
        run(reject=True)
        assert snapshot(other) == before
        other.rename(original)
        select(original)
        expect(run("--no-refresh", "original"), sid(1))
        expect(run("replacement"), sid(1))
        expect(run("--no-refresh", "original"))
        original.rename(home / ("saved-" + original.name))


def transitions(home, run):
    """A missing database and a failed scan have different deletion semantics."""
    data = home / "XDG_DATA_HOME/opencode"
    data.mkdir()
    db = data / "opencode.db"
    root = home / "XDG_CACHE_HOME/fast-resume-blood/tallyho-v2"
    args = ("-a", "opencode")
    with closing(sqlite3.connect(db)) as con:
        con.executescript("""
            CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                                    title TEXT, time_created INTEGER, time_updated INTEGER);
            CREATE TABLE session_message(session_id TEXT, type TEXT, seq INTEGER, data TEXT);
            INSERT INTO session_v2 VALUES ('a',NULL,'/repo/db','Notes',10000,11000);
            INSERT INTO session_message VALUES ('a','user',0,'{"text":"mountainside"}');
        """)
    expect(run(*args, "mountainside"), "a")
    before = snapshot(root)

    # A missing store is hidden on live reads and retained in the cache.
    offline = data / "offline.db"
    db.rename(offline)
    expect(run(*args))
    expect(run(*args, "--no-refresh", "mountainside"), "a")
    assert snapshot(root) == before

    base = data / "storage"
    session = base / "session/project/ses_b.json"
    message = base / "message/b/msg_one.json"
    part = base / "part/msg_one/text.json"
    for path, obj in ((session, {"id": "b", "title": "Notes", "directory": "/repo/db"}),
                      (message, {"id": "msg_one", "role": "user"}),
                      (part, {"type": "text", "text": "snowfall"})):
        path.parent.mkdir(parents=True)
        path.write_text(json.dumps(obj))
    # A dangling link is an unavailable database, not consent to switch stores.
    db.symlink_to(data / "missing.db")
    run(*args, reject=True)
    assert snapshot(root) == before
    db.unlink()
    expect(run(*args, "snowfall"), "b")
    expect(run(*args, "--no-refresh"), "b")
    before = snapshot(root)

    for target, bad in ((part, None), (part, {"type": "text", "text": False}),
                        (part, {"type": 123, "text": "snowfall"}),
                        (message, {"id": "msg_one", "role": 123})):
        original = target.read_text()
        target.write_text(json.dumps(bad))
        run(*args, "--rebuild", reject=True)
        assert snapshot(root) == before
        expect(run(*args, "--no-refresh", "snowfall"), "b")
        target.write_text(original)
    part.write_text(json.dumps({"type": "text", "text": "rainstorm"}))
    expect(run(*args, "rainstorm"), "b")
    expect(run(*args, "--no-refresh", "snowfall"))
    offline.rename(db)
    expect(run(*args, "mountainside"), "a")
    expect(run(*args, "--no-refresh"), "a")
    before = snapshot(root)

    # A bad database must preserve its own rows without blocking Codex.
    codex(home, 1, "pendingaddition")
    for i, (role, bad) in enumerate((("user", []), ("user", {"text": 23}),
                                     ("assistant", {"content": [123]}),
                                     ("assistant", {"content": [{"type": 123, "text": "bad"}]}))):
        with closing(sqlite3.connect(db)) as con:
            con.execute("UPDATE session_message SET type=?,data=?", (role, json.dumps(bad)))
            con.commit()
        os.utime(db, (1784112345 + i,) * 2)
        run(*args, reject=True)
        run("--rebuild", reject=True)
        assert snapshot(root) == before
        expect(run(skipped="opencode"), "a", sid(1))
        if i == 0:
            assert snapshot(root) != before
            before = snapshot(root)
        assert snapshot(root) == before
        expect(run("--no-refresh", "mountainside"), "a")
        expect(run("--no-refresh", "pendingaddition"), sid(1))
    with closing(sqlite3.connect(db)) as con:
        con.execute("""UPDATE session_message SET type='assistant',data='{"content":[{"type":"text","text":"riverbank"}]}'""")
        con.executemany("INSERT INTO session_message VALUES ('a','user',?,?)",
                        [(1, '{}'), (2, '{"text":null}')])
        con.commit()
    os.utime(db, (1784112350,) * 2)
    expect(run("riverbank"), "a")
    expect(run("--no-refresh", "mountainside"))
    expect(run("--no-refresh", "pendingaddition"), sid(1))

    with closing(sqlite3.connect(db)) as con:
        con.executescript("""
            CREATE TABLE session AS SELECT * FROM session_v2 WHERE 0;
            INSERT INTO session VALUES ('old',NULL,NULL,'Older',NULL,NULL);
            CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
            CREATE TABLE part(message_id TEXT,time_created INTEGER,data TEXT);
            INSERT INTO message VALUES ('m','old',1,'{"role":"user"}');
            INSERT INTO part VALUES ('m',1,'{"type":"text","text":"birchwood"}');
        """)
        listed = run(*args, "birchwood")
        expect(listed, "old")
        row = listed["sessions"][0]
        assert row["directory"] == "" and row["timestamp"].replace("+00:00", "Z") == "1970-01-01T00:00:00Z", row
        before = snapshot(root)
        for table, bad in (("message", {"role": 123}), ("part", {"type": 123})):
            original, = con.execute(f"SELECT data FROM {table}").fetchone()
            con.execute(f"UPDATE {table} SET data=?", (json.dumps(bad),))
            con.commit()
            run(*args, "--rebuild", reject=True)
            assert snapshot(root) == before
            expect(run(*args, "--no-refresh", "birchwood"), "old")
            con.execute(f"UPDATE {table} SET data=?", (original,))
        con.execute("""UPDATE part SET data='{"type":"text","text":"oakgrove"}'""")
        con.commit()
    expect(run(*args, "oakgrove"), "old")
    expect(run(*args, "--no-refresh", "birchwood"))


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    for check in (refresh, corruption, maintenance, contention, agents, combined, incomplete, pi, modes, transitions):
        with TemporaryDirectory() as tmp:
            home = Path(tmp).resolve()
            run = cli(binary, home)
            if check in (agents, combined, incomplete, pi, modes, transitions):
                check(home, run)
            else:
                (home / ".fr-fixtures").touch()
                (home / ".claude/projects").mkdir(parents=True)
                if check == contention:
                    check(binary, home, run, home / "fr-tallyho-v2")
                else:
                    check(home, run, home / "fr-tallyho-v2")
            print(f"persistent {check.__name__} checks passed")
