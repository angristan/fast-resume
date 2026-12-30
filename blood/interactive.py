"""Drive the Blood picker through a private pseudo-terminal."""

import base64
import ctypes
import fcntl
import json
import os
import pty
import re
import runpy
import select
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path


def set_winsize(fd, size):
    if hasattr(termios, "tcsetwinsize"):
        termios.tcsetwinsize(fd, size)
    else:
        # Python 3.9 and 3.10: rows, columns, then the two pixel dimensions.
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", *size, 0, 0))


def guard_refresh():
    # These standalone tests run one picker at a time. Its refresh uses a
    # separate process group, so killing a stuck picker can leave it behind.
    if sys.platform != "linux":
        return lambda: None
    children = Path(f"/proc/self/task/{os.getpid()}/children")
    assert not children.read_text().strip()
    if ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
        raise RuntimeError("cannot adopt abandoned refresh children")

    def reap():
        # Called after waiting for the picker. Only an adopted child of
        # this test is eligible; an uncollected child keeps its PID.
        adopted = list(map(int, children.read_text().split()))
        for pid in adopted:
            if os.waitpid(pid, os.WNOHANG)[0] == 0:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
        if adopted and sys.exc_info()[0] is None:
            raise AssertionError("picker left a refresh child behind")

    return reap


def finish_frame(master, output):
    # A match may be in the first chunk of a blocked terminal write.
    # Drain the rest before simulating a fresh user action.
    deadline = time.monotonic() + 2
    while select.select([master], [], [], 0.01)[0]:
        assert time.monotonic() < deadline, "terminal output did not settle"
        output.extend(os.read(master, 16384))


def guarded(data, action=b"\r"):
    # The first action is in the same PTY write as the edit. The picker
    # must refuse it and paint the new results before accepting a fresh key.
    return [(data + action, b"press again"), (action, None)]


def exercise(binary, home, keys, command, size=(24, 96), args=None, ready=None, copy=None, blocked=False,
             release=None, handoff=False, status=0, display=None, frames=None):
    reap_refresh = guard_refresh()
    master, slave = pty.openpty()
    original = termios.tcgetattr(slave)
    set_winsize(slave, size)
    args = ["--fixtures", home] if args is None else args
    # Keep macOS pbcopy and host clipboard owners out of the tests. The
    # only local displays below are synthetic Linux sessions with a stub.
    env = {"HOME": str(home), "TERM": "xterm-256color", "PATH": str(home / "bin")}
    env.update(display or {"SSH_TTY": "/synthetic"})
    if "BLOOD_THREADS" in os.environ:
        env["BLOOD_THREADS"] = os.environ["BLOOD_THREADS"]
    proc = subprocess.Popen([binary, *args], stdin=slave, stdout=slave, stderr=slave, env=env)
    output = bytearray()
    elapsed = []

    def wait_for(needle):
        deadline = time.monotonic() + 5
        start = len(output)
        while needle not in output[start:]:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
                raise AssertionError((needle, proc.poll(), repr(output[-600:])))
            output.extend(os.read(master, 16384))

    try:
        wait_for(ready or (b"quit" if size[1] >= 85 else b"Enter"))
        if blocked and sys.platform == "linux":
            path = Path(f"/proc/{proc.pid}/task/{proc.pid}/children")
            deadline = time.monotonic() + 5
            while not (children := path.read_text().split()):
                assert time.monotonic() < deadline, "refresh child did not start"
                time.sleep(0.01)
            assert len(children) == 1
        if release is not None:
            fcntl.flock(release, fcntl.LOCK_UN)
            wait_for(b"refreshed:")
        previous = None
        offset = 0
        for data, expected in keys:
            # Replace a worker search as soon as the edit is echoed.
            if previous != b"component":
                finish_frame(master, output)
            if frames is not None:
                frames.append(bytes(output[offset:]))
                offset = len(output)
            previous = expected
            start = time.perf_counter_ns()
            if callable(data):
                data()
            elif isinstance(data, tuple):
                set_winsize(slave, data)
                os.kill(proc.pid, signal.SIGWINCH)
            else:
                os.write(master, data)
            if expected:
                wait_for(expected)
                elapsed.append((time.perf_counter_ns() - start) / 1e6)
        assert proc.wait(timeout=5) == status, (proc.returncode, repr(output[-600:]))
        if handoff:
            assert (home / "pid").read_text().strip() == str(proc.pid)
        if blocked and sys.platform == "linux":
            assert not Path(f"/proc/{children[0]}").exists()
        while select.select([master], [], [], 0)[0]:
            output.extend(os.read(master, 16384))
        if frames is not None:
            frames.append(bytes(output[offset:]))
        assert termios.tcgetattr(slave) == original
        if copy:
            assert output.count(b"\x1b]52;") == 1
            assert b"\x1b]52;c;" + base64.b64encode(copy) + b"\x07" in output
        else:
            assert b"\x1b]52;" not in output
        if b"\x1b]22;pointer" in output:
            assert output.rfind(b"\x1b]22;default") > output.rfind(b"\x1b]22;pointer")
        assert b"\x1b[?1049l" in output
        tail = bytes(output).split(b"\x1b[?1049l")[-1]
        if command:
            assert json.dumps(command, separators=(",", ":")).encode() in tail, repr(tail)
        else:
            assert b'["' not in tail
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)
        reap_refresh()
    return elapsed


def artwork_navigation(binary, home):
    # All six demo results fit. Moving between agents changes just the
    # preview logo. A terminal supporting mode 2026 reports it as reset.
    begin, end = b"\x1b[?2026h", b"\x1b[?2026l"
    down, up, toggle = b"\x1b[B", b"\x1b[A", b"\x10"
    keys = [(b"\x1b[?2026;2$y" + down, end), (up, end), (toggle, end),
            (down, end), (toggle, end), ((33, 160), end),
            (b"\x1bOP", end), (b"\x1bOP", end), (b"\x03", None)]
    frames = []
    exercise(binary, home, keys, None, size=(32, 160), args=["--demo"],
             display={"TERM_PROGRAM": "rex"}, ready=b"\x1b_Ga=T,", frames=frames)
    initial, forward, back, hide, hidden, show, resize, help_open, restored, cleanup = frames
    upload = re.compile(rb"a=T,f=100,i=(\d+),")
    release = re.compile(rb"a=d,d=I,i=(\d+),")
    uploads = sorted(upload.findall(initial))
    assert len(uploads) == len(set(uploads)) == 3
    for frame in frames[1:-1]:
        assert frame.startswith(begin) and frame.endswith(end)
        assert frame.count(begin) == frame.count(end) == 1
    for frame in (forward, back, hide, hidden, show):
        assert b"a=T," not in frame and b"d=I," not in frame
    preview = re.compile(rb"a=p,i=(\d+),p=(\d+),c=8,r=4,")
    (first, slot), = preview.findall(initial)
    (second, other), = preview.findall(forward)
    assert first != second and slot == other and int(slot) != 0
    for frame, old, new in ((forward, first, second), (back, second, first)):
        assert frame.count(b"\x1b_G") == 2
        assert b"a=d,d=i,i=" + old + b",p=" + slot + b"," in frame
        assert preview.findall(frame) == [(new, slot)]
    assert hide.count(b"\x1b_G") == 1 and b"a=d,d=i," in hide
    assert b"\x1b_G" not in hidden
    assert show.count(b"\x1b_G") == 1 and preview.findall(show) == [(second, slot)]
    # Even a height-only resize can discard placements. A dialog covers
    # the graphics until it closes. Exit must free every remaining PNG.
    for frame in (resize, help_open, cleanup):
        assert sorted(release.findall(frame)) == uploads
    assert not upload.search(help_open)
    for frame in (resize, restored):
        assert sorted(upload.findall(frame)) == uploads
        assert preview.findall(frame) == [(second, slot)]

    # Five rows fit here. Crossing the bottom of the viewport changes
    # all five row placements and the preview, but keeps the three tabs.
    frames = []
    keys = [(b"\x1b[?2026;0$y" + down, b"a=p,"), *[(down, b"a=p,")] * 4, (b"\x03", None)]
    exercise(binary, home, keys,
             None, size=(24, 96), args=["--demo", "--theme", "dark"],
             display={"TERM": "xterm-rex"}, ready=b"\x1b_Ga=T,", frames=frames)
    initial, scroll = frames[0], frames[-2]
    assert b"\x1b[?2026$p" in initial and b"\x1b]11;?" not in initial
    assert begin not in scroll and end not in scroll
    assert not upload.search(scroll) and not release.search(scroll)
    assert scroll.count(b"a=d,d=i,") == scroll.count(b"a=p,") == 6
    assert not re.search(rb"\x1b\[[\d;]*[STr]", scroll)

    # In a narrow window, clearing the first icon's highlight can erase
    # the entire rest of its row, including the other two inline logos.
    for mode in ("iterm2", "sixel"):
        frames = []
        exercise(binary, home, [(b"\t", b"\x1b[5;"), (b"\x1b[Z", b"\x1b[5;"), (b"\x03", None)],
                 None, size=(16, 24), args=["--demo", "--image-protocol", mode], frames=frames)
        tabs = re.compile(rb"\x1b\[5;\d+H\x1b(?:P0;1;0q|\]1337;File=)")
        assert len(tabs.findall(frames[0])) == 3
        assert tabs.findall(frames[2]) == tabs.findall(frames[0])


def artwork_detection(binary, home, logos):
    probe = b"\x1b_Gi=31337,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\"
    ok = b"\x1b_Gi=31337;OK\x1b\\"
    da = b"\x1b[?62;4;9c"
    sync, begin, end = b"\x1b[?2026;2$y", b"\x1b[?2026h", b"\x1b[?2026l"
    kitty, inline, sixel = b"\x1b_Ga=T,", b"\x1b]1337;File=", b"\x1bP0;1;0q"
    quit_key = (b"\x03", None)

    def replay(*keys, options=(), display=None):
        frames = []
        exercise(binary, home, [*keys, quit_key], None, size=(32, 160),
                 args=["--demo", *options], display=display, frames=frames)
        return frames

    # Start with text. A split Kitty reply can upgrade a previous DA1
    # choice. The replacement and subsequent navigation each get one frame.
    frames = replay((sync + da, end), (ok[:9], None), (ok[9:], end),
                    (ok + b"\x1b[B", end), options=("--theme", "dark"))
    first, fallback, partial, upgrade, down, cleanup = frames
    assert first.count(probe) == first.count(b"\x1b[>q") == first.count(b"\x1b[c") == 1
    assert b"\x1b]11;?" not in first and b"\x1b[?u" not in first
    assert all(header not in first for header in (kitty, inline, sixel))
    assert sixel + (logos / "codex.six").read_bytes().splitlines()[1] + b"\x1b\\" in fallback
    assert kitty not in partial and kitty not in fallback
    assert b"\x1b[2X" in upgrade and upgrade.count(kitty) == 3 and sixel not in upgrade
    for frame in (fallback, upgrade, down):
        assert frame.startswith(begin) and frame.endswith(end)
        assert frame.count(begin) == frame.count(end) == 1
    assert kitty not in down and down.count(b"a=d,d=i,") == down.count(b"a=p,") == 1
    assert cleanup.count(b"a=d,d=I,") == 3

    # Real reply formats for two terminals supporting iTerm2 inline PNGs.
    for version in (b"iTerm2 3.5.0", b"WezTerm 20200620-160318-e00b076c"):
        first, detected, _ = replay((b"\x1bP>|" + version + b"\x1b\\", inline))
        assert first.count(probe) == 1 and b"\x1b]11;?" in first
        for ext in ("small", "large"):
            payloads = [base64.b64encode(p.read_bytes()) for p in logos.glob("*." + ext)]
            assert any(b":" + data + b"\x07" in detected for data in payloads)

    # Refusals, unrelated images, device class 4, overlong replies and
    # replies inside a paste must never enable graphics or eat the next key.
    bad = b"\x1b_Gi=31337;EINVAL\x1b\\\x1b_Gi=1;OK\x1b\\\x1b[?4c"
    long = b"\x1b_Gi=" + b"0" * 4100 + b"31337;OK\x1b\\"
    pasted = b"\x1b[200~" + ok + da + b"\x1b[201~"
    for reply in (bad, long, pasted):
        out = b"".join(replay((reply, None), (b"\x15navbar", b"navbar")))
        assert all(header not in out for header in (kitty, inline, sixel))
    exercise(binary, home, [(b"nav" + ok + b"bar", kitty), (b"\r", None)],
             ["claude", "--resume", "example"], args=["--demo"])

    for options, display, expected in [
        (("--no-images",), {"TERM_PROGRAM": "rex"}, None),
        (("--image-protocol", "iterm2"), {"TERM_PROGRAM": "rex"}, inline),
        (("--image-protocol", "sixel"), {"TERM_PROGRAM": "rex"}, sixel),
        (("--image-protocol", "kitty"), {"TERM_PROGRAM": "WezTerm"}, kitty),
        ((), {"TMUX": "/synthetic,1,1"}, None),
        ((), {"SSH_TTY": "/synthetic", "TMUX": "/synthetic,1,1", "TERM": "tmux-256color"}, None),
        ((), {"SSH_TTY": "/synthetic", "TMUX": "/synthetic,1,1", "TERM_PROGRAM": "rex"}, None),
        ((), {"SSH_TTY": "/synthetic", "TERM": "tmux-256color"}, None),
        ((), {"SSH_TTY": "/synthetic", "ZELLIJ_SESSION_NAME": "test"}, None),
        (("--image-protocol", "kitty"), {"SSH_TTY": "/synthetic", "TMUX": "/synthetic,1,1"}, kitty),
    ]:
        out = b"".join(replay((ok + da + b"\x1b[B", None), options=options, display=display))
        assert probe not in out
        for header in (kitty, inline, sixel):
            assert (header in out) == (header == expected)


def codex_permissions(binary, helpers):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        path = helpers["codex"](home, 1, "Cached policy")
        with path.open("a") as out:
            print(json.dumps({"type": "turn_context", "payload": {
                "approval_policy": "never", "sandbox_policy": {"type": "danger-full-access"}}}), file=out)
        row, = helpers["run"](binary, home, ["-a", "codex"])["sessions"]
        normal = ["codex", "resume", row["id"]]
        bypass = ["codex", "--dangerously-bypass-approvals-and-sandbox", *normal[1:]]
        args = ["-a", "codex", "--no-refresh", "--no-images"]
        exercise(binary, home, [(b"\r", None)], bypass, args=[*args, "--print-command"], ready=b"Cached policy")

        def restrict():
            # The picker has already loaded its hits. Even a torn write
            # must revoke the old permission before the user presses Enter.
            with path.open("a") as out:
                print(json.dumps({"type": "turn_context", "payload": {"approval_policy": "on-request"}}), file=out)
                out.write('{"type":')

        exercise(binary, home, [(restrict, None), (b"\r", b"Resume session"), (b"\x03", None)],
                 None, args=args, ready=b"Cached policy")
        for flags, command in [([], normal), (["--yolo"], bypass)]:
            exercise(binary, home, [(b"\r", None)], command, args=[*args, "--print-command", *flags],
                     ready=b"Cached policy")


def refresh_failure(binary, helpers):
    # Pin a cached result in a confirmation while a different store fails.
    # The reason must appear before the user closes the dialog.
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        helpers["write"](home / ".claude/projects/project/example.jsonl",
                         {"type": "user", "cwd": "/repo/web", "message": {"content": "Confirmation"}})
        helpers["run"](binary, home, ["-a", "claude"])
        db = home / ".local/share/opencode/opencode.db"
        db.parent.mkdir(parents=True)
        db.write_bytes(b"corrupt header" * 100)
        with (home / ".cache/fast-resume-blood/tallyho-v2/REFRESH").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            frames = []
            exercise(binary, home, [(b"\r", b"Resume session"),
                                    (lambda: fcntl.flock(lock, fcntl.LOCK_UN), b"Only readable stores"),
                                    ((10, 74), b"Resume session"),
                                    (b"\x1b[C", b"--dangerously-skip-permissions"),
                                    (b"\x1b", b"Only readable stores"), (b"\x03", None)],
                     None, args=["--no-images"], size=(24, 160),
                     ready=b"waiting for another refresh", frames=frames)
            failure = frames[2]
            assert b"fr-progress " not in failure and os.fsencode(home) not in failure
            # At 74×10 the prompt covers the entire footer. Dismissing it
            # reveals the same source warning.
            message = re.search(rb"Only readable stores refreshed\. opencode: corrupt or truncated data\.", failure)
            assert message and message[0] in frames[5]


def clipboard_stubs(binary, home):
    command = b"cd -- '/repo/web' && 'claude' '--resume' 'example'"
    record = home / "clipboard"
    for helper, display in [("wl-copy", {"WAYLAND_DISPLAY": "mock"}), ("xclip", {"DISPLAY": ":mock"})]:
        stub = home / "bin" / helper
        # The command has no trailing newline. Capture the partial final
        # read, as a real owner would, and record its arguments separately.
        script = ('#!/bin/sh\nprintf "%s\\n" "$@" > "$HOME/flags"\n'
                  'IFS= read -r line || :\nprintf "%s" "$line" > "$HOME/clipboard"\n')
        stub.write_text(script)
        stub.chmod(0o700)
        args = ["--demo", "navbar"]
        exercise(binary, home, [(b"\x19", b"copied:"), (b"\x03", None)],
                 None, args=args, display=display)
        assert record.read_bytes() == command
        assert ("--foreground" if helper == "wl-copy" else "-quiet") in (home / "flags").read_text().splitlines()
        record.unlink()
        stub.write_text(script + "exit 1\n")
        exercise(binary, home, [(b"\x19", b"Copy requested"), (b"\x03", None)],
                 None, args=args, display=display, copy=command)
        assert record.read_bytes() == command
        record.unlink()
        # A foreground owner must still serve a paste after the write
        # timeout, and disappear on replacement and on picker exit.
        paste = home / "paste"
        os.mkfifo(paste)
        owner = home / "owner"
        stub.write_text(script + 'echo "$$" > "$HOME/owner"\n'
                        'while true; do IFS= read -r request < "$HOME/paste" || exit 1\n'
                        'printf "%s" "$line" > "$HOME/pasted"\ndone\n')
        pids = []

        def delayed_paste(owner=owner, pids=pids, paste=paste):
            time.sleep(0.35)
            pid = int(owner.read_text())
            assert pid not in pids
            for old in pids:
                assert not Path(f"/proc/{old}").exists()
            pids.append(pid)
            fd = os.open(paste, os.O_WRONLY | os.O_NONBLOCK)
            try:
                os.write(fd, b"paste\n")
            finally:
                os.close(fd)
            pasted = home / "pasted"
            deadline = time.monotonic() + 2
            while not pasted.exists() or pasted.read_bytes() != command:
                assert time.monotonic() < deadline
                time.sleep(0.005)
            pasted.unlink()

        cycle = [(b"\x19", b"Copy requested"), (delayed_paste, None)]
        exercise(binary, home, [*cycle, (b"\x01", b"Enter"), *cycle, (b"\x03", None)],
                 None, args=args, display=display)
        assert len(pids) == 2 and not Path(f"/proc/{pids[-1]}").exists()
        paste.unlink()
        record.unlink()
        exercise(binary, home, [(b"\x19", b"Copy requested"), (b"\x03", None)], None,
                 args=args, display={**display, "SSH_CONNECTION": "synthetic"}, copy=command)
        assert not record.exists()
        stub.unlink()


if __name__ == "__main__":
    helpers = runpy.run_path(str(Path(__file__).with_name("compare.py")))
    binary = Path(sys.argv[1]).resolve()
    codex_permissions(binary, helpers)
    refresh_failure(binary, helpers)
    with tempfile.TemporaryDirectory() as tmp:
        # The handoff stub reports the physical working directory after chdir.
        home = Path(tmp).resolve()
        exercise(binary, home, guarded(b"navbar"), ["claude", "--resume", "example"], args=["--demo"])
        exercise(binary, home, guarded(b"navabr"), ["claude", "--resume", "example"],
                 args=["--demo"])
        if "--artwork" in sys.argv[2:]:
            artwork_navigation(binary, home)
            logos = binary.parent.parent / "share/fr-blood"
            for ext in ("six", "png", "small", "large"):
                assert len(list(logos.glob(f"*.{ext}"))) == 14
            # With no preview pane, this PNG can only be a tab or result logo.
            png = (logos / "codex.large").read_bytes()
            assert png[16:24] == (64).to_bytes(4, "big") * 2
            for hints in ({"TERM_PROGRAM": "rex"}, {"TERM": "xterm-rex"}):
                exercise(binary, home, [(b"\x03", None)], None, size=(16, 96),
                         args=["--demo"], display=hints, ready=base64.b64encode(png[:48]))
            for mode, header in [("sixel", b"\x1bP0;1;0q#"), ("kitty", b"\x1b_Ga=T,f=100,"),
                                 ("iterm2", b"\x1b]1337;File=inline=1;")]:
                exercise(binary, home, [(b"\x03", None)], None,
                         args=["--demo", "--image-protocol", mode], ready=header)
        # A copy without share/ still shows logos, even at minimum width.
        with tempfile.TemporaryDirectory() as tmp_bin:
            standalone = Path(tmp_bin) / "bin/fr-blood"
            standalone.parent.mkdir()
            shutil.copyfile(binary, standalone)
            standalone.chmod(0o700)
            exercise(standalone, home, [(b"\x03", None)], None, size=(10, 24),
                     args=["--demo", "--image-protocol", "kitty"], ready=b"\x1b_Ga=T,")
            if "--artwork" in sys.argv[2:]:
                artwork_detection(standalone, home, logos)
        assert not list(home.iterdir())
        helpers["fixtures"](home)
        # A query error can outlast the first scan. Clearing the query must
        # immediately use the newly committed generation, even on first open.
        index = home / ".cache/fast-resume-blood/tallyho-v2"
        index.mkdir(parents=True, mode=0o700)
        index.parent.chmod(0o700)
        with (index / "REFRESH").open("wb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            exercise(binary, home, [(b"\x15", b"SQL notes"), (b"\r", None)],
                     ["opencode", "/repo/db", "--session", "ses_a"],
                     args=["-a", "opencode", "--print-command", "(" * 33 + "amber"],
                     ready=b"Tallyho query limit", release=lock)
        # Quoted search text survives both keyboard and mouse tab changes.
        for select_agent in (b"\t", b"\x1b[<0;7;5M"):
            exercise(binary, home, [(b'"review agent:codex"', b"No sessions found"),
                                    (select_agent, b"claude"), (b"\x03", None)],
                     None, args=["--demo"])
        exercise(binary, home, guarded(b"constraint"),
                 ["opencode", "/repo/db", "--session", "ses_a"], args=["--print-command"], ready=b"SQL notes")
        (home / "bin").mkdir()
        if sys.platform == "linux":
            clipboard_stubs(binary, home)
        stub = home / "bin/opencode"
        stub.write_text('#!/bin/sh\necho "$$" > "$HOME/pid"\nprintf "%s\\n" "$PWD" "$@" > "$HOME/record"\n')
        stub.chmod(0o700)
        project = home / "project with spaces"
        project.mkdir()
        import sqlite3
        with sqlite3.connect(home / ".local/share/opencode/opencode.db") as db:
            db.execute("UPDATE session_v2 SET directory=? WHERE id='ses_a'", (str(project),))
        exercise(binary, home, guarded(b"constraint"), None, size=(24, 320),
                 args=["-a", "opencode"], ready=b"project with spaces", handoff=True)
        assert (home / "record").read_text().splitlines() == [str(project), str(project), "--session", "ses_a"]
        # A real exec preserves the selected process's exit status and
        # restores SIGPIPE even when the picker itself ignored that signal.
        original_stub = stub.read_text()
        for action, status in [("exit 37", 37), ("kill -PIPE $$", -signal.SIGPIPE)]:
            stub.write_text(original_stub + action + "\n")
            exercise(binary, home, guarded(b"constraint"), None, size=(24, 320),
                     args=["-a", "opencode", "--no-refresh"], ready=b"project with spaces",
                     handoff=True, status=status)
        stub.write_text(original_stub)
        # All cached agents remain discoverable from an initial picker filter.
        codex = ["codex", "resume", "00000000-0000-4000-8000-000000000001"]
        for keys in (b"\t", b"agent:codex", b"agent:codex\x15", b"\x1b[<0;2;5M"):
            exercise(binary, home, guarded(keys), codex, args=["-a", "claude", "--no-refresh", "--print-command"],
                     ready=b"Fix layout")
        exercise(binary, home, [(b"agent:codex", b"Review"), *guarded(b"\x15")], codex,
                 args=["-a", "claude", "--no-refresh", "--print-command"], ready=b"Fix layout")
        # A double click belongs to the old rows until a new page is shown.
        double = b"\x1b[<0;3;8M" * 2
        exercise(binary, home, [(b"navbar" + double, b"Fix layout"), (b"\x03", None)],
                 None, args=["--no-refresh", "--print-command"], ready=b"Review")
        # A partial SGR report keeps the coordinates of the frame where
        # it started. Only one of these two presses belongs to the new page.
        exercise(binary, home, [(b"navbar" + double[:7], b"Fix layout"), (double[7:] + b"\x03", None)],
                 None, args=["--no-refresh", "--print-command"], ready=b"Review")
        # Ctrl-P and two presses in the old preview arrive before repaint.
        exercise(binary, home, [(b"\x10" + b"\x1b[<0;60;8M" * 2 + b"\x03", None)],
                 None, args=["--no-refresh", "--print-command"], ready=b"Review")
        # A queued wheel must not move the selection onto another session.
        for keys in (guarded(b"\x10\x1b[<65;90;8M"),
                     guarded(b"\x10" + b"\x01" * 4400 + b"\x1b[<65;90;8M"),
                     [(b"repo\x1b[<65;3;", b"repo"), (b"8M\r", None)]):
            exercise(binary, home, keys, codex, size=(24, 120), args=["--no-refresh", "--print-command"], ready=b"Review")
        exercise(binary, home, [(b"\x1b[<65;3;8M\r", None)],
                 ["opencode", str(project), "--session", "ses_a"],
                 args=["--no-refresh", "--print-command"], ready=b"Review")
        exercise(binary, home, [(b"navbar", b"Fix layout"), (double, None)],
                 ["claude", "--resume", "example"], args=["--no-refresh", "--print-command"], ready=b"Review")
        exercise(binary, home, guarded(b"dir:api"), codex,
                 args=["-d", "web", "--no-refresh", "--print-command"], ready=b"Fix layout")
        exercise(binary, home, [(b"dir:api", b"Review"), *guarded(b"\x15")], ["claude", "--resume", "example"],
                 args=["-d", "web", "--no-refresh", "--print-command"], ready=b"Fix layout")
        with (home / ".cache/fast-resume-blood/tallyho-v2/REFRESH").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            exercise(binary, home, [(b"\x03", None)], None, args=["-a", "opencode"],
                     ready=b"waiting for another refresh", blocked=True)
            frames = []
            exercise(binary, home, [(b"\x03", None)], None, args=["-a", "claude"], size=(24, 160),
                     ready=b"waiting for another refresh", release=lock, frames=frames,
                     display={"FAST_RESUME_TRACE_REFRESH": "1", "SSH_TTY": "/synthetic"})
            screen, tail = b"".join(frames).rsplit(b"\x1b[?1049l", 1)
            assert b"fr-progress " not in screen and b"refresh claude:" not in screen
            for agent in (b"claude", b"codex", b"opencode"):
                assert tail.count(b"refresh " + agent + b": ") == 1
        # The renderer sends only changed cells. /repo/ stays on screen.
        exercise(binary, home, [(b"\x1b[B", b"navbar"), (b"\r", None)],
                 ["claude", "--resume", "example"])
        exercise(binary, home, [(b"\x0a", b"navbar"), (b"\r", None)],
                 ["claude", "--resume", "example"])
        exercise(binary, home, [(b"zzzzzz", b"No sessions found"), (b"\x15constraint", b"Inspect migration"),
                                (b"\r", None)], ["opencode", str(project), "--session", "ses_a"])
        exercise(binary, home, guarded(b"tokem"),
                 ["codex", "resume", "00000000-0000-4000-8000-000000000001"], (10, 40))
        exercise(binary, home, [(b"\x1b", None)], None)
        exercise(binary, home, [(b"\x03", None)], None)
        exercise(binary, home, guarded(b"repo\x1b[B"), ["claude", "--resume", "example"])
        exercise(binary, home, guarded(b"\t"), ["claude", "--resume", "example"])
        exercise(binary, home, guarded(b"\x1b[<0;7;5M"), ["claude", "--resume", "example"])
        exercise(binary, home, [(b"\x1b[<35;3;9M", b"]22;pointer"), (b"\r", None)],
                 ["codex", "resume", "00000000-0000-4000-8000-000000000001"])
        exercise(binary, home, [(b"\x1bOP", b"Keyboard shortcuts"), (b"\x1bOP", b"Review"),
                                *guarded(b"agent:cl\t")], ["claude", "--resume", "example"])
        exercise(binary, home, guarded("navbar\u3000猫\u2002".encode() + b"\x17"), ["claude", "--resume", "example"])
        exercise(binary, home, guarded(b"agent:cl\x1b[Z"), ["opencode", str(project), "--session", "ses_a"])
        exercise(binary, home, guarded(b"navxbar\x01\x06\x06\x06\x04"), ["claude", "--resume", "example"])
        exercise(binary, home, guarded(b"\x1b[200~navbar\x1b[201~"), ["claude", "--resume", "example"])
        exercise(binary, home, [(b"\x1b[<0;3;9M\x1b[<0;3;9m\x1b[<0;3;9M", None)],
                 ["claude", "--resume", "example"])
        exercise(binary, home, [(b"navbar\x19", b"press again"), (b"\x19", b"Copy requested"), (b"\x03", None)],
                 None, copy=b"cd -- '/repo/web' && 'claude' '--resume' 'example'")
        claude = home / ".claude/projects/project/example.jsonl"
        helpers["write"](claude, {"type": "user", "cwd": str(project), "message": {"content": "Confirmation"}})
        helper = home / "bin/claude"
        helper.write_bytes(stub.read_bytes())
        helper.chmod(0o700)
        # A queued response can cross the picker's 4 KiB input boundary.
        # Confirmations require fresh input after the command appears.
        helpers["run"](binary, home, ["-a", "claude"])
        (home / "record").unlink(missing_ok=True)
        if "--artwork" in sys.argv[2:]:
            frames = []
            exercise(binary, home, [(b"\x1b[?2026;2$y\r", b"Resume session"),
                                    (b"\x1b", b"a=T,"), (b"\x03", None)],
                     None, args=["-a", "claude", "--no-refresh", "--theme", "light"],
                     display={"TERM_PROGRAM": "rex"}, ready=b"a=T,", frames=frames)
            initial, prompt, restored, _ = frames
            assert b"\x1b[?2026$p" in initial
            assert prompt.startswith(b"\x1b[?2026h") and prompt.endswith(b"\x1b[?2026l")
            assert b"a=T," not in prompt
            assert prompt.count(b"d=I,") == initial.count(b"a=T,") == restored.count(b"a=T,")
            assert not (home / "record").exists()
        for activation, label in [(b"\r", b"Resume session"), (b"\x19", b"Copy command")]:
            for answer in (b"Y", b"\t\r", b"\x1b[<0;52;15M", b"Y" * 4608):
                exercise(binary, home, [(activation + answer, label), (b"\x03", None)],
                         None, args=["-a", "claude", "--no-refresh"], ready=b"Confirmation")
                assert not (home / "record").exists()
        # LF means Ctrl+J, including inside the dialog. Only CR accepts.
        exercise(binary, home, [(b"\r", b"Resume session"), (b"\x0a\x03", None)],
                 None, args=["-a", "claude", "--no-refresh"], ready=b"Confirmation")
        assert not (home / "record").exists()
        # Clicking the gap or text inside the prompt does nothing. Outside
        # closes the prompt; a second click in that read cannot activate it.
        exercise(binary, home, [(b"\r", b"Resume session"),
                                (b"\x1b[<0;48;15M\x1b[<0;2;1M\x1b[<0;52;15M", b"Confirmation"),
                                (b"\x03", None)], None, args=["-a", "claude", "--no-refresh"], ready=b"Confirmation")
        assert not (home / "record").exists()
        for answer, mode in [(b"\x19n", []), (b"\t\r", ["--dangerously-skip-permissions"]),
                             (b"\x1b[<0;36;15M", []), (b"\x1b[<0;52;15M", ["--dangerously-skip-permissions"])]:
            exercise(binary, home, [(b"\r", b"skip-permissions flags?"), (answer, None)], None,
                     args=["-a", "claude", "--theme", "light"], ready=b"Confirmation")
            assert (home / "record").read_text().splitlines() == [str(project), *mode, "--resume", "example"]
        # Show the action and quoted command before accepting a choice.
        # Only the synthetic stub may be launched, and copy stays in the picker.
        normal = f"cd -- '{project}' && 'claude' '--resume' 'example'".encode()
        unsafe = normal.replace(b"'--resume'", b"'--dangerously-skip-permissions' '--resume'")
        for answer, expected in [(b"N", normal), (b"Y", unsafe)]:
            (home / "record").unlink(missing_ok=True)
            exercise(binary, home, [(b"\x19", b"Copy command"), (b"\x1b[C", b"--dangerously-skip-permissions"),
                                    (answer, b"Copy requested"), (b"\x03", None)],
                     None, size=(24, 320), args=["-a", "claude", "--no-refresh"], ready=b"Confirmation",
                     copy=expected)
            assert not (home / "record").exists()
        for ready, answer, mode in [(b"Resume session", b"\r", []),
                                    (b"(n)", b"Y", ["--dangerously-skip-permissions"]),
                                    (b"--resume example", b"\tN", [])]:
            exercise(binary, home, [(b"\r", ready), (answer, None)], None, size=(24, 320),
                     args=["-a", "claude", "--no-refresh"], ready=b"Confirmation")
            assert (home / "record").read_text().splitlines() == [str(project), *mode, "--resume", "example"]
        helpers["write"](claude, {"type": "user", "cwd": str(project), "message": {"content": "Long transcript"}},
                         {"type": "assistant", "message": {"content": "firstline\n" + "line\n" * 22 + "after_scroll\n" + "x" * 5000}})
        exercise(binary, home, [(b"\x1b-" * 8, b"after_scroll"), (b"\x03", None)],
                 None, args=["-a", "claude"], ready=b"firstline")
        helpers["write"](claude, {"type": "user", "cwd": "/repo/web", "message": {"content": "Fix layout"}})
        # At minimum width, All and the active tab stay in view. Click
        # the selected tab, even when Codex fits before it.
        with tempfile.TemporaryDirectory() as extra:
            narrow = Path(extra)
            helpers["fixtures"](narrow)
            write = helpers["write"]
            write(narrow / ".copilot/session-state/c1/events.jsonl",
                  {"type": "session.start", "data": {"sessionId": "c1", "context": {"cwd": "/repo/copilot"}}},
                  {"type": "user.message", "data": {"content": "Check dependencies"}})
            vscode = narrow / ("Library/Application Support/Code/User" if sys.platform == "darwin" else ".config/Code/User")
            vscode /= "workspaceStorage/abc"
            write(vscode / "workspace.json", {"folder": "file:///repo/vscode"})
            write(vscode / "chatSessions/vs1.jsonl", {"kind": 0, "v": {"requests": []}},
                  {"kind": 2, "k": ["requests"], "v": [{"message": {"text": "Show snippets"}}]})
            subprocess.run([binary, "--json"], env={"HOME": str(narrow), "PATH": str(narrow / "bin")},
                           check=True, stdout=subprocess.DEVNULL, timeout=10)
            for query, badge, col, command in [
                ("agent:copilot-cli", b"copilot", 16, ["copilot", "--resume", "c1"]),
                ("agent:copilot-vscode", b"vscode", 8, ["code", "/repo/vscode"]),
            ]:
                exercise(binary, narrow, guarded(f"\x1b[<0;{col};5M".encode()), command, size=(10, 24),
                         args=["--no-refresh", "--print-command", query], ready=badge)
        # Use a broad prefix, then replace it as soon as the editor echoes.
        # An action queued for the old results must never activate the replacement.
        with tempfile.TemporaryDirectory() as extra:
            large = Path(extra)
            helpers["fixtures"](large)
            for n in range(2, 128):
                helpers["codex"](large, n, f"Components for {n}", turns=5, varied=True)
            rows = helpers["run"](binary, large, ["--all"])["sessions"]
            cached = ["--no-refresh", "--print-command"]
            first = (b"component", b"component")
            claude_cmd = ["claude", "--resume", "example"]
            for replacement, expected in [
                (b"\x15\x1b[200~navabr\x1b[201~\r", claude_cmd),
                (b"\x15agent:opencode\r", ["opencode", "/repo/db", "--session", "ses_a"]),
                (b"\x15navxbar\x01\x06\x06\x06\x04\r", claude_cmd),
                (b"\x15agent:claude\x03", None),
            ]:
                steps = guarded(replacement[:-1]) if expected else [(replacement, None)]
                exercise(binary, large, [first, *steps], expected, args=cached)
            exercise(binary, large, [first, (b"\x15" + b"(" * 33 + b"amber\r", b"Tallyho query limit"),
                                     *guarded(b"\x15navbar")], claude_cmd, args=cached)
            exercise(binary, large, [first, (b"\x15navbar\r", b"press again"),
                                     (b"\r", b"Resume session"), (b"\x1b", b"Fix layout"),
                                     (b"\x03", None)], None, args=["--no-refresh"])
            exercise(binary, large, [first, (b"\x15navabr\x19", b"press again"),
                                     (b"\x19", b"Copy command"), (b"n", b"Copy requested"),
                                     (b"\x03", None)], None, args=["--no-refresh"],
                     copy=b"cd -- '/repo/web' && 'claude' '--resume' 'example'")
            # Cross the 100-result boundary and compare with one full ranking.
            down = b"\x1b[6~"
            exercise(binary, large, [(down * 9, rows[90]["title"].encode()), (down * 2 + b"\r", None)],
                     rows[110]["resume_command"], args=cached)
            exercise(binary, large, guarded(down * 11), rows[110]["resume_command"], args=cached)
        if "--bench" in sys.argv[2:]:
            for n in range(1, 101):
                title = "Review authentication" if n == 1 else f"Update migration {n}"
                helpers["codex"](home, n, title, turns=100, varied=True)
            # Alternate between one hit and all hits. Wait for the changed
            # title on each frame before sending the next input.
            keys = [(b"authentication", b"Review"), (b"\x15", b"Update")] * 11
            # Preload the full local cache so timed input excludes refresh.
            helpers["run"](binary, home, ["--all"])
            samples = exercise(binary, home, keys + [(b"\x03", None)], None,
                               args=["--no-refresh", "--print-command"])
            print(f"Picker query to first title: {statistics.median(samples[2::2]):.2f} ms")
    print("Picker checks passed")
