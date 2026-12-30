"""Run python3 -ISB query_test.py ./fr-blood ./fr in the measure.md sandbox.

Keep compare.py beside this script. Numeric IDs in diagnostics
refer to the synthetic Codex sessions below.
"""

import argparse
import json
import os
import re
import runpy
import subprocess
import tempfile
import time
from collections import Counter
from pathlib import Path

# First user message, workspace, age in hours. Avoid date filter boundaries.
SESSIONS = {
    1: ("Review authentication", "vaultbackend", 90 * 24),
    2: ("Review authentcation", "vaultbackend", 1),
    3: ("Amber plume", "web client", 14 * 24),
    4: ("Amber lantern", "web client", 3 * 24),
    5: ("Violet plume", "mobile", 15 * 24),
    6: ("Café 東京駅", "mobile", 8),
}
NEWEST = [2, 6, 4, 3, 5, 1]


def environment(home):
    env = {"HOME": str(home), "TZ": "UTC", "LANG": "C", "PATH": "/nonexistent"}
    for key in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "TMPDIR"):
        directory = home / key
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    return env


def seed(home, helpers):
    now = int(time.time())
    ids = {}
    for n, (prompt, folder, hours) in SESSIONS.items():
        path = helpers["codex"](home, n, prompt)
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        meta = rows[0]["payload"]
        ids[meta["id"]] = n
        meta["cwd"] = "/repo/" + folder
        # Equal-length replies within each pair. The higher-frequency reply
        # is slightly older in the control and much older in the decay case.
        if n in (1, 2, 3, 5):
            term = "decayprobe" if n in (1, 2) else "frequency"
            tail = [term] * 3 if n in (1, 5) else ["green", "blue", "yellow"]
            rows[2]["payload"]["content"][0]["text"] += " " + " ".join([term, *tail])
        if n == 6:
            rows.append({"type": "event_msg", "payload": {
                "type": "user_message", "message": "saffron"}})
            rows.append({"type": "response_item", "payload": {
                "role": "assistant", "content": [{"type": "output_text", "text": "marigold"}]}})
        helpers["write"](path, *rows)
        stamp = now - hours * 3600
        os.utime(path, (stamp, stamp))
    return ids


def totals(text):
    if text.strip() == "No sessions indexed.":
        return (0, 0)
    fields = dict(re.findall(r"^ *Total (sessions|messages)[ \t]+(\d+)\s*$", text, re.MULTILINE))
    return int(fields["sessions"]), int(fields["messages"])


def listing(text, ids, offset, limit, full):
    data = json.loads(text)
    if data["schema_version"] != 1:
        raise ValueError("unexpected schema version")
    found = []
    for row in data["sessions"]:
        n = ids[row["id"]]
        if row["agent"] != "codex" or row["message_count"] != (2 if n == 6 else 1):
            raise ValueError(f"session {n}: invalid agent or user message count")
        found.append(n)
    if len(set(found)) != len(found):
        raise ValueError(f"duplicate IDs: {found}")
    total = len(found) if full is None else len(full)
    size = max(0, total - offset) if limit is None else limit
    end = offset + len(found)
    state = "past_end" if total and offset >= total else "more" if end < total else "complete"
    meta = {
        "state": state, "total": total, "offset": offset, "limit": size,
        "returned": len(found), "next_offset": end if end < total else None,
    }
    if data["meta"] != meta:
        raise ValueError(f"meta={data['meta']} expected={meta}")
    if full is not None and found != full[offset:offset + size]:
        raise ValueError(f"page={found} expected={full[offset:offset + size]}")
    return found


def suite(home, env, commands, helpers, *, transpositions=False):
    ids = seed(home, helpers)
    counts = Counter()

    def report(kind, case, detail):
        counts[kind] += 1
        print(f"{kind}: {case}: {detail}")

    def both(args, *, fresh=False, stats=False, offset=0, limit=None, baseline=None):
        flags = ["--stats"] if stats else ["--json", "--offset", str(offset)]
        if not stats:
            flags.extend(["--all"] if limit is None else ["--limit", str(limit)])
        if not fresh:
            flags.append("--no-refresh")
        results = {}
        for name, cmd in commands.items():
            try:
                proc = subprocess.run([*cmd, *flags, *args], cwd=home, env=env, timeout=30,
                                      stdin=subprocess.DEVNULL, capture_output=True, encoding="utf-8", check=False)
                if proc.returncode:
                    raise ValueError(f"exit={proc.returncode} stderr={proc.stderr[:400]!r}")
                if stats:
                    results[name] = totals(proc.stdout)
                else:
                    full = baseline[name] if baseline is not None else None
                    results[name] = listing(proc.stdout, ids, offset, limit, full)
            except (ValueError, KeyError, TypeError, OSError, subprocess.TimeoutExpired) as exc:
                report("failure", [*flags, *args], f"{name}: {exc}")
        return results

    def query(args, expected, *, ordered=False, fresh=False, pages=False):
        case = args or ("initial inventory" if fresh else "cached inventory")
        results = both(args, fresh=fresh)
        for name, found in results.items():
            if set(found) != set(expected):
                report("failure", case, f"{name} membership={found} expected={expected}")
            elif ordered and found != expected:
                report("failure", case, f"{name} order={found} expected={expected}")
        if len(results) != 2:
            return
        rust, blood = results["rust"], results["tallyho"]
        if set(rust) == set(blood):
            counts["same_membership"] += 1
            if rust == blood:
                counts["same_order"] += 1
            else:
                report("order_difference", case, results)
        if pages:
            # Compare slices against each engine's own full ranking.
            for offset in range(0, len(expected) + 2, 2):
                counts["pages"] += len(both(args, offset=offset, limit=2, baseline=results))
            counts["pages"] += len(both(args, offset=1, baseline=results))

    query((), NEWEST, fresh=True, ordered=True)
    query((), NEWEST, ordered=True, pages=True)
    # Equal text, different ages; then an old exact match against a fresh typo.
    query(("-d", "vaultbackend", "token"), [2, 1], ordered=True)
    query(("authentication",), [1, 2], ordered=True)
    query(("frequency",), [5, 3], ordered=True)
    query(("decayprobe",), [2, 1], ordered=True)
    query(("amber plume",), [3, 4, 5], pages=True)
    for text, expected in [
        ("saffron", [6]), ("marigold", [6]), ("hiddenpayload", []),
        ("refresh", NEWEST), ("tokem", NEWEST), ("toekn", NEWEST),
        ("am.ber", [3, 4]), ("am.er", [3, 4]), ("am..ber", []),
        ("amb!", [3, 4]), ("am!br", []), ("abmer", [3, 4]),
        ("CAFÉ", [6]), ("caéf", [6]), ("東駅京", [6]), ("東.駅", [6]),
        ("東京", []), ("東亰駅", [6]),
        ("authent", [1, 2]), ("amb", [3, 4]), ("am", []),
        ("amber absentword", [3, 4]), ("ambrr absentword", []),
        ("ambrr pluem", [3]), ("amber pluem", [3, 4]),
        ("café", [6]), ("東京駅", [6]), ("VAULTBACK", [1, 2]),
        ("va", []), ("vaultback absentword", []),
        ("agent:codex,claude dir:web,!mobile", [3, 4]),
        ("agent:!codex", []), ('dir:"web client" amber', [3, 4]),
        ("plume -dir:mobile", [3]), ("dir:mobile,web,!client", [5, 6]),
        ("date:<7d", [2, 4, 6]), ("date:>7d", [1, 3, 5]),
        ("amber date:!<7d", [3]), ("agent:codex date:<7d dir:web amber", [4]),
    ]:
        query((text,), expected)
    query(("-a", "codex", "-d", "MOBILE", "plume"), [5])

    query(("-a", "codex", "-d", "MOBILE", "agent:claude dir:web plume"), [5])
    query(('dir:"web client" "amber plume"',), [3])
    query(("amber^3 plume",), [4, 3, 5], ordered=True, pages=True)

    # The exact parser and raw fuzzy conjunction run independently. A minus
    # can consume the fuzzy edit, while the word NOT also has to match.
    for text, expected in [
        ('"amber plume"', [3]), ('"plume amber"', [3]),
        ("amber AND plume", [3]), ("amber OR plume", [3, 4, 5]),
        ("amber NOT plume", [4]), ("+amber +plume", [3]),
        ("amber -plume", [4, 3]), ("amber -lantern", [3, 4]),
        ("amber +plume", [3, 5]), ("amber AND pluem", []),
        ("title:saffron", []), ("content:marigold", [6]),
        ("title:amber", [4, 3]), ("content:amber", [4, 3]),
        ("unknown:amber", []), ("amb*", [4, 3]), ("am*", [4, 3]),
        ("amber amber plume", [3, 4, 5]), ("CAFE\u0301", []), ("CAFE", [6]),
        ("amber OR violet AND plume", [5, 4, 3]), ("amber violet AND plume", [5, 4, 3]),
        ("amber AND plume violet", [3, 5]), ("amber AND violet OR lantern", [4]),
        ("amber AND (plume OR lantern)", [4, 3]), ("amber OR violet plume", [5, 3, 4]),
        ("amber-plume", [3]), ("amber_plume", [3]), ("amber~1", []),
        ("vaultbackend", [2, 1]), ("/repo/vaultbackend", [2, 1]),
    ]:
        query((text,), expected, ordered=True)

    # Rust distinguishes implicit exclusions, explicit NOT subqueries and
    # minus signs scoped to an AND run. Pass -- for leading minus signs.
    for text, expected in [
        ("NOT amber OR NOT plume", NEWEST), ("NOT amber AND NOT plume", []),
        ("-amber OR -plume", [3, 2, 6, 4, 5, 1]), ("-amber OR NOT plume", NEWEST),
        ("NOT amber -plume", [2, 6, 1]), ("NOT amber NOT plume", [2, 6, 1]),
        ("NOT amber OR NOT plume OR violet", [5]),
        ("(-amber -plume)", [2, 6, 1]), ("((-amber -plume))", [2, 6, 1]),
        ("(-amber AND -plume)", [2, 6, 1]), ("NOT (-amber -plume)", NEWEST),
        ("(-amber -plume) OR (-lantern -violet)", NEWEST),
        ("(-amber -plume) AND (-lantern -violet)", []),
        ("(-amber -plume) (-lantern -violet)", NEWEST),
        ("(-amber -plume) -violet", [2, 6, 4, 3, 1]),
        ("(-amber -plume) OR violet", [5]), ("(-amber -plume) AND violet", []),
        ("amber (-plume -lantern)", [4, 3]), ("amber AND (-plume -lantern)", []),
        ("amber NOT (-plume -lantern)", [4, 3]), ("amber AND (-plume AND -violet)", []),
        ("amber (NOT plume OR NOT violet)", [4, 3]),
        ("amber AND (NOT plume OR NOT violet)", []),
        ("amber /plume/ AND violet", [5, 4, 3]), ("amber AND /plume/ AND violet", []),
        ("amber AND /plume/ AND lantern", [4]), ("amber /plume/ AND violet AND lantern", [4, 3]),
        ("amber OR /plume/ AND violet", [5, 4, 3]), ("amber unknown:plume AND violet", [5, 4, 3]),
        ("amber AND plume AND OR", []), ("amber AND plume OR AND", [3]),
        ("amber AND plume AND OR violet", [5]), ("amber AND plume OR AND violet", [3, 5]),
        ("amber AND AND plume", [3, 5]), ("amber OR OR plume", [3, 4, 5]),
        ("amber AND OR", []), ("amber OR AND", [4, 3]),
        ("amber AND NOT plume", []), ("amber OR NOT plume", [4, 3]),
        ("amber AND NOT violet", []), ("NOT amber OR plume", [3, 5]),
        ("NOT amber AND plume", []), ("NOT amber plume", [5]),
        ("amber AND NOT plume OR violet", [5]), ("amber NOT plume AND violet", [4, 3]),
        ("amber AND -plume", [4]), ("amber AND -plume OR violet", [5, 4]),
        ("amber OR violet AND -plume", [4, 3]), ("amber OR -title:plume", [4, 3]),
        ("+amber AND plume OR violet", [3, 5]), ("amber AND +plume OR violet", [3, 5]),
        ("+amber -plume", [4, 3]), ("+amber OR plume", [3, 4]),
        ("amber OR +plume", [3, 5]), ("amber -plume violet", [4]),
        ("-amber", [2, 6, 5, 1, 4, 3]), ("-amber -plume", [2, 6, 3, 1]),
        ("NOT amber", [2, 6, 5, 1]), ("NOT (amber OR plume)", [2, 6, 1]),
        ("*", NEWEST), ("* NOT amber", [2, 6, 5, 1]),
        ("amber AND ...", []), ("amber AND ... OR violet", [5]),
        ("amber AND ! plume", [3, 5]), ("amber AND unknown:plume", [4, 3]),
        ("amber,plume", [3]), ("amber/plume", [3]), ("amber*plume", [3]),
        (r"amber\:plume", [3]), (r"amber\ plume", [3]), (r"amber\(plume\)", [3]),
        ("'amber plume'", [3]), ("title:'amber plume'", [3]),
        ('"amber pl"*', [3]), ('"amber lantern"~1', [4]), ('"amber violet"~1', []),
        ('"amber plume', [3]), ('amber AND "plume', [3]),
        ("(amber AND plume", [3]), ("amber AND plume)", [3]),
        ("amber AND (plume OR", [3]), ("amber AND plume OR", [3]),
        ("amber AND plume -", [3]), ("amber AND plume ()", [3]),
        ("amber (NOT plume)", [4]), ("amber (-plume) violet", [4]),
        ("amber AND (-plume)", []), ("amber OR (NOT plume)", [4, 3]),
        ("amber AND (NOT violet)", []), ("NOT NOT amber", NEWEST),
        ("amber NOT NOT plume", [4, 3]), ("amber AND NOT NOT plume", []),
        ("amber / plume", [4, 3]), ("amber /plume/", [4, 3]), ("amber /plume", [4, 3]),
        ("/plume/", []), ("/amber", [4, 3]), ("/repo/mobile", [6, 5]),
        ("amber /plume/ violet", [5, 4, 3]), ("amber AND /plume/", [4, 3]),
        ("amber title:/plume/", [4, 3]), ("amber NOT (NOT plume)", [4, 3]),
        ("NOT (NOT amber)", NEWEST), ("NOT NOT NOT amber", NEWEST),
        ("amber AND NOT plume OR NOT violet", []), ("amber OR NOT plume OR NOT violet", [4, 3]),
        ("amber AND -plume AND -violet", [4]), ("amber AND (-plume OR violet)", []),
        ("amber AND NOT (plume AND violet)", []), ("amber OR (violet NOT plume)", [4, 3]),
        ("amber (plume NOT violet)", [3, 4]), ("amber AND plume NOT (violet OR review)", [3]),
        ("amber -plume AND -lantern", [4, 3]), ("amber OR -plume AND -lantern", [4, 3]),
        ("amber AND plume AND -violet OR lantern", [4, 3]), ("-amber AND -plume", [2, 6, 1]),
        ("amber AND 'plume", [3]), ("amber AND 'plume violet", []),
        ("amber AND title:plume)", [3]), ("amber AND plume^", [3]),
        ("amber AND plume^2.", [3]), ("amber AND title:", [4, 3]),
    ]:
        query(("--", text), expected, ordered=True)

    # Field qualifiers prevent the independent fuzzy branch from masking
    # a missing phrase match. Keep transpositions separately selectable.
    query(('title:"plume amber"~1',), [], ordered=True)
    if transpositions:
        query(('title:"plume amber"~2',), [3], ordered=True)
        query(('content:"token refresh"~2',), [4, 6, 2, 3, 5, 1], ordered=True)

    # Stats honors CLI filters and ignores the entire positional query.
    for args, expected in [((), (6, 7)), (("-a", "codex"), (6, 7)),
                           (("-d", "mobile"), (2, 3)), (("-d", "missing"), (0, 0)),
                           (("marigold",), (6, 7)), (("agent:claude dir:web date:<7d",), (6, 7)),
                           (("-d", "mobile", "dir:web marigold"), (2, 3))]:
        results = both(args, stats=True)
        for name, actual in results.items():
            if actual != expected:
                report("failure", f"stats {args}", f"{name} totals={actual} expected={expected}")
            else:
                counts["stats"] += 1

    # Close lengths share a Tantivy fieldnorm, so recency breaks the tie.
    # A much longer reply still ranks last even though it is the newest.
    now = int(time.time())
    for n, fill in [(7, 96), (8, 97), (9, 200)]:
        path = helpers["codex"](home, n, "Review lengths")
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        ids[rows[0]["payload"]["id"]] = n
        rows[2]["payload"]["content"][0]["text"] = "normprobe" + " filler" * fill
        helpers["write"](path, *rows)
        stamp = now - (10 - n) * 60
        os.utime(path, (stamp, stamp))
    query(("normprobe",), [8, 7, 9], ordered=True, fresh=True, pages=True)

    # Replace two existing documents, changing term frequencies and lengths.
    # Each engine keeps its original index across the refresh.
    for n, title, age in [(3, "Violet lantern", 10), (4, "Amber violet", 11)]:
        path = helpers["codex"](home, n, title)
        stamp = now - age * 3600
        os.utime(path, (stamp, stamp))
    query(("amber",), [4], ordered=True, fresh=True)
    for text, expected in [
        ("title:amber OR title:violet", [4, 3, 5]),
        ("title:plume OR title:lantern", [3, 5]),
        # Both live terms occur once. The two replaced documents contained
        # amber twice and lantern once, enough to outweigh the 1.1 boost.
        ("title:lantern OR title:amber^1.1", [3, 4]),
        ("title:plume OR title:review", [5, 9, 8, 7, 2, 1]),
        ("title:violet OR title:review", [3, 4, 5, 9, 8, 7, 2, 1]),
        ("content:frequency OR content:violet", [5, 3, 4]),
        ("violet NOT plume", [3, 4]),
        ("violet (-plume -lantern)", [3, 4, 5]),
        ("violet AND (plume OR lantern)", [3, 5]),
        ("NOT (violet OR review)", [6]),
        ("title:violet AND -title:amber", [3, 5]),
        ("amber OR plume OR lantern", [3, 4, 5]),
        ("frequency", [5]),
        ("token", [3, 4, 6, 2, 5, 1]),
        ("normprobe", [8, 7, 9]),
    ]:
        query(("--", text), expected, ordered=True)

    # A second operator can match as a literal word.
    path = helpers["codex"](home, 10, "Amber and or")
    ids[json.loads(path.read_text().splitlines()[0])["payload"]["id"]] = 10
    query(("amber AND OR",), [10], ordered=True, fresh=True)
    query(("amber AND AND",), [10], ordered=True)

    print("summary:", json.dumps({"failure": 0, **counts}, sort_keys=True))
    return int(bool(counts["failure"] or counts["order_difference"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("blood", type=Path)
    parser.add_argument("rust", type=Path)
    parser.add_argument("--transpositions", action="store_true",
                        help="include the Tantivy phrase transposition fixtures")
    args = parser.parse_args()
    if not (Path("/.dockerenv").exists() or Path("/run/.containerenv").exists()
            or os.environ.get("FR_BENCH_SANDBOX") == "1"):
        parser.error("requires an isolated container; see measure.md")
    if any(line.split(":")[0].strip() != "lo"
           for line in Path("/proc/net/dev").read_text().splitlines()[2:]):
        parser.error("disable sandbox networking")
    os.umask(0o077)
    here = Path(__file__).resolve().parent
    compare = runpy.run_path(str(here / "compare.py"))
    commands = {"rust": [args.rust.resolve(strict=True)],
                "tallyho": [args.blood.resolve(strict=True)]}
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        home = Path(tmp)
        return suite(home, environment(home), commands, compare, transpositions=args.transpositions)


if __name__ == "__main__":
    raise SystemExit(main())
