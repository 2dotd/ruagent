#!/usr/bin/env python3
"""Builds reports/STATUS.md from reports/matrix.tsv, reports/junit-<crate>.xml and
reports/coverage.json (cargo llvm-cov --json --summary-only, optional)."""
import csv
import datetime
import json
import os
import re
import xml.etree.ElementTree as ET

R = "reports"


def junit(crate):
    path = f"{R}/junit-{crate}.xml"
    if not os.path.exists(path) or os.path.getsize(path) == 0:
        return None
    root = ET.parse(path).getroot()
    passed = failed = skipped = 0
    failures = []
    for tc in root.iter("testcase"):
        bad = tc.find("failure") if tc.find("failure") is not None else tc.find("error")
        if bad is not None:
            failed += 1
            msg = (bad.get("message") or (bad.text or "")).strip().splitlines()
            failures.append((tc.get("classname", ""), tc.get("name", ""), msg[0][:200] if msg else ""))
        elif tc.find("skipped") is not None:
            skipped += 1
        else:
            passed += 1
    return passed, failed, skipped, failures


def coverage():
    path = f"{R}/coverage.json"
    if not os.path.exists(path):
        return {}
    per = {}
    for f in json.load(open(path))["data"][0]["files"]:
        m = re.search(r"/crates/([^/]+)/src/", f["filename"])
        if not m:
            continue
        lines = f["summary"]["lines"]
        c, t = per.get(m.group(1), (0, 0))
        per[m.group(1)] = (c + lines["covered"], t + lines["count"])
    return per


def first_error(log, n=3):
    if not os.path.exists(log):
        return []
    out = [l.rstrip() for l in open(log, errors="replace") if l.startswith("error")]
    return out[:n]


def main():
    rows = sorted(csv.DictReader(open(f"{R}/matrix.tsv"), delimiter="\t"), key=lambda r: r["crate"])
    cov = coverage()
    ok = lambda rc: "✅" if rc == "0" else "❌"
    lines = [
        "# ruagent test status",
        "",
        f"Generated {datetime.datetime.now(datetime.timezone.utc):%Y-%m-%d %H:%M} UTC by `docker/run-tests.sh matrix`"
        " (hermetic, network none). Per-crate run: a crate that fails to build shows `build ❌` and 0 tests.",
        "",
        "| crate | build+test | passed | failed | skipped | fmt | clippy | line cov |",
        "|---|---|--:|--:|--:|---|---|--:|",
    ]
    details = []
    for r in rows:
        c = r["crate"]
        j = junit(c)
        p, f, s, fails = j if j else (0, 0, 0, [])
        short = c.removeprefix("ruagent-")
        cv = cov.get(short)
        cvs = f"{100 * cv[0] / cv[1]:.1f}%" if cv and cv[1] else "—"
        build = ok(r["test_rc"]) if j else "build ❌"
        lines.append(f"| {c} | {build} | {p} | {f} | {s} | {ok(r['fmt_rc'])} | {ok(r['clippy_rc'])} | {cvs} |")
        sect = []
        if not j and r["test_rc"] != "0":
            sect += ["Build errors:"] + [f"    {e}" for e in first_error(f"{R}/matrix/{c}.test.log")]
        for cls, name, msg in fails:
            sect.append(f"- FAIL `{name}` — {msg}")
        if r["clippy_rc"] != "0":
            sect += ["Clippy:"] + [f"    {e}" for e in first_error(f"{R}/matrix/{c}.clippy.log", 5)]
        if r["fmt_rc"] != "0":
            n = sum(1 for l in open(f"{R}/matrix/{c}.fmt.log", errors="replace") if l.startswith("Diff in"))
            sect.append(f"fmt: {n} hunks need `cargo fmt -p {c}`")
        if sect:
            details += ["", f"### {c}", ""] + sect
    lines += ["", "## Problems"] + (details or ["", "None."])
    open(f"{R}/STATUS.md", "w").write("\n".join(lines) + "\n")
    print("\n".join(lines[:6 + len(rows) + 1]))


if __name__ == "__main__":
    main()
