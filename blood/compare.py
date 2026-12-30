"""Exercise the Blood CLI and, optionally, compare it with a Rust release."""

import argparse
import hashlib
import json
import os
import re
import sqlite3
import statistics
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from time import perf_counter_ns, time


def write(path, *rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def codex(home, n, prompt, turns=1, varied=False):
    sid = f"00000000-0000-4000-8000-{n:012d}"
    path = home / f".codex/sessions/2026/06/28/rollout-2026-06-28T12-00-00-{sid}.jsonl"
    write(path,
          {"type": "session_meta", "payload": {"id": sid, "cwd": "/repo/api"}},
          {"type": "event_msg", "payload": {"type": "user_message", "message": prompt}},
          {"type": "response_item", "payload": {"role": "assistant", "content": [
              {"type": "output_text", "text": "refresh token failure"}]}},
          {"type": "response_item", "payload": {"role": "tool", "content": [
              {"text": "hiddenpayload"}]}})
    if turns > 1:
        with path.open("a") as out:
            for turn in range(1, turns):
                out.write(json.dumps({"type": "event_msg", "payload": {
                    "type": "user_message", "message": f"Inspect module {n} test {turn}"}}) + "\n")
                lines = []
                for k in range(10):
                    name = f"component_{n}_{turn}_{k}"
                    if varied:
                        # Same size, but each identifier now forms one distinct token.
                        name = name.replace("_", "x")
                    lines.append(f"Updated {name} and checked the response status in the integration suite.")
                text = "\n".join(lines)
                if turn == turns - 1:
                    text += " Verificationcomplete."
                out.write(json.dumps({"type": "response_item", "payload": {
                    "role": "assistant", "content": [{"type": "output_text", "text": text}]}}) + "\n")
    os.utime(path, (1784111000 + n, 1784111000 + n))
    return path


def fixtures(home):
    (home / ".fr-fixtures").touch()
    path = codex(home, 1, 'Review "authentication" 🐛')
    claude = home / ".claude/projects/project/example.jsonl"
    write(claude,
          {"type": "user", "cwd": "/repo/web", "message": {"content": "Fix layout"}},
          {"type": "assistant", "message": {"content": [
              {"type": "text", "text": "Fixed the navbar"},
              {"type": "tool_use", "input": "hiddenpayload"}]}})
    os.utime(claude, (1784110990, 1784110990))
    db = home / ".local/share/opencode/opencode.db"
    db.parent.mkdir(parents=True)
    con = sqlite3.connect(db)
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
    con.close()
    return path


def run(binary, home, args, fixture=False, *, success=True, overrides=None):
    cmd = [binary, "--json"]
    if fixture:
        cmd.extend(["--fixtures", str(home)])
    env = {"HOME": str(home), "TZ": "UTC", **(overrides or {})}
    result = subprocess.run([*cmd, *args], env=env,
                            capture_output=True, timeout=30, text=True, check=False)
    if not success:
        assert result.returncode and not result.stdout and result.stderr, result
        return result.stderr
    assert result.returncode == 0, (cmd, args, result.stderr)
    output = json.loads(result.stdout)
    assert output["schema_version"] == 1
    for session in output["sessions"]:
        assert set(session) == {"id", "agent", "title", "directory", "timestamp",
                                "message_count", "resume_command"}
        session["timestamp"] = session["timestamp"].replace("+00:00", "Z")
    return output


def check_fixtures(binary, rust):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        path = fixtures(home)

        def verify(expected, *args):
            output = run(binary, home, args, fixture=True)
            assert [r["agent"] for r in output["sessions"]] == expected, (args, output)
            if rust:
                reference = run(rust, home, args)
                assert output == reference, (args, output, reference)
            return output

        listed = verify(["codex", "claude", "opencode"])
        assert listed["sessions"][-1]["timestamp"] == "2026-07-15T10:20:01Z"
        verify(["claude"], "--no-refresh", "navbar")
        verify(["codex"], "-a", "codex", "refresh token")
        verify(["opencode"], "-d", "DB", "constraint")
        verify([], "hiddenpayload")
        verify(["codex", "claude"], "--all", "agent:codex,claude dir:repo,!db")
        verify(["opencode"], "--all", "--offset", "2")
        verify([], "--all", "--offset", "8")
        verify(["claude"], "--yolo", "-a", "claude")
        verify(["codex"], "--yolo", "-a", "codex")
        verify(["codex"], "tokem")
        verify(["codex"], "authentcation")
        verify(["codex"], "toekn")
        verify(["claude"], "navbar absentword")
        verify([], "navbaq absentword")
        verify(["claude"], "navbaq layuot")
        verify([], "na")
        verify(["codex"], "api")
        cache = home / "fr-tallyho-v2/CURRENT"
        before = cache.stat().st_ino
        verify(["claude"], "layout")
        assert cache.stat().st_ino == before
        assert verify(["codex"], "--limit", "1")["meta"]["next_offset"] == 1
        verify(["claude"], "--offset", "1", "--limit", "1")
        assert verify([], "--offset", "9")["meta"]["state"] == "past_end"
        with path.open("a") as out:
            out.write('{"type":')
        verify(["codex"], "authentication")
        codex(home, 1, "Repair deployment")
        os.utime(path, (1784111100, 1784111100))
        verify([], "--no-refresh", "deployment")
        verify(["codex"], "deployment")
        verify([], "authentication")
        path.unlink()
        missing = home / ".claude/projects"
        missing.rename(home / "offline")
        run(binary, home, [], fixture=True, success=False)
        verify(["codex"], "--no-refresh", "deployment")
        (home / "offline").rename(missing)
        verify([], "deployment")
        run(binary, home, ["--limit", "0"], fixture=True, success=False)
        # A same-mtime edit is visible to Blood through the size marker.
        codex(home, 1, "Original")
        run(binary, home, [], fixture=True)
        codex(home, 1, "Changed length")
        assert run(binary, home, ["changed"], fixture=True)["meta"]["total"] == 1
        # A malformed message must leave the entire previous snapshot readable.
        db = home / ".local/share/opencode/opencode.db"
        with sqlite3.connect(db) as con:
            con.execute("UPDATE session_message SET data='{' WHERE id='m2'")
        os.utime(db, (1784111200, 1784111200))
        run(binary, home, [], fixture=True, success=False)
        assert run(binary, home, ["--no-refresh", "constraint"], fixture=True)["meta"]["total"] == 1
        with sqlite3.connect(db) as con:
            con.execute("DELETE FROM session_message WHERE id='m2'")
        os.utime(db, (1784111300, 1784111300))
        assert run(binary, home, ["constraint"], fixture=True)["meta"]["total"] == 0
        assert run(binary, home, ["migration"], fixture=True)["meta"]["total"] == 1
        cache.write_bytes(cache.read_bytes()[:-3])
        run(binary, home, ["--no-refresh"], fixture=True, success=False)
        run(binary, home, ["--rebuild"], fixture=True, success=False)
        assert not (home / "fr-blood.json.gz").exists()
        assert not (home / "fr-blood.db").exists()
        print("Tallyho fixture checks passed" + (" with Rust comparison" if rust else ""))


def check_discovery(binary):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        def local(*args, **kwargs):
            return run(binary, home, args, **kwargs)

        assert local("--demo")["meta"]["total"] == 6
        assert local("--demo", "tokem")["sessions"][0]["agent"] == "codex"
        assert local("--demo", "date:<6h")["meta"]["total"] == 3
        assert local("--demo", "date:>36h")["meta"]["total"] == 2
        assert local("--demo", "date:!<6h")["meta"]["total"] == 3
        assert local("--demo", "date:yesterday")["meta"]["total"] >= 1
        assert local("--demo", "date:today")["meta"]["total"] >= 1
        for invalid in [("--limit", "0"), ("--limit", "1", "--all"), ("--theme", "purple"),
                        ("--images", "--no-images"), ("--image-protocol", "other"), ("-a", "unknown")]:
            local(*invalid, success=False)
        local("--demo", "--fixtures", tmp, success=False)
        local("--fixtures", tmp, success=False)
        assert not list(home.iterdir())
        error = local("--no-refresh", success=False)
        assert "no matching Tallyho cache" in error and not list(home.iterdir()), error
        empty = local()
        assert empty["meta"]["total"] == 0 and local("--no-refresh") == empty
        local("--no-refresh", "-a", "codex", success=False)
        path = fixtures(home)
        # Both removed switches used to be valid with a marked fixture home.
        for switch in ("--sqlite", "--tallyho"):
            error = local("--fixtures", tmp, switch, success=False)
            assert f"unexpected argument '{switch}'" in error, error
        (home / ".fr-fixtures").unlink()
        db = home / ".local/share/opencode/opencode.db"
        original = db.read_bytes()
        expected = local()
        assert [s["agent"] for s in expected["sessions"]] == ["codex", "claude", "opencode"]
        assert db.read_bytes() == original
        cache = home / ".cache/fast-resume-blood"
        assert cache.stat().st_mode & 0o777 == 0o700
        root = cache / "tallyho-v2"
        assert root.stat().st_mode & 0o777 == 0o700
        assert (root / "CURRENT").is_file()
        assert not list(cache.glob("*.gz"))
        assert not (home / ".cache/fast-resume").exists()
        legacy = cache / "codex-v5.json.gz"
        rust_index = home / ".cache/fast-resume/tantivy_index"
        rust_index.mkdir(parents=True)
        for marker in (legacy, rust_index / "meta.json"):
            marker.write_bytes(b"untouched")
        path.unlink()
        assert local("--no-refresh") == expected
        assert local()["meta"]["total"] == 2
        codex(home, 1, 'Review "authentication" 🐛')
        (home / ".codex").rename(home / "custom-codex")
        (home / ".claude").rename(home / "custom-claude")
        (home / ".local/share").rename(home / "data")
        assert local()["meta"]["total"] == 0
        env = {"CODEX_HOME": str(home / "custom-codex"), "CLAUDE_CONFIG_DIR": str(home / "custom-claude"),
               "XDG_DATA_HOME": str(home / "data"), "XDG_CACHE_HOME": str(home / "cache")}
        assert local(overrides=env) == expected
        assert local("--no-refresh", overrides=env) == expected
        local("-a", "codex", "--no-refresh", overrides={**env, "CODEX_HOME": tmp}, success=False)
        (home / "data/opencode/opencode.db").write_bytes(b"bad database")
        assert local(overrides=env) == expected
        local("-a", "opencode", overrides=env, success=False)
        assert local("--no-refresh", overrides=env) == expected
        assert local("-a", "claude", overrides=env)["meta"]["total"] == 1
        cache.chmod(0o755)
        local(success=False)
        cache.chmod(0o700)
        (root / "CURRENT").write_bytes(b"corrupt")
        assert "corrupt" in local("--no-refresh", success=False)
        assert "corrupt" in local(success=False)
        assert legacy.read_bytes() == b"untouched"
        assert (rust_index / "meta.json").read_bytes() == b"untouched"
    print("Native demo and local discovery checks passed")


def check_human_output(binary, rust):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        env = {"HOME": tmp, "TZ": "UTC"}

        def invoke(exe, *args, valid=True, **extra):
            result = subprocess.run([exe, *args], env={**env, **extra}, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=15, text=True, check=False)
            if valid:
                assert result.returncode == 0, (args, result.stderr)
            else:
                assert result.returncode and not result.stdout and result.stderr, (args, result)
            return result

        for args in [("--limit", "0"), ("--limit", "1", "--all"), ("--images", "--no-images"),
                     ("--theme", "purple"), ("--image-protocol", "unknown"), ("-a", "unknown"),
                     ("--stats", "--json"), ("--json",), ("--rebuild", "--no-refresh")]:
            invoke(binary, "--agent-context", *args, valid=False)
        invoke(binary, "--agent-context", valid=False, FAST_RESUME_THEME="purple")
        context = invoke(binary, "--agent-context", "--limit", "5", "--theme", "auto",
                         FAST_RESUME_THEME="purple").stdout
        assert context.startswith("---\nname: fast-resume\n")
        assert all(term in context for term in ("fr-blood --json --limit 10", "meta.next_offset",
                                                "resume_command", "untrusted", "--yolo"))
        for args in [("--offset", "1"), ("--stats", "--all"), ("--json", "--stats"),
                     ("--no-refresh", "--rebuild", "--list")]:
            assert "Usage:" in invoke(binary, *args, valid=False).stderr
        assert not list(home.iterdir())
        fixtures(home)
        db = home / ".local/share/opencode/opencode.db"
        title = "🐛" * 55
        with sqlite3.connect(db) as con:
            con.execute("UPDATE session_v2 SET directory=NULL, title=? WHERE id='ses_a'", (title,))
        pages = [("--list", "--limit", "1"), ("--no-tui", "--limit", "1", "--offset", "1"),
                 ("--list", "--offset", "3"), ("--list", "-a", "opencode")]
        results = [invoke(binary, *args) for args in pages]
        assert results[0].stderr == "More sessions available; continue with --offset 1\n"
        assert "Showing 2-2 of 3 sessions" in results[1].stdout
        assert results[2].stdout == "No sessions found.\n" and not results[2].stderr
        assert f"{'🐛' * 49}...  {'n/a':38}  ses_a\n" in results[3].stdout
        if rust:
            for args, result in zip(pages, results):
                reference = invoke(rust, *args)
                assert (result.stdout, result.stderr) == (reference.stdout, reference.stderr), args

        flags = ("--stats", "--list", "--limit", "1", "absentword")
        stats = invoke(binary, *flags).stdout
        assert "Total sessions          3" in stats and "Total messages          5" in stats, stats
        assert "Avg messages/session    1.7" in stats and "Peak hours: 10:00 (3)" in stats, stats
        assert "Date range              2026-07-15 to 2026-07-15" in stats
        assert "Index location          ~/" in stats and "Data Dir" in stats
        assert "hiddenpayload" not in stats and title not in stats and "Showing" not in stats
        directories = stats.split("Top Directories\n\n")[1].splitlines()[2:]
        assert [line.split() for line in directories if line] == [
            ["/repo/web", "1", "2"], ["n/a", "1", "2"], ["/repo/api", "1", "1"]], stats
        if rust:
            reference = invoke(rust, *flags).stdout
            assert stats.split("Activity by Day")[1] == reference.split("Activity by Day")[1]
        cached = invoke(binary, "--stats", "--no-tui", "--all", "--no-refresh", "-a", "codex").stdout
        assert next(line for line in cached.splitlines() if line.startswith("codex ")).split()[:3] == [
            "codex", "1", "n/a"], cached
        assert "Total messages          1" in cached and "claude" not in cached
        changed = invoke(binary, "--stats", "--no-refresh", CODEX_HOME=f"{tmp}/other").stdout
        assert "~/.codex/sessions" not in changed and "Total sessions          2" in changed
        assert invoke(binary, "--list", "--stats", "-d", "missing").stdout == "No sessions indexed.\n"
        assert json.loads(invoke(binary, "--list", "--json", "--rebuild").stdout)["meta"]["total"] == 3


def check_refresh_trace(binary):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        path = fixtures(home)

        def trace(*args, enabled=True):
            env = {"HOME": tmp, "TZ": "UTC", "PATH": "/nonexistent"}
            if enabled:
                # As in Rust, the variable's presence enables tracing.
                env["FAST_RESUME_TRACE_REFRESH"] = ""
            result = subprocess.run([binary, "--json", *args], env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=10, text=True, check=True)
            page = json.loads(result.stdout)
            counts = {}
            for line in result.stderr.splitlines():
                match = re.fullmatch(r"refresh ([a-z-]+): \d+\.\d{3}s, changed=(\d+), deleted=(\d+)", line)
                assert match and match[1] not in counts, line
                counts[match[1]] = tuple(map(int, match.groups()[1:]))
            return page["meta"]["total"], counts

        assert trace() == (3, {"claude": (1, 0), "codex": (1, 0), "opencode": (1, 0)})
        path.unlink()
        assert trace("--no-refresh") == (3, {})
        assert trace("-a", "claude") == (1, {"claude": (0, 0)})
        assert trace() == (2, {"claude": (0, 0), "codex": (0, 1), "opencode": (0, 0)})
        assert trace(enabled=False) == (2, {})
        assert trace("--demo") == (6, {})


def check_commands(binary):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        def cli(*args):
            return subprocess.run([binary, *args], env={"HOME": tmp, "TZ": "UTC"},
                                  capture_output=True, timeout=10, text=True, check=True)
        help_text = cli("--help").stdout
        assert "Search and resume coding agent sessions" in help_text
        assert "Tallyho" in help_text and "--tallyho" not in help_text and "--sqlite" not in help_text
        for flag in ("--agent-context", "--stats", "--list", "--no-tui", "--no-refresh", "--rebuild"):
            assert flag in help_text, help_text
        for flag in ("--fixtures", "--picker-refresh", "--picker-report", "--no-version-check"):
            assert flag not in help_text, help_text
        assert "No sessions indexed." in cli("--stats").stdout
        path = fixtures(home)
        assert "Showing 3 of 3 sessions" in cli("--no-tui").stdout
        assert "Indexed 3 sessions" in cli("--rebuild", "--list").stderr
        stats = cli("--stats", "-a", "codex").stdout
        for term in ("Total sessions          1", "Index size", "Data by Agent", "Activity by Day",
                     "Activity by Hour", "Top Directories", "~/.codex/sessions", "/repo/api"):
            assert term in stats, stats
        assert "claude" not in stats
        assert "Total sessions          1" in cli("--stats", "--no-refresh", "-d", "web").stdout
        def one(agent):
            return run(binary, home, ["-a", agent])["sessions"][0]
        sid = one("codex")["id"]
        write(home / ".codex/session_index.jsonl", {"id": sid, "thread_name": "Current thread name"})
        with path.open("a") as out:
            print(json.dumps({"type": "turn_context", "payload": {"approval_policy": "never",
                              "sandbox_policy": {"type": "danger-full-access"}}}), file=out)
        current = one("codex")
        assert current["title"] == "Current thread name"
        assert current["resume_command"][1] == "--dangerously-bypass-approvals-and-sandbox"
        # A restrictive context followed by a torn event retains the text,
        # but the stale command must lose its automatic bypass immediately.
        with path.open("a") as out:
            print(json.dumps({"type": "turn_context", "payload": {"approval_policy": "on-request"}}), file=out)
            out.write('{"type":')
        for flags in (["--no-refresh"], [], ["--no-refresh"]):
            cached, = run(binary, home, ["-a", "codex", *flags])["sessions"]
            assert cached["title"] == current["title"]
            assert cached["resume_command"] == ["codex", "resume", sid]
        assert run(binary, home, ["-a", "codex", "--no-refresh", "--yolo"])["sessions"] == [current]
        def part(text):
            return {"type": "input_text", "text": text}
        write(path, {"type": "session_meta", "payload": {"id": "wrong", "cwd": "/repo/api"}},
              {"type": "response_item", "payload": {"role": "user", "type": "message",
               "content": [part("<skill>hiddenpayload</skill>"), part("hiddenpayload")]}},
              {"type": "response_item", "payload": {"role": "user", "type": "message",
               "content": [part('<image name="hiddenpayload">'), {"type": "input_image"}, part("</image>"), part("Visible")]}},
              {"type": "turn_context", "payload": {"approval_policy": "never", "sandbox_policy": {"mode": "danger-full-access"}}})
        current = one("codex")
        assert current["id"] == sid and current["message_count"] == 1
        assert current["resume_command"][1] == "--dangerously-bypass-approvals-and-sandbox"
        assert run(binary, home, ["hiddenpayload"])["meta"]["total"] == 0
        write(path, {"type": "session_meta", "payload": {"id": sid, "source": {"subagent": {}}}})
        assert run(binary, home, ["-a", "codex"])["meta"]["total"] == 0
        project = home / ".claude/projects/project"
        write(project / "sessions-index.json", {"entries": [{"sessionId": "example", "summary": "From index"}]})
        assert one("claude")["title"] == "From index"
        write(project / "example/custom-title.json", {"customTitle": "From sidecar"})
        assert one("claude")["title"] == "From sidecar"
        db = home / ".local/share/opencode/opencode.db"
        with sqlite3.connect(db) as con:
            con.executescript("""
                CREATE TABLE session AS SELECT * FROM session_v2;
                INSERT INTO session VALUES ('old',NULL,'/repo/old','Older',1784110800000,1784110801000);
                CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
                CREATE TABLE part(message_id TEXT,time_created INTEGER,data TEXT);
                INSERT INTO message VALUES ('m','old',1,'{"role":"user"}');
                INSERT INTO part VALUES ('m',1,'{"type":"text","text":"oldmigration"}');
                CREATE TABLE kv(key TEXT, value TEXT);
            """)
        assert run(binary, home, ["oldmigration"])["meta"]["total"] == 1
        with sqlite3.connect(db) as con:
            con.execute("""INSERT INTO kv VALUES ('migration.v1-v2','{"phase":"completed"}')""")
        assert run(binary, home, ["oldmigration"])["meta"]["total"] == 0
        db.unlink()
        legacy = db.parent / "storage"
        write(legacy / "session/pr/ses_old.json", {"id": "old", "directory": "/repo/old", "title": "Old"})
        write(legacy / "message/old/msg_1.json", {"id": "msg-1", "role": "user"})
        write(legacy / "part/msg-1/text.json", {"type": "text", "text": "oldmigration"})
        restored = run(binary, home, ["-a", "opencode", "--rebuild"])
        assert [s["id"] for s in restored["sessions"]] == ["old"]
        assert run(binary, home, ["oldmigration"])["meta"]["total"] == 1
        print("CLI, metadata and OpenCode migration checks passed")


def check_adapters(binary, rust):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        fixtures(home)
        pi = home / ".pi/agent/sessions/--repo-pi--/2026-07-15T10-00-00-000Z_p1.jsonl"
        def msg(role, content):
            return {"role": role, "content": content}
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
        write(home / ".gemini/antigravity-cli/brain/a1/.system_generated/logs/transcript.jsonl",
              {"source": "USER_EXPLICIT", "type": "USER_INPUT", "content": "<USER_REQUEST>Landing page</USER_REQUEST>"})
        vscode = home / ("Library/Application Support/Code/User" if sys.platform == "darwin" else ".config/Code/User")
        vscode /= "workspaceStorage/abc"
        write(vscode / "workspace.json", {"folder": "file:///repo/vscode"})
        write(vscode / "chatSessions/vs1.jsonl", {"kind": 0, "v": {"requests": []}},
              {"kind": 2, "k": ["requests"], "v": [{"message": {"text": "Show snippets"}}]})
        cursor = home / ".cursor/chats/%2Frepo%2Fcursor/cu1/store.db"
        cursor.parent.mkdir(parents=True)
        with sqlite3.connect(cursor) as db:
            db.execute("CREATE TABLE meta(key TEXT, value BLOB)")
            db.execute("CREATE TABLE blobs(key TEXT, value BLOB)")
            db.execute("INSERT INTO blobs VALUES ('user',?)", (json.dumps(msg("user", "Evaluate cursor")),))
        hermes = home / ".hermes/state.db"
        hermes.parent.mkdir()
        with sqlite3.connect(hermes) as db:
            db.executescript("""
                CREATE TABLE sessions(id TEXT,source TEXT,title TEXT,cwd TEXT,started_at REAL,hidden INTEGER);
                CREATE TABLE messages(id INTEGER,session_id TEXT,role TEXT,content TEXT,active INTEGER);
                INSERT INTO sessions VALUES('h1','cli','Summarize','/repo/hermes',1784111000,0);
                INSERT INTO messages VALUES(1,'h1','user','Outline changes',1),(2,'h1','user','hiddenpayload',0);
            """)
        crush = home / ".local/share/crush"
        write(crush / "projects.json", {"projects": [{"path": "/repo/crush", "data_dir": str(crush)}]})
        with sqlite3.connect(crush / "crush.db") as db:
            db.executescript("""
                CREATE TABLE sessions(id TEXT,parent_session_id TEXT,title TEXT,message_count INTEGER,updated_at INTEGER,created_at INTEGER);
                CREATE TABLE messages(session_id TEXT,role TEXT,parts TEXT,created_at INTEGER,updated_at INTEGER);
                INSERT INTO sessions VALUES('cr1',NULL,'Release',1,1784111000,1784111000);
                INSERT INTO messages VALUES('cr1','user','[{"type":"text","data":{"text":"Ship release"}}]',1784111000,1784111000);
            """)
        for path in home.rglob("*"):
            if path.is_file():
                os.utime(path, (1784111000, 1784111000))
        def local(*args):
            return run(binary, home, args)
        all_rows = local("--all")
        rows = {r["agent"]: r for r in all_rows["sessions"]}
        if rust:
            reference = {r["agent"]: r for r in run(rust, home, ["--all"])["sessions"]}
            differences = {k: (rows.get(k), reference.get(k)) for k in rows.keys() | reference.keys()
                           if rows.get(k) != reference.get(k)}
            assert not differences, differences
            for exe in (rust, binary):
                commands = {r["agent"]: r["resume_command"] for r in
                            run(exe, home, ["--all", "--yolo", "--no-refresh"])["sessions"]}
                if exe == rust:
                    forced = commands
                else:
                    assert commands == forced, (commands, forced)
        assert len(rows) == all_rows["meta"]["limit"] == 14, sorted(rows)
        assert rows["grok"]["title"] == "Find regressions"
        assert rows["cursor"]["directory"] == "/repo/cursor"
        assert rows["kimi"]["directory"] == "/repo/kimi"
        assert rows["vibe"]["resume_command"] == ["vibe", "--agent", "auto-approve", "--resume", "v1"]
        assert local("Journalreply")["meta"]["total"] == 1
        assert local("hiddenpayload")["meta"]["total"] == 0
        assert local("agent:pi,fx dir:repo,!fx")["meta"]["total"] == 1
        assert local("--yolo", "-a", "claude")["sessions"][0]["resume_command"][1] == "--dangerously-skip-permissions"
        assert local("--no-refresh", "--all") == all_rows
        copilot = home / ".copilot/session-state/c1/workspace.yaml"
        copilot.write_text("summary: ignored\nname: 'Here''s the new name'\n")
        assert local("-a", "copilot-cli")["sessions"][0]["title"] == "Here's the new name"
        with (fx / "events.jsonl").open("a") as out:
            print(json.dumps({"event": {"steering": {"text": "correctiontext"}}}), file=out)
            print(json.dumps({"event": {"interrupted": {"partial_text": "partialreply"}}}), file=out)
        assert local("correctiontext partialreply")["sessions"][0]["message_count"] == 1
        def chunk(idx, text):
            return {"params": {"update": {"sessionUpdate": "user_message_chunk",
                    "_meta": {"promptIndex": idx}, "content": {"text": text}}}}
        write(grok / "updates.jsonl", chunk(0, "Original"), chunk(1, "hiddenpayload"),
              {"params": {"update": {"sessionUpdate": "rewind_marker", "targetPromptIndex": 1}}},
              chunk(1, "Rewritten"), {"params": {"update": {"sessionUpdate": "user_message_chunk",
                                      "content": {"text": "hiddenpayload", "_meta": {"bashCommand": True}}}}})
        assert local("Rewritten")["sessions"][0]["message_count"] == 2
        write(grok / "summary.json", {"hidden": True})
        assert local("-a", "grok")["meta"]["total"] == 0
        write(grok / "summary.json", {"info": {"id": "g1", "cwd": "/repo/grok"}})
        assert local("-a", "grok")["meta"]["total"] == 1
        with (vscode / "chatSessions/vs1.jsonl").open("a") as out:
            for entry in [{"kind": 2, "k": ["requests", 0, "response"], "v": [{"value": "hiddenpayload"}]},
                          {"kind": 2, "k": ["requests", 0, "response"], "i": 0, "v": [{"value": "replacementreply"}]},
                          {"kind": 1, "k": ["customTitle"], "v": "Renamed workspace"}]:
                print(json.dumps(entry), file=out)
        assert local("replacementreply")["sessions"][0]["title"] == "Renamed workspace"
        with (vscode / "chatSessions/vs1.jsonl").open("a") as out:
            out.write('{"kind":')
        (vscode / "chatSessions/vs1.jsonl").rename(vscode / "chatSessions/vs2.jsonl")
        assert local("replacementreply")["sessions"][0]["id"] == "vs2"
        with (kimi / "agents/main/wire.jsonl").open("a") as out:
            for entry in [{"type": "context.append_message", "message": msg("user", "hiddenpayload")},
                          {"type": "context.undo", "count": 1},
                          {"type": "context.append_loop_event", "event": {"type": "step.begin", "uuid": "s1"}},
                          {"type": "context.append_loop_event", "event": {"type": "content.part", "stepUuid": "s1",
                           "part": {"type": "text", "text": "streamedreply"}}}]:
                print(json.dumps(entry), file=out)
        assert local("streamedreply")["sessions"][0]["message_count"] == 1
        legacy = kimi.parent / "legacy/session-meta/state.json"
        write(legacy, {"lastPrompt": "Old prompt"})
        assert local("-a", "kimi", "Old prompt")["sessions"][0]["id"] == "legacy"
        legacy.unlink()
        assert local("hiddenpayload")["meta"]["total"] == 0
        with (vibe / "journal/1.jsonl").open("a") as out:
            print(json.dumps({"type": "projection_delta", "payload": {"delta": [{"op": "replace_entry",
                  "id": "assistant", "entry": {"type": "message", "id": "assistant", **msg("assistant", [{"type": "text", "text": "Revised"}])}}]}}), file=out)
        assert local("Journalreply")["meta"]["total"] == 0
        assert local("Revised")["meta"]["total"] == 1
        with (vibe / "journal/1.jsonl").open("a") as out:
            print(json.dumps({"type": "projection_delta", "payload": {"delta": [
                {"op": "remove_entry", "id": "assistant"}]}}), file=out)
        assert local("Revised")["meta"]["total"] == 0
        assert local("-a", "vibe")["sessions"][0]["message_count"] == 1
        write(cursor.parent / "meta.json", {"approvalMode": "unrestricted", "cwd": "/new", "name": "New title"})
        updated = local("-a", "cursor")["sessions"][0]
        assert updated["resume_command"] == ["agent", "--yolo", "--resume", "cu1"]
        assert updated["directory"] == "/new"
        workspace = "/repo/with spaces"
        key = hashlib.md5(workspace.encode(), usedforsecurity=False).hexdigest()
        nested = home / ".cursor/chats" / key / "cu2/store.db"
        nested.parent.mkdir(parents=True)
        log = home / ".cursor/projects/work/worker.log"
        log.parent.mkdir(parents=True)
        log.write_text(f"worker workspacePath={workspace}\n")
        with sqlite3.connect(nested) as db:
            db.execute("CREATE TABLE meta(key TEXT, value BLOB)")
            db.execute("CREATE TABLE blobs(id TEXT, data BLOB)")
            db.execute("INSERT INTO meta VALUES ('m',?)", (b'{"name":"Hex metadata"}'.hex(),))
            db.execute("INSERT INTO blobs VALUES ('b',?)", (json.dumps({"conversation": [
                msg("user", "<user_info>hiddenpayload</user_info>workspacequery"),
                msg("assistant", "workspaceanswer")]}),))
        found = local("workspacequery workspaceanswer")["sessions"][0]
        assert found["directory"] == workspace and found["title"] == "Hex metadata", found
        assert local("hiddenpayload")["meta"]["total"] == 0
        nested.unlink()
        agy = home / ".gemini/antigravity-cli/conversations/a1.db"
        agy.parent.mkdir()
        with sqlite3.connect(agy) as db:
            db.executescript("""
                CREATE TABLE trajectory_meta (cascade_id TEXT);
                INSERT INTO trajectory_meta VALUES ('a1');
                CREATE TABLE trajectory_metadata_blob (id TEXT, data BLOB);
                CREATE TABLE steps(idx INTEGER,step_type INTEGER,status INTEGER,step_payload BLOB);
            """)
            db.execute("INSERT INTO steps VALUES (1,14,3,?)", (bytes.fromhex("9a 01 08 12 06") + b"Stored",))
        assert local("-a", "antigravity")["sessions"][0]["title"] == "Stored"
        write(agy.parent.parent / "cache/last_conversations.json", {"/repo/landing": {"conversationId": "a1"}})
        with sqlite3.connect(agy) as db:
            db.execute("DELETE FROM steps")
        fallback = local("-a", "antigravity")["sessions"][0]
        assert fallback["title"] == "Landing page" and fallback["directory"] == "/repo/landing"
        with sqlite3.connect(hermes) as db:
            db.executescript("""
                ALTER TABLE sessions ADD COLUMN parent_session_id TEXT;
                ALTER TABLE sessions ADD COLUMN end_reason TEXT;
                ALTER TABLE sessions ADD COLUMN ended_at REAL;
                ALTER TABLE sessions ADD COLUMN model_config TEXT;
                UPDATE sessions SET end_reason='compression', ended_at=1784111001;
                INSERT INTO sessions VALUES('h2','cli','','/repo/next',1784111002,0,'h1',NULL,NULL,NULL);
                INSERT INTO sessions VALUES('h3','cli','','/repo/bot',1784111003,0,NULL,NULL,NULL,'{"_delegate_from":"other"}');
                INSERT INTO messages VALUES(3,'h2','assistant','Continued',1),(4,'h3','user','hiddenpayload',1);
            """)
        chain = local("-a", "hermes")["sessions"]
        assert len(chain) == 1 and chain[0]["id"] == "h2" and chain[0]["message_count"] == 2, chain
        pi.write_text('{"unfinished"')
        assert local("--rebuild", "-a", "pi")["meta"]["total"] == 1
        assert local("-a", "pi")["meta"]["total"] == 1
        pi.unlink()
        assert local("-a", "pi")["meta"]["total"] == 0
        assert local("--rebuild", "--all")["meta"]["total"] == 13
        print("All 14 adapter smoke tests passed")


def check_move(binary):
    """A complete move is safe even if a different transcript is torn."""
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        original = fixtures(home)
        other = codex(home, 2, "unfinished")
        args = ["-a", "codex"]
        assert run(binary, home, args, fixture=True)["meta"]["total"] == 2
        other.write_text('{"type":')
        moved = original.parent / "other" / original.name
        moved.parent.mkdir()
        original.rename(moved)
        moved.write_text(moved.read_text().replace("authentication", "blueberry"))
        assert run(binary, home, [*args, "blueberry"], fixture=True)["meta"]["total"] == 1
        assert run(binary, home, [*args, "--no-refresh", "unfinished"], fixture=True)["meta"]["total"] == 1
        # A duplicate in two present files remains a conflict.
        original.write_bytes(moved.read_bytes())
        run(binary, home, args, fixture=True, success=False)
        assert run(binary, home, [*args, "--no-refresh"], fixture=True)["meta"]["total"] == 2
        original.unlink()
        other.unlink()
        assert run(binary, home, args, fixture=True)["meta"]["total"] == 1


def check_ranking(binary, rust):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        old = fixtures(home)
        recent = codex(home, 2, "Review authentcation")
        now = int(time())
        for path, age in [(old, 90 * 86400), (recent, 3600)]:
            os.utime(path, (now - age, now - age))
        for query, order in [("authentication", [1, 2]), ("token", [2, 1])]:
            args = ["-a", "codex", query]
            output = run(binary, home, args, fixture=True)
            assert [int(s["id"][-12:]) for s in output["sessions"]] == order, output
            if rust:
                assert output == run(rust, home, args), query
            for offset, row in enumerate(output["sessions"]):
                page = run(binary, home, ["--no-refresh", "--limit", "1",
                                         "--offset", str(offset), *args], fixture=True)
                assert page["sessions"] == [row]


def benchmark(binary, name, size, turns, varied):
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        first = fixtures(home)
        codex(home, 1, 'Review "authentication" 🐛', turns, varied)
        for n in range(2, size + 1):
            codex(home, n, f"Update migration {n}", turns, varied)
        input_bytes = sum(p.stat().st_size for p in first.parent.glob("*.jsonl"))

        def timed(*args, expected=None):
            start = perf_counter_ns()
            output = run(binary, home, args)
            elapsed = (perf_counter_ns() - start) / 1e6
            assert output["meta"]["total"] == (size + 2 if expected is None else expected)
            return elapsed

        cold = timed()
        warm = statistics.median(timed() for _ in range(5))
        search = statistics.median(timed("--no-refresh", "authentication", expected=1)
                                   for _ in range(9))
        codex(home, size + 1, "Another session", turns, varied)
        delta = timed(expected=size + 3)
        if turns > 1:
            timed("--no-refresh", "verificationcomplete", expected=size + 1)
        index = home / (".cache/fast-resume-blood/tallyho-v2" if name == "tallyho"
                        else ".cache/fast-resume/tantivy_index")
        assert index.is_dir(), index
        disk = sum(p.stat().st_size for p in index.rglob("*") if p.is_file())
        print(f"{name} {size+2} sessions, varied={varied}, codex_bytes={input_bytes}, ms: cold={cold:.2f} warm={warm:.2f} "
              f"search={search:.2f} one_added={delta:.2f} index_bytes={disk}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--rust", type=Path)
    parser.add_argument("--bench", nargs="+", type=int)
    parser.add_argument("--turns", type=int, default=1, help="Codex turns per benchmark session")
    parser.add_argument("--varied", action="store_true", help="use unique alphanumeric identifiers")
    args = parser.parse_args()
    if args.turns < 1 or any(n < 1 for n in args.bench or []):
        parser.error("benchmark sizes and turn counts must be positive")
    binary = args.binary.resolve()
    rust = args.rust.resolve() if args.rust else None
    check_discovery(binary)
    check_refresh_trace(binary)
    check_commands(binary)
    check_human_output(binary, rust)
    check_adapters(binary, rust)
    check_ranking(binary, rust)
    check_fixtures(binary, rust)
    check_move(binary)
    for size in args.bench or []:
        benchmark(binary, "tallyho", size, args.turns, args.varied)
        if rust:
            benchmark(rust, "rust", size, args.turns, args.varied)
