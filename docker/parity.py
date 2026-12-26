#!/usr/bin/env python3
"""Go ↔ Rust test parity.

  parity.py pkgs <crate>   print the Go package patterns owned by <crate> (for go-ref)
  parity.py report         write reports/TEST-PARITY.md

Go side: top-level `func TestXxx(t *testing.T)` in each package's *_test.go (static, includes
build-tagged files), annotated with pass/skip/fail from reports/go-ref-*.tsv when present.
Rust side: a Go test counts as covered when its name appears in a ledger row of any
docs/port/*.md (rows are `| Go | Rust | status |`); status = first word of the last cell.
Short forms like "`TestA_B`, `_C`" expand `_C` to `TestA_C`.
Env: REF=docker-agent root (default ../docker-agent), ROOT=ruagent root (default .).
"""
import collections
import glob
import os
import re
import sys

REF = os.environ.get("REF", "../docker-agent")
ROOT = os.environ.get("ROOT", ".")

SUPPORT = ("atomicfile backoff browser concurrent configsize echolog effort elicitationform feedback fsx "
           "fuzzy gitbranch gitroot history httpsec input internal/portcullistest jsonpatch logging lrucache "
           "markdowntransform memoize mermaid modelerrors path paths profiling reference safety shellpath "
           "sound sqliteutil testutil tour userid version worktree/namesgenerator").split()

# (regex on Go package dir relative to REF, crate). First match wins; order = most specific first.
RULES = [
    (r"pkg/tools/builtin/agent(/.*)?", "runtime"),
    (r"pkg/tools/builtin/mcpcatalog(/.*)?", "mcp"),
    (r"pkg/tools/mcp(/.*)?", "mcp"),
    (r"pkg/tools(/.*)?", "tools"),
    (r"pkg/permissions(/.*)?", "tools"),
    (r"pkg/chat(/.*)?|pkg/harness|pkg/promptattach|pkg/rag/prompts", "core"),
    (r"pkg/config/(latest|types|legacy|hcl|httprelay|v\d+)(/.*)?|pkg/hooks/events", "config"),
    (r"pkg/config(/sources|/ocisource)?(/.*)?|pkg/oci(/.*)?", "configload"),
    (r"pkg/(environment|httpclient|chatgpt|modelsdev|modelinfo)(/.*)?", "platform"),
    (r"pkg/model(/.*)?|pkg/rag/types", "model"),
    (r"pkg/hooks(/.*)?", "hooks"),
    (r"pkg/memory(/.*)?", "memory"),
    (r"pkg/fake(/.*)?", "fake"),
    (r"pkg/(runtime|session|agent|team|compaction|toolapproval|sessiontitle|plans|modelpicker)(/.*)?", "runtime"),
    (r"pkg/(teamloader|bootstrap|creator|embeddedchat|codingharness|internal/serveteam)(/.*)?", "teamloader"),
    (r"cmd(/.*)?|e2e(/.*)?|\.", "cli"),
    (r"pkg/(%s)(/.*)?" % "|".join(map(re.escape, SUPPORT)), "support"),
]
CRATES = ["support", "core", "config", "platform", "model", "configload", "hooks", "memory",
          "fake", "tools", "mcp", "runtime", "teamloader", "cli"]
TEST_RE = re.compile(r"^func (Test\w+)\(\w+ \*testing\.T\)", re.M)


def crate_of(pkg):
    for rx, crate in RULES:
        if re.fullmatch(rx, pkg):
            return crate
    return None


def go_tests():
    """{pkg: [TestName…]} for every Go package with tests."""
    out = collections.defaultdict(list)
    for f in glob.glob(f"{REF}/**/*_test.go", recursive=True):
        rel = os.path.relpath(os.path.dirname(f), REF)
        if rel.startswith(("vendor", "docs")) or "/testdata" in f:
            continue
        out[rel] += TEST_RE.findall(open(f, errors="replace").read())
    return out


def go_ref_results():
    """{(pkg, test): action} from reports/go-ref-*.tsv (top-level tests only)."""
    res = {}
    for f in glob.glob(f"{ROOT}/reports/go-ref-*.tsv"):
        for line in open(f):
            parts = line.rstrip("\n").split("\t")
            if len(parts) == 3 and "/" not in parts[2]:
                act, pkg, test = parts
                res[(pkg.removeprefix("github.com/docker/docker-agent/") or ".", test)] = act
    return res


def ledger():
    """{GoTestName: (status, ledger file)}"""
    out = {}
    for f in glob.glob(f"{ROOT}/docs/port/*.md"):
        if os.path.basename(f) in ("INVENTORY.md", "WAVES.md"):
            continue
        for line in open(f, errors="replace"):
            if not line.startswith("|") or "Test" not in line:
                continue
            cells = [c.strip() for c in line.strip().strip("|").split("|")]
            status = (re.findall(r"[a-zA-Z]+", cells[-1]) or ["?"])[0].lower()
            first = cells[0]
            names, base = [], None
            for tok in re.findall(r"\bTest\w+|(?<![\w])_\w+", first):
                if tok.startswith("Test"):
                    names.append(tok)
                    base = tok.split("_")[0]
                elif base:
                    names.append(base + tok)
            for n in names:
                out.setdefault(n, (status, os.path.basename(f)))
    return out


def norm(name):
    return re.sub(r"[^a-z0-9]", "", name.lower())


def rust_tests():
    """{crate_short: {normalized last path segment of every Rust test in junit-<crate>.xml}}"""
    import xml.etree.ElementTree as ET
    out = collections.defaultdict(set)
    for f in glob.glob(f"{ROOT}/reports/junit-ruagent-*.xml"):
        if os.path.getsize(f) == 0:
            continue
        crate = os.path.basename(f)[len("junit-ruagent-"):-4]
        for tc in ET.parse(f).getroot().iter("testcase"):
            seg = tc.get("name", "").split("::")[-1]
            out[crate].add(norm(seg.removeprefix("test_")))
    return out


def name_match(go_name, rust_names):
    """TestFoo_BarBaz ↔ foo_bar_baz / test_foo_bar_baz (case/underscore-insensitive)."""
    return norm(go_name.removeprefix("Test")) in rust_names


def cmd_pkgs(crate):
    pk = sorted(p for p in go_tests() if crate_of(p) == crate)
    print(" ".join("./" + p if p != "." else "." for p in pk))


def cmd_report():
    tests, ref, led, rs = go_tests(), go_ref_results(), ledger(), rust_tests()
    by_crate = collections.defaultdict(list)  # crate -> [(pkg, test)]
    unmapped = 0
    for pkg, names in tests.items():
        c = crate_of(pkg)
        if c is None:
            unmapped += len(names)
            continue
        for n in names:
            by_crate[c].append((pkg, n))
    lines = ["# Test parity: docker-agent Go → ruagent Rust", "",
             "Generated by `docker/parity.py report`. Go tests = top-level `func Test*` per package "
             "(static scan; go-ref column from `reports/go-ref-*.tsv`). Covered = named in a ledger row "
             "of `docs/port/*.md` with status ported/adapted, or (no ledger row) a Rust test in "
             "`reports/junit-ruagent-<crate>.xml` with the same name modulo case/underscores/`Test` prefix. "
             "Crate mapping follows PORTING.md.", "",
             "| crate | Go tests | go-ref pass/skip/fail | Rust tests | ledger ported | adapted | name-matched | skipped/deferred | missing | parity |",
             "|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|"]
    gaps = []
    for c in CRATES:
        rows = by_crate.get(c, [])
        if not rows:
            continue
        cnt = collections.Counter()
        refc = collections.Counter(ref.get(r) for r in rows)
        missing = collections.defaultdict(list)
        for pkg, n in rows:
            st = led.get(n, (None,))[0]
            if st == "ported":
                cnt["ported"] += 1
            elif st == "adapted":
                cnt["adapted"] += 1
            elif st is not None:
                cnt["other"] += 1
            elif name_match(n, rs.get(c, set())):
                cnt["named"] += 1
            else:
                cnt["missing"] += 1
                missing[pkg].append(n + ("" if (pkg, n) not in ref else f" ({ref[(pkg, n)]})"))
        tot = len(rows)
        cov = 100 * (cnt["ported"] + cnt["adapted"] + cnt["named"]) / tot
        refs = f"{refc['pass']}/{refc['skip']}/{refc['fail']}" if any(refc[k] for k in ("pass", "skip", "fail")) else "—"
        lines.append(f"| {c} | {tot} | {refs} | {len(rs.get(c, ()))} | {cnt['ported']} | {cnt['adapted']} | {cnt['named']} "
                     f"| {cnt['other']} | {cnt['missing']} | {cov:.1f}% |")
        gaps += ["", f"### {c} — {cnt['missing']} Go tests with no Rust counterpart", ""]
        for pkg in sorted(missing):
            gaps.append(f"- `{pkg}` ({len(missing[pkg])}): " + ", ".join(f"`{n}`" for n in sorted(missing[pkg])))
    lines += ["", f"Go tests in packages outside wave-1/2 crates (deferred waves): {unmapped}.",
              "", "## Go tests with no Rust counterpart (per crate, per package)"] + gaps
    os.makedirs(f"{ROOT}/reports", exist_ok=True)
    open(f"{ROOT}/reports/TEST-PARITY.md", "w").write("\n".join(lines) + "\n")
    print("\n".join(lines[:8 + len(CRATES)]))


if __name__ == "__main__":
    if sys.argv[1:2] == ["pkgs"]:
        cmd_pkgs(sys.argv[2])
    else:
        cmd_report()
