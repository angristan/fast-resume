"""Linux synthetic picker refresh checks: python3 -ISB progressive.py ./fr-blood."""

import base64
import ctypes
import fcntl
import json
import os
import pty
import runpy
import select
import shutil
import signal
import sqlite3
import struct
import subprocess
import sys
import tempfile
import termios
import time
from contextlib import closing, contextmanager
from pathlib import Path

pty_helpers = runpy.run_path(str(Path(__file__).with_name("interactive.py")))
guard_refresh = pty_helpers["guard_refresh"]
finish_frame = pty_helpers["finish_frame"]
set_winsize = pty_helpers["set_winsize"]


def setup(home):
    root = home / ".cache/fast-resume-blood/tallyho-v2"
    root.mkdir(parents=True, mode=0o700)
    root.parent.chmod(0o700)
    env = {"HOME": str(home), "TMPDIR": str(home), "TERM": "xterm-256color",
           "PATH": "/nonexistent", "TZ": "UTC", "LANG": "C"}
    if "BLOOD_THREADS" in os.environ:
        env["BLOOD_THREADS"] = os.environ["BLOOD_THREADS"]
    config = {"env": env, "cwd": home}
    # Exclude Tallyho's initial empty manifest from publication counts.
    assert inventory(config) == []
    return root, config


def inventory(config, *args):
    result = subprocess.run([binary, "--json", "--all", *args], **config,
                            stdin=subprocess.DEVNULL, capture_output=True, timeout=30, check=False)
    assert result.returncode == 0, result
    page = json.loads(result.stdout)
    assert page["meta"]["total"] == len(page["sessions"])
    return [row["id"] for row in page["sessions"]]


def transcript(home, name, title, stamp, body="Reply", directory="/repo/web"):
    path = home / f".claude/projects/project/{name}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    rows = [{"type": "user", "cwd": directory, "message": {"content": title}},
            {"type": "assistant", "message": {"content": body}}]
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    os.utime(path, (1784111000 + stamp,) * 2)
    return path


def batch(home):
    # Cross 8 MiB with few files. Four reach the first 1 MiB publication.
    # Scramble timestamps independently of filenames and creation order.
    by_stamp = {}
    for i in range(34):
        name = f"session{i:02}"
        stamp = (i * 13) % 34
        by_stamp[stamp] = name
        transcript(home, name, f"Topic {name}", stamp, "a" + "." * 262144)
    return [by_stamp[t] for t in sorted(by_stamp, reverse=True)]


def watch(root):
    # Python's stdlib has no inotify wrapper. Watch atomic manifest renames
    # instead of guessing when the writer has finished parsing all the inputs.
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(os.O_CLOEXEC)
    if fd < 0:
        raise OSError(ctypes.get_errno(), "inotify_init1")
    if libc.inotify_add_watch(fd, os.fsencode(root), 0x80) < 0:  # IN_MOVED_TO
        os.close(fd)
        raise OSError(ctypes.get_errno(), "inotify_add_watch")
    return os.fdopen(fd, "rb", buffering=0)


def publications(events, timeout=0):
    count = 0
    while select.select([events], [], [], timeout)[0]:
        data = events.read(65536)
        offset = 0
        while offset < len(data):
            _, _, _, size = struct.unpack_from("iIII", data, offset)
            offset += 16
            if data[offset:offset + size].rstrip(b"\0") == b"CURRENT":
                count += 1
            offset += size
        if count:
            timeout = 0
    return count


def interrupt(home):
    root, config = setup(home)
    expected = batch(home)
    with watch(root) as events, subprocess.Popen(
            [binary, "--picker-refresh", "--json", "--limit", "1"], **config,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as writer:
        try:
            assert publications(events, 15) == 1
        finally:
            writer.kill()
            writer.wait(timeout=5)
        cached = inventory(config, "--no-refresh")
        assert cached == expected[:4], cached
        assert inventory(config, "--picker-refresh") == expected
        assert publications(events) == 1
        assert inventory(config, "--no-refresh") == expected
        assert inventory(config) == expected
        assert publications(events) == 0


def database(home):
    path = home / ".local/share/opencode/opencode.db"
    path.parent.mkdir(parents=True)
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                                    title TEXT, time_created INTEGER, time_updated INTEGER);
            CREATE TABLE session_message(session_id TEXT, type TEXT, seq INTEGER, data TEXT);
            INSERT INTO session_v2 VALUES ('alpha',NULL,'/repo/db','Notes',10000,11000),
                                          ('beta',NULL,'/repo/db','Plans',10000,12000);
            INSERT INTO session_message VALUES ('alpha','user',0,'{"text":"mountainside"}'),
                                               ('beta','user',0,'{"text":"riverbank"}');
        """)


def atomic(home, case):
    root, config = setup(home)
    if case in ("delete", "replace", "incomplete", "move"):
        # Reuse an ID across roots/paths so a delete cannot mask the guard.
        name = "session00" if case in ("move", "replace") else "old"
        old = transcript(home, name, "Original", -1)
        if case == "move":
            other = old.parent.with_name("other")
            other.mkdir()
            old = old.rename(other / old.name)
        assert inventory(config) == [old.stem]
        if case == "replace":
            home = home / "alternate"
            config["env"]["CLAUDE_CONFIG_DIR"] = str(home / ".claude")
        elif case == "incomplete":
            old.write_text('{"type":')
        else:
            old.unlink()
    expected = batch(home)
    if case == "incomplete":
        expected.append("old")
    if case == "database":
        database(home)
        expected.extend(["beta", "alpha"])
    flags = [] if case == "json" else ["--picker-refresh"]
    with watch(root) as events:
        actual = inventory(config, *flags)
        assert actual == expected, (case, actual)
        assert publications(events) == 1, case
    assert inventory(config, "--no-refresh") == expected


def mixed_database(home):
    root, config = setup(home)
    database(home)
    path = home / ".local/share/opencode/opencode.db"
    with closing(sqlite3.connect(path)) as db:
        db.executescript("INSERT INTO session_v2 VALUES ('gamma',NULL,'/repo/db','Draft',10000,13000);")
        assert inventory(config) == ["gamma", "beta", "alpha"]
        db.executescript("""
            DELETE FROM session_v2 WHERE id='gamma';
            UPDATE session_message SET data='{' WHERE session_id='alpha';
            UPDATE session_message SET data='{"text":"orchard"}' WHERE session_id='beta';
        """)
        expected = batch(home) + ["gamma", "beta", "alpha"]
        with watch(root) as events:
            assert inventory(config, "--picker-refresh") == expected
            assert publications(events) == 1
            assert inventory(config, "--no-refresh", "orchard") == ["beta"]
            assert inventory(config, "--no-refresh", "mountainside") == ["alpha"]
            assert inventory(config, "--picker-refresh") == expected
            assert publications(events) == 0
            db.executescript("""UPDATE session_message SET data='{"text":"repair"}' WHERE session_id='alpha';""")
            expected.remove("gamma")
            assert inventory(config, "--picker-refresh") == expected
            assert publications(events) == 1
            assert inventory(config, "--no-refresh", "repair") == ["alpha"]


@contextmanager
def terminal(config, *args, agent="claude", expected=None, size=(24, 120)):
    reap_refresh = guard_refresh()
    master, slave = pty.openpty()
    output = bytearray()

    def wait_for(needle, *also, partial=False):
        start = len(output)
        deadline = time.monotonic() + 5
        while any(output.find(marker, start) < 0 for marker in (needle, *also)):
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
                raise AssertionError(((needle, *also), proc.poll(), output[-600:]))
            output.extend(os.read(master, 16384))
        if not partial:
            finish_frame(master, output)

    try:
        original = termios.tcgetattr(slave)
        set_winsize(slave, size)
        proc = subprocess.Popen([binary, "-a", agent, *args], **config,
                                stdin=slave, stdout=slave, stderr=slave)
        try:
            yield master, proc, wait_for
            wait_for(b"\x1b[?1049l")
            assert proc.wait(timeout=5) == 0, output[-600:]
            assert termios.tcgetattr(slave) == original
            while select.select([master], [], [], 0)[0]:
                output.extend(os.read(master, 16384))
            if "--print-command" in args:
                assert b"\x1b]52;" not in output, "unexpected clipboard write"
                tail = output.rsplit(b"\x1b[?1049l", 1)[-1]
                command = expected or ["claude", "--resume", "chosen"]
                assert json.dumps(command, separators=(",", ":")).encode() in tail, tail[-600:]
        finally:
            if proc.poll() is None:
                os.write(master, b"\x03")
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            reap_refresh()
    finally:
        os.close(master)
        os.close(slave)


def selection_loss(home, change):
    root, config = setup(home)
    original = transcript(home, "previous", "Original choice", 0)
    assert inventory(config) == ["previous"]
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(config, "--print-command") as (master, _, wait_for):
            wait_for(b"Original choice")
            if change == "displaced":
                # Leave the old row in the index, below the first 100 hits.
                for i in range(100):
                    transcript(home, f"extra{i}", f"Extra {i}", i + 1)
            elif change == "removed":
                original.unlink()
            else:
                # The same session now resumes in another working directory.
                transcript(home, "previous", "New location", 103, directory="/repo/new")
            transcript(home, "chosen", "Second row", 101)
            if change != "directory":
                transcript(home, "unwanted", "First row", 102)
            fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Results changed", b"refreshed:")
            # A stray copy emits OSC 52; a stray Enter returns "unwanted".
            # Only explicit navigation should re-enable the final Enter.
            os.write(master, b"\x19\r\x1b[B")
            wait_for(b"Second row")
            os.write(master, b"\r")


def permission_change(home):
    root, config = setup(home)
    sid = "00000000-0000-4000-8000-000000000001"
    path = home / f".codex/sessions/2026/06/28/rollout-2026-06-28T12-00-00-{sid}.jsonl"
    path.parent.mkdir(parents=True)
    rows = [{"type": "session_meta", "payload": {"id": sid, "cwd": "/repo/api"}},
            {"type": "event_msg", "payload": {"type": "user_message", "message": "Original mode"}}]
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    assert inventory(config) == [sid]
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        expected = ["codex", "--dangerously-bypass-approvals-and-sandbox", "resume", sid]
        with terminal(config, "--print-command", agent="codex", expected=expected) as (master, _, wait_for):
            wait_for(b"Original mode")
            with path.open("a") as out:
                print(json.dumps({"type": "turn_context", "payload": {"approval_policy": "never",
                                  "sandbox_policy": {"type": "danger-full-access"}}}), file=out)
            fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Results changed", b"refreshed:")
            # The wheel report belongs to the old split view. Ctrl-P
            # removes the preview before the report can be interpreted.
            # Neither a wheel event nor a queued arrow may select the
            # replacement before the new layout has been painted.
            os.write(master, b"\x10\x1b[<64;90;8M\x19\r\x1b[<65;3;8M\x19\r\x1b[A\x19\r\x1bOP")
            wait_for(b"Keyboard shortcuts", b"closes this help")
            os.write(master, b"\x1bOP")
            # Closing the dialog repaints only the covered end of the
            # warning. At this width, it replaces the keyboard hints.
            wait_for(b"Up/Down or click.")
            # Copy and Enter stay disabled until a deliberate reselection.
            os.write(master, b"\x19\r\x1b[A")
            wait_for(b"Enter")
            os.write(master, b"\r")


def scoped_refresh(home, edit):
    root, config = setup(home)
    transcript(home, "chosen", "Healthy source", 0)
    db = home / ".local/share/opencode/opencode.db"
    db.parent.mkdir(parents=True)
    db.write_bytes(b"corrupt header" * 100)
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(config, "--print-command") as (master, _, wait_for):
            wait_for(b"refreshing session stores")
            if edit:
                # The visible filter changes, but only the original -a
                # scope can recover the session from the healthy store.
                os.write(master, b"agent:codex ")
                wait_for(b"codex")
            fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Only", b"opencode:", b"corrupt")
            if edit:
                os.write(master, b"\x15")
                wait_for(b"Healthy source")
            os.write(master, b"\r")
    assert inventory(config, "-a", "claude", "--no-refresh") == ["chosen"]


def requested_failure(home):
    _, config = setup(home)
    database(home)
    assert inventory(config) == ["beta", "alpha"]
    # The first failed store is Claude. A successful Codex update must
    # neither mask OpenCode's failure nor suppress its scoped retry.
    (home / ".local/share/opencode/opencode.db").write_bytes(b"corrupt header" * 100)
    bad = home / ".claude/projects"
    bad.parent.mkdir()
    bad.write_text("unavailable")
    sid = "00000000-0000-4000-8000-000000000001"
    path = home / f".codex/sessions/rollout-{sid}.jsonl"
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"type": "event_msg", "payload": {"type": "user_message", "message": "Healthy"}}) + "\n")
    with terminal(config, agent="opencode", size=(24, 160)) as (master, _, wait_for):
        wait_for(b"opencode:", b"corrupt", b"refresh failed")
        os.write(master, b"\x03")
    assert inventory(config, "-a", "codex", "--no-refresh") == [sid]
    assert inventory(config, "-a", "opencode", "--no-refresh") == ["beta", "alpha"]


def pinned_partial_refresh(home):
    root, config = setup(home)
    transcript(home, "chosen", "Cached Claude", 0)
    assert inventory(config) == ["chosen"]
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(config, size=(24, 160)) as (master, _, wait_for):
            wait_for(b"Cached Claude", b"waiting for another refresh")
            os.write(master, b"\r")
            wait_for(b"Resume session")
            # Keep the confirmation open through both attempts. The
            # requested store fails, but the first child can commit Codex.
            project = home / ".claude/projects"
            project.rename(home / "offline")
            project.write_text("unavailable")
            sid = "00000000-0000-4000-8000-000000000001"
            path = home / f".codex/sessions/rollout-{sid}.jsonl"
            path.parent.mkdir(parents=True)
            path.write_text(json.dumps({"type": "event_msg", "payload": {
                "type": "user_message", "message": "Published while pinned"}}) + "\n")
            fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Refresh failed", b"claude:", b"I/O error")
            os.write(master, b"\x1b")
            wait_for(b"\x1b[")
            os.write(master, b"agent:codex ")
            wait_for(b"Published while pinned")
            os.write(master, b"\x03")


def refresh_diagnostics(home):
    root, config = setup(home)
    batch(home)
    # The internal child has a separate, bounded progress channel. Its
    # final report and public --json output are each a single JSON value.
    result = subprocess.run([binary, "--picker-refresh", "--picker-report", "--json"], **config,
                            stdin=subprocess.DEVNULL, capture_output=True, timeout=30, check=True)
    report = json.loads(result.stdout)
    assert set(report) == {"elapsed", "changed", "deleted"}
    assert report["changed"] == 34 and report["deleted"] == 0 and report["elapsed"] > 0
    lines = result.stderr.splitlines()
    assert all(line.startswith(b"fr-progress ") and len(line) < 512 for line in lines)
    assert len(lines) < 32 and all(json.loads(line.split(b" ", 1)[1]) for line in lines)
    assert b'"written":4' in result.stderr and b'"changed":34' in result.stderr
    assert os.fsencode(home) not in result.stderr and b"Topic" not in result.stderr

    # Make the child wait on each lock in turn. Input and the previous
    # snapshot must remain usable while the phase shown in the header changes.
    with (root / "REFRESH").open("rb") as refresh, (root / "LOCK").open("rb") as lock:
        fcntl.flock(refresh, fcntl.LOCK_EX)
        with terminal(config, size=(24, 160)) as (master, _, wait_for):
            wait_for(b"waiting for another refresh")
            fcntl.flock(lock, fcntl.LOCK_EX)
            fcntl.flock(refresh, fcntl.LOCK_UN)
            wait_for(b"reading index")
            os.write(master, b"session23")
            wait_for(b"session23")
            fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"refreshed:")
            os.write(master, b"\x03")


def all_stores(home):
    _, config = setup(home)
    transcript(home, "chosen", "Healthy source", 0)
    database(home)
    with terminal(config, "--print-command") as (master, _, wait_for):
        wait_for(b"Healthy source", b"refreshed:")
        os.write(master, b"\r")
    assert inventory(config, "-a", "opencode", "--no-refresh") == ["beta", "alpha"]


def invalid_copy(home, name, directory):
    _, config = setup(home)
    transcript(home, name, "Unsafe target", 2, directory=directory)
    transcript(home, "chosen", "Safe target", 1)
    assert inventory(config) == [name, "chosen"]
    with terminal(config, "--print-command", "--no-refresh") as (master, _, wait_for):
        wait_for(b"Unsafe target")
        os.write(master, b"\x19")
        wait_for(b"Invalid")
        os.write(master, b"\x1b[B")
        wait_for(b"Safe target")
        os.write(master, b"\r")


def until(predicate):
    deadline = time.monotonic() + 5
    while not predicate():
        assert time.monotonic() < deadline, "picker or refresh child did not change state"
        time.sleep(0.01)


def refresh_child(proc, previous=None):
    # A child can appear here before exec, while posix_spawn still blocks
    # the picker. Wait for the refresh command before stopping either side.
    children = Path(f"/proc/{proc.pid}/task/{proc.pid}/children")
    until(lambda: (ids := children.read_text().split()) and str(previous) not in ids)
    child, = map(int, children.read_text().split())
    argv = Path(f"/proc/{child}/cmdline")
    until(lambda: b"--picker-refresh" in argv.read_bytes().split(b"\0"))
    if previous is not None:
        assert argv.read_bytes().split(b"\0")[-3:] == [b"--agent", b"claude", b""]
    return children, child


def first_paint(home):
    root, config = setup(home)
    # Force the first show to block on the Linux PTY output queue. Reading
    # just the header leaves most of this preview in the pending write.
    transcript(home, "chosen", "Cached session", 0, "abcdefg." * 16000)
    assert inventory(config) == ["chosen"]
    program = home / "picker"
    shutil.copyfile(binary, program)
    program.chmod(0o700)
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(dict(config, executable=program), "--print-command",
                      size=(400, 480)) as (master, proc, wait_for):
            wait_for(b"refreshing session stores", partial=True)
            children = Path(f"/proc/{proc.pid}/task/{proc.pid}/children")
            assert not children.read_text().strip(), "spawned before first show completed"
            # Neither action may use a result before the first full paint.
            os.write(master, b"\x19\r")
            # Both self-spawns now fail. Keep the cached row usable.
            program.chmod(0o600)
            wait_for(b"Refresh failed", b"could not start")
            os.write(master, b"\r")


def contended_start(home, fail_refresh):
    root, config = setup(home)
    transcript(home, "chosen", "Cached session", 0)
    assert inventory(config) == ["chosen"]
    with (root / "LOCK").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(config, "--print-command") as (master, proc, wait_for):
            try:
                wait_for(b"refreshing session stores")
                _, child = refresh_child(proc)
                if fail_refresh:
                    # The normal child and the scoped retry both block on
                    # the lease. Losing both must still allow a cached read.
                    os.kill(child, signal.SIGKILL)
                    _, retry = refresh_child(proc, child)
                    os.kill(retry, signal.SIGKILL)
                    wait_for(b"Refresh failed", b"stopped unexpectedly")
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Cached session")
            os.write(master, b"\r")


def contended_reload(home):
    root, config = setup(home)
    transcript(home, "chosen", "Original choice", 0, "Hidden orchard")
    transcript(home, "other", "Other session", 1)
    assert inventory(config) == ["other", "chosen"]
    with (root / "REFRESH").open("rb") as refresh, (root / "LOCK").open("rb") as lock:
        fcntl.flock(refresh, fcntl.LOCK_EX)
        with terminal(config, "--print-command") as (master, proc, wait_for):
            wait_for(b"Other session")
            children, child = refresh_child(proc)
            transcript(home, "new", "Latest choice", 2, "orchard")
            # Let the child publish and exit, then simulate another writer
            # taking LOCK before the picker can reload the final generation.
            os.kill(proc.pid, signal.SIGSTOP)
            try:
                until(lambda: "State:\tT" in Path(f"/proc/{proc.pid}/status").read_text())
                fcntl.flock(refresh, fcntl.LOCK_UN)
                until(lambda: "State:\tZ" in Path(f"/proc/{child}/status").read_text())
                fcntl.flock(lock, fcntl.LOCK_EX)
            finally:
                os.kill(proc.pid, signal.SIGCONT)
            try:
                until(lambda: not children.read_text().strip())
                os.write(master, b"orchard")
                wait_for(b"Hidden")
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)
            wait_for(b"Latest")
            os.write(master, b"\r")


def published_batch(home):
    root, config = setup(home)
    transcript(home, "previous", "Cached result", -1)
    assert inventory(config) == ["previous"]
    newest = batch(home)[0]
    with (root / "REFRESH").open("rb") as refresh, (root / "LOCK").open("rb") as lock:
        fcntl.flock(refresh, fcntl.LOCK_EX)
        command = ["claude", "--resume", newest]
        with terminal(config, "--print-command", expected=command) as (master, proc, wait_for):
            wait_for(b"Cached result")
            children, child = refresh_child(proc)
            with watch(root) as events:
                fcntl.flock(refresh, fcntl.LOCK_UN)
                assert publications(events, 15) == 1
                # Let the picker read the first batch but prevent the child
                # from publishing the rest until the queued Enter is handled.
                fcntl.flock(lock, fcntl.LOCK_SH)
                try:
                    wait_for(f"Topic {newest}".encode())
                    os.write(master, newest.encode() + b"\r")
                    wait_for(b"press again")
                    assert str(child) in children.read_text().split()
                    assert publications(events) == 0
                finally:
                    fcntl.flock(lock, fcntl.LOCK_UN)
                wait_for(b"refreshed:")
                assert publications(events) == 1
                os.write(master, b"\r")


def picker(home):
    root, config = setup(home)
    original = transcript(home, "pinned", "First choice", 0)

    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with terminal(config) as (master, proc, wait_for):
            stopped = None
            try:
                wait_for(b"refreshing session stores")
                children, child = refresh_child(proc)
                # Keep the child alive while an independent writer publishes.
                # Only the picker's periodic generation check can show this row.
                os.kill(child, signal.SIGSTOP)
                stopped = child
                status = Path(f"/proc/{child}/status")
                until(lambda: "State:\tT" in status.read_text())
                fcntl.flock(lock, fcntl.LOCK_UN)
                assert inventory(config) == ["pinned"]
                wait_for(b"First choice")
                os.write(master, b"\x19")
                wait_for(b"Copy command")

                # Remove the selected ID. Even after reaping the child the
                # pending copy must still target the command shown to the user.
                original.unlink()
                transcript(home, "other", "New choice", 1)
                os.kill(child, signal.SIGCONT)
                stopped = None
                until(lambda: not children.read_text().strip())
                wait_for(b"close dialog to load")
                assert inventory(config, "--no-refresh") == ["other"]
                os.write(master, b"N")
                command = b"cd -- '/repo/web' && 'claude' '--resume' 'pinned'"
                wait_for(b"\x1b]52;c;" + base64.b64encode(command) + b"\x07")
                os.write(master, b"\x03")
            finally:
                if stopped is not None and proc.poll() is None:
                    os.kill(stopped, signal.SIGCONT)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        interrupt(Path(tmp))
    for case in ("json", "delete", "replace", "move", "incomplete", "database"):
        with tempfile.TemporaryDirectory() as tmp:
            atomic(Path(tmp), case)
    for check, args in [(first_paint, ()), (picker, ()), (published_batch, ()),
                        (contended_start, (False,)), (contended_start, (True,)),
                        (contended_reload, ()), (refresh_diagnostics, ()),
                        (selection_loss, ("removed",)), (selection_loss, ("displaced",)),
                        (selection_loss, ("directory",)), (permission_change, ()),
                        (all_stores, ()), (mixed_database, ()), (requested_failure, ()), (pinned_partial_refresh, ()),
                        (scoped_refresh, (False,)), (scoped_refresh, (True,)), (invalid_copy, ("-bad", "/repo/web")),
                        (invalid_copy, ("relative", "relative/path"))]:
        with tempfile.TemporaryDirectory() as tmp:
            check(Path(tmp), *args)
    print("progressive refresh checks passed")
