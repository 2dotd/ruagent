#!/usr/bin/env python3
"""Splice scripts/mcp_golden/vectors.jsonl into src/mcp_tests.rs.

Generates the const tables between the GOLDEN markers — never hand-edit the
generated region. Rust string escaping handles \\u0000 (NUL) as \\0.
"""
import json
import re
import sys

SCRIPT_DIR = __file__.rsplit("/", 1)[0]
VECTORS = f"{SCRIPT_DIR}/vectors.jsonl"
TESTS = f"{SCRIPT_DIR}/../../src/mcp_tests.rs"


def rust_str(s: str) -> str:
    out = []
    for ch in s:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\0":
            out.append("\\0")
        elif ord(ch) < 0x20 or ord(ch) == 0x7F:
            out.append(f"\\u{{{ord(ch):x}}}")
        else:
            out.append(ch)
    return '"' + "".join(out) + '"'


def splice(src: str, marker: str, const_name: str, ty: str, rows: list[str]) -> str:
    pattern = re.compile(
        rf"(// BEGIN GOLDEN {marker}[^\n]*\n)const {const_name}: &\[[^\n]*\] = &\[\];\n"
        rf"(// END GOLDEN {marker}[^\n]*\n)"
    )
    body = "\n".join(rows)
    src, n = pattern.subn(
        lambda m: f"{m.group(1)}const {const_name}: {ty} = &[\n{body}\n];\n{m.group(2)}",
        src,
        count=1,
    )
    if n != 1:
        sys.exit(f"splice failed for {marker} ({const_name})")
    return src


def main() -> None:
    url_rows, tool_rows = [], []
    with open(VECTORS) as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            v = json.loads(line)
            if v["kind"] == "url":
                url_rows.append(
                    f"    ({rust_str(v['in'])}, {'true' if v['out'] else 'false'}),"
                )
            elif v["kind"] == "tool":
                tool_rows.append(
                    f"    ({rust_str(v['ns'])}, {rust_str(v['name'])}, {rust_str(v['out'])}),"
                )
            else:
                sys.exit(f"unknown vector kind: {v['kind']}")

    src = open(TESTS).read()
    src = splice(src, "URL VECTORS", "GOLDEN_URL_VECTORS", "&[(&str, bool)]", url_rows)
    src = splice(src, "TOOL VECTORS", "GOLDEN_TOOL_VECTORS", "&[(&str, &str, &str)]", tool_rows)
    open(TESTS, "w").write(src)
    print(f"spliced {len(url_rows)} url + {len(tool_rows)} tool vectors")


if __name__ == "__main__":
    main()
