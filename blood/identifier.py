"""Compare two fr-blood releases: python3 -ISB identifier.py BEFORE AFTER."""

import json
import os
import runpy
import statistics
import sys
import tempfile
import time
from collections import defaultdict
from pathlib import Path


def compare(home, binaries, helpers, search):
    now = int(time.time())
    probes = []
    count = 0

    def add(title, body="", age=1):
        nonlocal count
        count += 1
        path = helpers["codex"](home, count, title)
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        rows[2]["payload"]["content"][0]["text"] = body
        helpers["write"](path, *rows)
        stamp = now - age * 86400 - count
        os.utime(path, (stamp, stamp))
        return count

    for prefix, number in [("DB", "5071"), ("REL", "8920"), ("UI", "2079"), ("OPS", "7610")]:
        code = prefix + number
        ticket = prefix + "-" + number
        target = add("Investigation", "archive " * 300 + f"repair {code} {ticket}", 90)
        add(f"{prefix} {number}", f"{prefix}_{number} " * 10)
        add(code + "Extended", code + "Worker")
        add(code[:-1] + "3")
        add(prefix + number.replace("0", "4"))
        swapped = prefix + number[1] + number[0] + number[2:]
        nearby = add(swapped[:-1] + "5")
        add(swapped + "Worker")
        # A substitution was intended, but another session matches a swap.
        alternative = "ZZ" + prefix + number
        recent = add(alternative[:-1] + "6")
        add("ZZ" + swapped, age=60)
        probes.append(("false swap", alternative, recent))
        probes.append(("recent", swapped[:-1] + "5", nearby))
        for group, query in [
            ("code", code), ("separator", ticket), ("mixed", code + " repair restart"),
            ("mixed", ticket + " restart restart"), ("repeat", code + " " + code),
            ("swap", swapped), ("confusable", prefix + number.replace("0", "O")),
            ("ambiguous", code[:-1] + "8"),
        ]:
            probes.append((group, query, target))

    add("Repair restart", "repair restart " * 50)
    add("Fix token", "fix fix token")
    for i in range(500):
        item = add(f"Maintenance task {i}", f"review token log MNT{1000+i}")
        if i % 47 == 0:
            probes.append(("dense", f"MNT{1000+i}", item))
    for query in ["token", "review token", "fix fix", "repair", "reviwe", "title:OPS7610",
                  '"OPS-7610"', "OPS7610 OR repair", "OPS7610 -repair", "OPS7610^2"]:
        probes.append(("control", query, None))

    initial = helpers["run"](binaries[0], home, ["-a", "codex", "--limit", "1"], fixture=True)
    assert initial["meta"]["total"] == count
    # A prefix with 500 eligible IDs exercises the picker boundary.
    full = search(binaries[1], "MNT1", "--all")
    assert len(full) == 500 and sorted(full) == sorted(search(binaries[0], "MNT1", "--all"))
    for offset in (0, 100, 400, 500):
        assert search(binaries[1], "MNT1", "--offset", str(offset), "--limit", "100") == full[offset:offset+100]
    scores = defaultdict(lambda: [[], []])
    for group, query, target in probes:
        before, after = [search(binary, query, "--all") for binary in binaries]
        assert sorted(before) == sorted(after), query
        if target is None:
            assert before == after, query
            continue
        for offset in sorted({0, 1, len(after) // 2, len(after) - 1, len(after)}):
            assert search(binaries[1], query, "--offset", str(offset), "--limit", "1") == after[offset:offset+1]
        for ranks, result in zip(scores[group], (before, after)):
            ranks.append(result.index(target) + 1)
    print(count, "Codex sessions;", len(probes), "probes + pagination; top-1 and MRR before/after")
    scores["all"] = [[rank for pair in scores.values() for rank in pair[i]] for i in range(2)]
    for group, pair in scores.items():
        print(group, *(f"{r.count(1)}/{len(r)} {statistics.mean(1/x for x in r):.3f}" for r in pair))

    for query in ["token", "review token", "OPS7610", "OPS-7610", "MNT1000", "OPS7610 review"]:
        measure(search, binaries, query)


def measure(search, binaries, query):
    samples = [[], []]
    for i in range(16):
        for j in [i % 2, 1 - i % 2]:
            start = time.perf_counter_ns()
            search(binaries[j], query, "--limit", "10")
            if i:
                samples[j].append((time.perf_counter_ns() - start) / 1e6)
    print(query, "median ms", *(round(statistics.median(s), 3) for s in samples))


def long_transcripts(home, binaries, helpers, search):
    count = 128
    for i in range(1, count + 1):
        path = helpers["codex"](home, i, "Review deployment", turns=99)
        suffix = "OPS 7610 xOps-7610 OPS-76100"
        if i % 8 == 0:
            suffix += " oPs-7610"
        with path.open("a") as out:
            out.write(json.dumps({"type": "event_msg", "payload": {
                "type": "user_message", "message": suffix}}) + "\n")
        stamp = 1784111000 - i
        os.utime(path, (stamp, stamp))

    initial = helpers["run"](binaries[0], home, ["-a", "codex", "--limit", "1"], fixture=True)
    assert initial["meta"]["total"] == count
    print(count, "long Codex sessions, 100 turns each")
    for query in ["review", "OPS-7610"]:
        before, after = [search(binary, query, "--all") for binary in binaries]
        assert len(after) == count and sorted(before) == sorted(after)
        if query == "review":
            assert before == after
        else:
            assert set(after[:count // 8]) == set(range(8, count + 1, 8))
        for offset in (0, 12, 100, count):
            assert search(binaries[1], query, "--offset", str(offset), "--limit", "20") == after[offset:offset+20]
        measure(search, binaries, query)


def run_workload(home, binaries, workload):
    helpers = runpy.run_path(str(Path(__file__).with_name("compare.py")))
    helpers["fixtures"](home)  # --fixtures requires all three synthetic stores.

    def search(binary, query, *flags):
        result = helpers["run"](binary, home, ["-a", "codex", "--no-refresh", *flags, query], fixture=True)
        return [int(row["id"][-12:]) for row in result["sessions"]]

    workload(home, binaries, helpers, search)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    binaries = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
    for workload in (compare, long_transcripts):
        with tempfile.TemporaryDirectory() as tmp:
            run_workload(Path(tmp), binaries, workload)
