"""Synthetic Linux CLI benchmark. Requires the sandbox described in measure.md."""

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
from pathlib import Path
from statistics import median

# Forking the generator can set the child's Linux peak RSS before exec.
# Start a small fresh launcher outside the timer for each command.
LAUNCH = """
import os, sys, time
start = time.perf_counter_ns()
pid = os.posix_spawn(sys.argv[1], sys.argv[1:], os.environ)
_, status, usage = os.wait4(pid, 0)
elapsed = time.perf_counter_ns() - start
if status:
    sys.exit(1)
print(elapsed, usage.ru_maxrss, file=sys.stderr)
"""


def environment(home):
    env = {"HOME": str(home), "TZ": "UTC", "LANG": "C", "PATH": "/nonexistent"}
    for key in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "TMPDIR"):
        directory = home / key
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    return env


def session_id(n):
    return f"00000000-0000-4000-8000-{n:012d}"


TOPICS = [
    ("Review refresh tokens", "auth", "Clock skew can expire a valid token. Check both timestamps."),
    ("Fix duplicated rows", "db", "The migration needs a unique constraint on the tenant key."),
    ("Investigate broken builds", "infra", "Include the compiler version in the shared cache key."),
    ("Improve keyboard navigation", "web", "Restore focus after closing the confirmation dialog."),
    ("Profile upload timeouts", "api", "A slow client holds an idle connection past the deadline."),
    ("Trim JavaScript bundles", "app", "Load the chart renderer asynchronously on first use."),
    ("Check message retries", "queue", "Make acknowledgements idempotent and cap the retry count."),
    ("Trace memory spikes", "storage", "Bound the read buffer and release it after each chunk."),
]


def turns(n, messages, varied):
    # One in ten sessions matches. Cycle those matches through all
    # lengths too, including when the maximum is a multiple of ten.
    return 2 * (1 + (n // 10 + 3 * (n % 10)) % messages) if varied else messages


def transcript(home, n, messages, updated=False, varied=False):
    sid = session_id(n)
    path = home / f".codex/sessions/2026/06/28/rollout-2026-06-28T12-00-00-{sid}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    tag = "quartztrail" if updated or n % 10 == 0 else "cedarbridge"
    title, project, reply = TOPICS[(n * 31 + n // 7) % len(TOPICS)]
    messages = turns(n, messages, varied)
    with path.open("w", encoding="utf-8") as out:
        def emit(kind, payload):
            print(json.dumps({"type": kind, "payload": payload}), file=out)

        emit("session_meta", {"id": sid, "cwd": f"/repo/{project}" if varied else "/repo/api"})
        for i in range(messages):
            text = f"Inspect component{n}x{i} and verify the response in the integration suite."
            if varied:
                if i == 0:
                    text = f"{title} for issue {n} in {project}."
                elif i % 2:
                    text = f"{reply} See src/{project}/worker.rs:{(n + 11 * i) % 512}."
                else:
                    text = f"Can you test case {n} with a {i * 3 + n % 17} second timeout?"
            if i == messages - 1:
                text += f" Check {tag}."
            if i % 2:
                emit("response_item", {"role": "assistant", "content": [
                    {"type": "output_text", "text": text}]})
            else:
                emit("event_msg", {"type": "user_message", "message": text})
    stamp = 1784111000 + (n if varied else 0) + (1000000 if varied else 1) * int(updated)
    os.utime(path, (stamp, stamp))
    return path


def invoke(home, env, command):
    with tempfile.TemporaryFile(dir=home) as out:
        # A timeout must stop the measured command as well as its launcher.
        with subprocess.Popen(
            [sys.executable, "-ISB", "-c", LAUNCH, *command],
            cwd=home, env=env, stdin=subprocess.DEVNULL,
            stdout=out, stderr=subprocess.PIPE, start_new_session=True,
        ) as launcher:
            try:
                _, diagnostics = launcher.communicate(timeout=300)
            except BaseException:
                if launcher.returncode is None:
                    try:
                        os.killpg(launcher.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                raise
        if launcher.returncode:
            raise SystemExit("CLI failed")
        ns, rss = map(int, diagnostics.splitlines()[-1].split())
        out.seek(0)
        return json.load(out), {"ms": ns / 1e6, "peak_rss_kib": rss}


def verify(output, expected, messages, varied=False, limit=None):
    rows = output["sessions"]
    ids = [row["id"] for row in rows]
    meta = output["meta"]
    wanted = len(expected) if limit is None else min(limit, len(expected))
    if (output["schema_version"] != 1 or meta["total"] != len(expected)
            or meta["returned"] != len(ids) or len(ids) != wanted
            or len(set(ids)) != wanted or not set(ids) <= expected
            or any(row["agent"] != "codex" or row["message_count"] !=
                   (turns(int(row["id"][-12:]), messages, varied) + 1) // 2 for row in rows)):
        raise SystemExit(f"Invalid results: expected {len(expected)} sessions, "
                         f"received {len(ids)}, missing {len(expected.difference(ids))}")
    return ids


def benchmark(args, name, command, reference):
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        home = Path(tmp)
        env = environment(home)
        cache = Path(env["XDG_CACHE_HOME"])
        if name == "rust":
            version = subprocess.run(
                [*command, "--version"], env=env, cwd=home, stdin=subprocess.DEVNULL,
                capture_output=True, timeout=10, check=True)
            if version.stdout.split() != [b"fr", b"2.17.0"]:
                raise SystemExit("Expected fr 2.17.0")
            cache /= "fast-resume/tantivy_index"
        else:
            cache /= "fast-resume-blood/tallyho-v2"

        files = [transcript(home, n, args.messages, varied=args.scale) for n in range(args.sessions)]
        all_ids = {session_id(n) for n in range(args.sessions)}
        hits = {session_id(n) for n in range(0, args.sessions, 10)}
        samples = []
        search_pages = []
        report = {"input_bytes": sum(p.stat().st_size for p in files), "runs": samples}

        def run(phase, expected, *query):
            page = ["--limit", "20"] if args.scale else ["--all"]
            output, sample = invoke(home, env, [*command, "--json", *page, "-a", "codex", *query])
            ids = verify(output, expected, args.messages, args.scale, 20 if args.scale else None)
            if args.scale:
                sample["total"] = len(expected)
                if "quartztrail" not in query:
                    latest = sorted(expected, reverse=True)
                    if phase == "cached_inventory":
                        latest.remove(session_id(1))
                        latest.insert(0, session_id(1))
                    if ids != latest[:20]:
                        raise SystemExit(f"{name} {phase}: incorrect recency order")
            disk = sum(p.stat().st_size for p in cache.rglob("*") if p.is_file())
            if not disk or (name != "rust" and not (cache / "CURRENT").is_file()):
                raise SystemExit(f"{name}: missing index")
            sample.update(phase=phase, hits=len(ids), index_bytes=disk)
            if "quartztrail" in query:
                baseline = reference.setdefault(phase, ids)
                key = "same_order_as_first_rust_run" if args.rust else "same_order_as_first_previous_run"
                sample[key] = ids == baseline
                if args.scale:
                    search_pages.append((phase, ids))
            samples.append(sample)
            return sample["ms"]

        def verify_pages():
            if not args.scale:
                return
            full, _ = invoke(home, env, [*command, "--json", "--all", "-a", "codex",
                                         "--no-refresh", "quartztrail"])
            ranked = verify(full, hits, args.messages, varied=True)
            for phase, ids in search_pages:
                if ids != ranked[:20]:
                    raise SystemExit(f"{name} {phase}: page differs from full search")
            search_pages.clear()

        run("initial", all_ids)
        times = sorted(run("unchanged", hits, "quartztrail") for _ in range(args.repeats))
        report["unchanged_median_ms"] = median(times)
        report["unchanged_p95_ms"] = times[(95 * len(times) - 1) // 100]
        if args.scale:
            cached = sorted(run("cached_search", hits, "--no-refresh", "quartztrail")
                            for _ in range(args.repeats))
            report["cached_median_ms"] = median(cached)
            report["cached_p95_ms"] = cached[(95 * len(cached) - 1) // 100]
            run("cached_recent", all_ids, "--no-refresh")
            verify_pages()
        transcript(home, 1, args.messages, updated=True, varied=args.scale)
        hits.add(session_id(1))
        run("updated", hits, "quartztrail")
        verify_pages()
        files[0].unlink()
        hits.remove(session_id(0))
        all_ids.remove(session_id(0))
        run("deleted", hits, "quartztrail")
        run("cached_inventory", all_ids, "--no-refresh")
        verify_pages()
        return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("blood", type=Path)
    parser.add_argument("rust", type=Path, nargs="?", help="Rust fr 2.17.0; optional with --previous")
    parser.add_argument("--sessions", type=int, help="sessions per engine (500, or 10000 with --scale)")
    parser.add_argument("--messages", type=int, default=10)
    parser.add_argument("--repeats", type=int, default=7)
    parser.add_argument("--scale", action="store_true", help="varied dialogues and timed 20-row pages")
    parser.add_argument("--previous", type=Path, help="also measure an earlier fr-blood binary")
    args = parser.parse_args()
    if not args.rust and not args.previous:
        parser.error("supply the Rust binary, --previous, or both")
    if args.sessions is None:
        args.sessions = 10000 if args.scale else 500
    if args.sessions < 2 or args.messages < 1 or args.repeats < 1:
        parser.error("need at least two sessions, one message and one repeat")
    if not (Path("/.dockerenv").exists() or Path("/run/.containerenv").exists()
            or os.environ.get("FR_BENCH_SANDBOX") == "1"):
        parser.error("requires an isolated container; see measure.md")
    if any(line.split(":")[0].strip() != "lo"
           for line in Path("/proc/net/dev").read_text().splitlines()[2:]):
        parser.error("disable sandbox networking")
    os.umask(0o077)
    blood = str(args.blood.resolve(strict=True))
    reference = {}
    report = {"sessions": args.sessions, "messages": args.messages, "repeats": args.repeats}
    commands = []
    if args.rust:
        commands.append(("rust", [str(args.rust.resolve(strict=True))]))
    if args.previous:
        commands.append(("previous", [str(args.previous.resolve(strict=True))]))
    commands.append(("tallyho", [blood]))
    if args.scale:
        report.update(scale=True, limit=20)
        if args.sessions < 512:
            print("Fewer than 512 sessions: split tag columns cannot be exercised.", file=sys.stderr)
    for name, command in commands:
        print(f"Measuring {name}", file=sys.stderr, flush=True)
        report[name] = benchmark(args, name, command, reference)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
