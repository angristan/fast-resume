"""PTY checks for the persistent picker: python3 -ISB preview_test.py ./fr-blood."""

import fcntl
import json
import os
import pty
import runpy
import select
import subprocess
import sys
import tempfile
import termios
import time
import zlib
from contextlib import contextmanager
from pathlib import Path

pty_helpers = runpy.run_path(str(Path(__file__).with_name("interactive.py")))
guard_refresh = pty_helpers["guard_refresh"]
finish_frame = pty_helpers["finish_frame"]
set_winsize = pty_helpers["set_winsize"]
DOWN = b"\x1b[B"
UP = b"\x1b[A"
SCROLL_UP = b"\x1b+"
SCROLL_DOWN = b"\x1b-"
EXIT_SCREEN = b"\x1b[?1049l"


def transcript(home, name, stamp, body):
    path = home / f".claude/projects/project/{name}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    rows = [
        {"type": "user", "cwd": str(home), "message": {"content": f"Review {name}"}},
        {"type": "assistant", "message": {"content": body}},
    ]
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    os.utime(path, (stamp, stamp))


@contextmanager
def picker(command, home, env, *args, size=(24, 120)):
    reap_refresh = guard_refresh()
    master, slave = pty.openpty()
    proc = None
    output = bytearray()

    def expect(needle, keys=b"", *, also=()):
        # Look only at output produced since this action. The renderer sends
        # cell differences, so use markers that differ at every position.
        start = len(output)
        if keys:
            assert os.write(master, keys) == len(keys)
        deadline = time.monotonic() + 8
        while any(output.find(marker, start) < 0 for marker in (needle, *also)):
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
                raise AssertionError(
                    f"waiting for {(needle, *also)!r} after {keys!r}, exit={proc.poll()}, "
                    f"terminal tail={bytes(output[-800:])!r}"
                )
            output.extend(os.read(master, 16384))
        return bytes(output[start:])

    def finish(session=None):
        finish_frame(master, output)
        expect(EXIT_SCREEN, b"\r" if session else b"\x03")
        assert proc.wait(timeout=5) == 0, bytes(output[-800:])
        while select.select([master], [], [], 0)[0]:
            output.extend(os.read(master, 16384))
        assert termios.tcgetattr(slave) == original, "picker left terminal modes changed"
        tail = bytes(output).rsplit(EXIT_SCREEN, 1)[1]
        commands = [line for line in tail.splitlines() if b'["' in line]
        if session:
            expected = json.dumps(["claude", "--resume", session], separators=(",", ":")).encode()
            assert len(commands) == 1 and expected in commands[0], (expected, tail)
        else:
            assert not commands, tail

    try:
        original = termios.tcgetattr(slave)
        set_winsize(slave, size)
        proc = subprocess.Popen(
            [*command, "--print-command", "--no-images", "--theme", "dark", *args],
            cwd=home, env=env, stdin=slave, stdout=slave, stderr=slave,
        )
        yield expect, finish
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)
        reap_refresh()


def stored_preview(root, marker):
    # Find the one compressed record by its synthetic contents, independently
    # of segment names, row order, metadata layout and compression level.
    for path in root.iterdir():
        if not path.is_file():
            continue
        data = path.read_bytes()
        offset = data.find(b"\x1f\x8b\x08")
        while offset >= 0:
            try:
                record = zlib.decompress(data[offset:], wbits=31)
            except zlib.error:
                pass
            else:
                if marker in record:
                    return path, offset
            offset = data.find(b"\x1f\x8b\x08", offset + 1)
    raise AssertionError(f"no gzip stored preview containing {marker!r} in {root}")


def check_lazy(command, home, env, root):
    path, offset = stored_preview(root, b"DEEPANCHOR")
    with picker(command, home, env, "--no-refresh") as (expect, finish):
        first = expect(b"quit")
        assert b"ALPHA" in first and b"BRAVO" not in first, first[-800:]
        # Damage only the unselected record *after* opening the reader. A
        # picker that eagerly decoded every preview will show stale text.
        with path.open("r+b", buffering=0) as segment:
            try:
                os.pwrite(segment.fileno(), b"\0", offset)
                expect(b"unavailable", DOWN)
            finally:
                os.pwrite(segment.fileno(), b"\x1f", offset)
        expect(b"ALPHA", UP)
        expect(b"BRAVO", DOWN)
        expect(b"DEEPANCHOR", SCROLL_DOWN * 40)
        expect(b"ALPHA", UP)
        expect(b"DEEPANCHOR", b"deepanchor")
        # The assistant text arrives several frames before the header at offset zero.
        expect(b"BRAVO", SCROLL_UP * 40, also=(b"claude  ",))
        # A cursor move, a no-op delete and help keep manual scroll.
        expect(b"Keyboard shortcuts", b"\x1b[D\x1b[C\x1b[3~\x1bOP")
        expect(b"BRAVO", b"\x1bOP")
        expect(b"DEEPANCHOR", b"\x15deepancor")
        expect(b"BRAVO", b"\x1b[<64;80;8M" * 40, also=(b"claude  ",))
        expect(b"DEEPANCHOR", b"\x1b[<65;80;8M" * 40)
        expect(b"BRAVO", b"\x15title:target")
        finish("target")


def check_best_passage(command, home, env):
    # Immediately below the split threshold, leave all 12 stacked preview rows.
    with picker(command, home, env, "--no-refresh", "sapphire", size=(26, 115)) as (expect, finish):
        first = expect(b"quit")
        assert b"DENSE" in first and b"ISOLATED" not in first, first[-800:]
        expect(b"ISOLATED", SCROLL_UP * 40, also=(b"claude  ",))
        expect(b"TAIL", SCROLL_DOWN * 80)
        expect(b"No sessions found", b"\x15missingzzzzz")
        expect(b"DENSE", b"\x15sapphire")
        finish("cluster")


def check_scrolled_refresh(command, home, env, root):
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with picker(command, home, env, "deepanchor") as (expect, finish):
            expect(b"DEEPANCHOR")
            expect(b"BRAVO", SCROLL_UP * 40, also=(b"claude  ",))
            transcript(home, "target", 1784111003, "ZULUS\n" + "long transcript line\n" * 100 + "DEEPANCHOR")
            fcntl.flock(lock, fcntl.LOCK_UN)
            expect(b"ZULUS", also=(b"refreshed: 2 sessions, 1 changed",))
            finish("target")


def check_refresh(command, home, env, root, reorder):
    with (root / "REFRESH").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with picker(command, home, env) as (expect, finish):
            first = expect(b"quit")
            assert b"refreshing session stores" in first and b"ALPHA" in first, first[-800:]
            expect(b"ZULUS" if reorder else b"BRAVO", DOWN)
            if reorder:
                # The target moves from second to third. Resetting to the
                # first hit and retaining the old row number both fail.
                transcript(home, "inserted", 1784111030, "FOXTROT")
                transcript(home, "target", 1784111001, "ECHO")
                marker = b"ECHO"
            else:
                # Same id, title, width and ordinal, different generation.
                transcript(home, "target", 1784111002, "ZULUS replacement")
                marker = b"ZULUS"
            fcntl.flock(lock, fcntl.LOCK_UN)
            report = b"refreshed: 3 sessions, 2 changed" if reorder else b"refreshed: 2 sessions, 1 changed"
            expect(marker, also=(report,))
            finish("target")


def check(binary, reorder):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        cache = home / "cache"
        env = {"HOME": str(home), "XDG_CACHE_HOME": str(cache),
               "PATH": str(home / "bin"), "TERM": "xterm-256color"}
        if "BLOOD_THREADS" in os.environ:
            env["BLOOD_THREADS"] = os.environ["BLOOD_THREADS"]
        command = [binary, "--agent", "claude"]
        root = cache / "fast-resume-blood/tallyho-v2"
        transcript(home, "top", 1784111020, "ALPHA")
        transcript(home, "target", 1784111000, "BRAVO\n" + "long transcript line\n" * 100 + "DEEPANCHOR")

        def inventory(*args):
            result = subprocess.run([*command, "--json", *args], cwd=home, env=env,
                                    stdin=subprocess.DEVNULL, capture_output=True, timeout=10, check=False)
            assert result.returncode == 0, result.stderr
            return [row["id"] for row in json.loads(result.stdout)["sessions"]]

        before = inventory()
        assert before == ["top", "target"], before
        if not reorder:
            check_lazy(command, home, env, root)
        if reorder:
            check_scrolled_refresh(command, home, env, root)
        check_refresh(command, home, env, root, reorder)
        after = inventory("--no-refresh")
        expected = ["inserted", *before] if reorder else before
        assert after == expected, (expected, after)
        if not reorder:
            filler = "many other words\n" * 70
            transcript(home, "cluster", 1784111040,
                       f"ISOLATED sapphire\n{filler}DENSE sapphire sapphire sapphire\n{filler}TAIL")
            assert inventory()[0] == "cluster"
            check_best_passage(command, home, env)
            # One soft-wrapped line, with the only match past the 512 KiB budget.
            transcript(home, "long", 1784111050, "START " + "猫é " * 90000 + "LIGHTHOUSE END")
            assert inventory()[0] == "long"
            with picker(command, home, env, "--no-refresh", "lighthose") as (expect, finish):
                first = expect(b"quit")
                assert b"LIGHTHOUSE" in first and b"START" not in first, first[-800:]
                expect(b"START", b"\x15agent:claude")
                finish("long")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    check(binary, reorder=False)
    check(binary, reorder=True)
    print("Persistent picker preview checks passed")
