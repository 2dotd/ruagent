#!/usr/bin/env python3
"""Generate crates/acp/src/sdk/types_gen.rs from the pinned acp-go-sdk.

The ACP wire types in docker-agent come from `github.com/coder/acp-go-sdk`
types_gen.go (generated there by acp-go-generator). This script performs the
same mechanical translation for the Rust port: every Go struct/alias/union/const
in the transitive closure of the seeded types becomes Rust with identical wire
semantics (field tags, omitempty behavior, union discriminator-first +
presence-fallback dispatch).

Usage:
    python3 gen_types.py <path-to-acp-go-sdk@v0.13.5> [--seeds FILE] [--out FILE]

The SDK module cache path is machine specific; pass it explicitly. Seeds file
lists one Go type name per line (types used by docker-agent pkg/acp plus the
SDK Agent/Client interfaces, which are always seeded).
"""

import argparse
import re
import subprocess
import sys
from collections import OrderedDict

SDK_VERSION = "v0.13.5"

GO_KEYWORDS = {
    "as", "break", "const", "continue", "crate", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
    "super", "true", "trait", "type", "unsafe", "use", "where", "while",
    "async", "await", "dyn", "abstract", "become", "box", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
}

ALIAS_TARGETS = {
    "string": "String",
    "int": "i64",
    "int64": "i64",
    "float64": "f64",
    "bool": "bool",
    "any": "Value",
}


def alias_rust_target(target: str) -> str:
    if target in ALIAS_TARGETS:
        return ALIAS_TARGETS[target]
    if target.startswith("[]"):
        return f"Vec<{alias_rust_target(target[2:])}>"
    return target


def snake_case(name: str) -> str:
    out = []
    for i, ch in enumerate(name):
        if ch.isupper() and i > 0:
            prev = name[i - 1]
            nxt = name[i + 1] if i + 1 < len(name) else ""
            if prev.islower() or prev.isdigit() or (prev.isupper() and nxt.islower()):
                out.append("_")
        out.append(ch.lower())
    return "".join(out)


def rust_field_name(go_name: str) -> str:
    base = snake_case(go_name)
    if base in GO_KEYWORDS:
        return "r#" + base
    return base


def escape_kw(name: str) -> str:
    return "r#" + name if name in GO_KEYWORDS else name


class Field:
    def __init__(self, go_name, go_type, tag, opts):
        self.go_name = go_name
        self.go_type = go_type
        self.tag = tag  # None => json:"-"
        self.omitempty = "omitempty" in opts


class TypeDef:
    def __init__(self, name):
        self.name = name
        self.kind = None  # struct | alias | union | interface | enum-ish
        self.alias_target = None
        self.fields = []  # for struct/union
        self.methods = {}  # method name -> (body_lines, start_line)
        self.union = None  # dict: disc, cases, presence, scalar
        self.iface_methods = []  # (name, param_types, ret_types)


def parse_go(src: str):
    """Parse types_gen.go into an OrderedDict[str, TypeDef]."""
    lines = src.split("\n")
    types = OrderedDict()
    n = len(lines)
    i = 0
    while i < n:
        line = lines[i]
        m = re.match(r"^type ([A-Z][A-Za-z0-9_]*) struct \{$", line)
        if m:
            name = m.group(1)
            td = TypeDef(name)
            td.kind = "struct"
            i += 1
            while i < n and not lines[i].startswith("}"):
                fl = lines[i]
                i += 1
                if fl.lstrip().startswith("//") or not fl.strip():
                    continue
                fm = re.match(
                    r"^\t([A-Z][A-Za-z0-9_]*)\s+(\S+)\s+`json:\"([^\"]*)\"`", fl
                )
                if not fm:
                    fm = re.match(
                        r"^\t([A-Z][A-Za-z0-9_]*)\s+(\S+)\s*$", fl
                    )
                    if not fm:
                        print(f"WARN: unparsed struct field line {i}: {fl!r}", file=sys.stderr)
                        continue
                    tag, opts = None, ""
                else:
                    tag = fm.group(3)
                    parts = tag.split(",")
                    tag = parts[0]
                    opts = ",".join(parts[1:])
                f = Field(fm.group(1), fm.group(2), None if tag == "-" else tag, opts)
                td.fields.append(f)
            types[name] = td
            i += 1
            continue
        m = re.match(
            r"^type ([A-Z][A-Za-z0-9_]*) (string|int|int64|float64|bool|any|\[\][A-Za-z0-9_]+)$",
            line,
        )
        if m:
            td = TypeDef(m.group(1))
            td.kind = "alias"
            td.alias_target = m.group(2)
            types[m.group(1)] = td
            i += 1
            continue
        m = re.match(r"^type ([A-Z][A-Za-z0-9_]*) struct\{\}$", line)
        if m:
            td = TypeDef(m.group(1))
            td.kind = "struct"
            types[m.group(1)] = td
            i += 1
            continue
        m = re.match(r"^type ([A-Z][A-Za-z0-9_]*) interface \{$", line)
        if m:
            td = TypeDef(m.group(1))
            td.kind = "interface"
            i += 1
            while i < n and not lines[i].startswith("}"):
                ml = lines[i].strip()
                i += 1
                if not ml or ml.startswith("//"):
                    continue
                mm = re.match(r"^([A-Z][A-Za-z0-9_]*)\((.*)\)\s*(?:\((.*)\)|([a-zA-Z][a-zA-Z0-9_]*))$", ml)
                if not mm:
                    print(f"WARN: unparsed interface method: {ml!r}", file=sys.stderr)
                    continue
                params = mm.group(2)
                rets = mm.group(3) if mm.group(3) else (mm.group(4) or "")
                td.iface_methods.append((mm.group(1), params, rets))
            types[m.group(1)] = td
            i += 1
            continue
        m = re.match(r"^func \((?:\w+ )?\*?([A-Z][A-Za-z0-9_]*)\) ([A-Z][A-Za-z0-9_]*)\(", line)
        if m:
            tname, mname = m.group(1), m.group(2)
            if tname not in types:
                print(f"WARN: method on unknown type {tname}", file=sys.stderr)
                i += 1
                while i < n and not lines[i].startswith("}"):
                    i += 1
                i += 1
                continue
            body, start = [], i + 1
            i += 1
            while i < n and not lines[i].startswith("}"):
                body.append(lines[i])
                i += 1
            types[tname].methods[mname] = (body, start)
            i += 1
            continue
        i += 1
    return types


def parse_union(types, td):
    """Extract union dispatch info from the UnmarshalJSON body.

    Returns a dict with:
      disc:     discriminator field name (or None)
      cases:    [(disc_value, variant_struct)] from the switch
      blocks:   ordered dispatch steps:
                  {"kind": "presence", "variant": X, "keys": [m keys]}
                  {"kind": "arr_presence", "variant": X, "keys": [elem keys]}
                  {"kind": "direct", "variant": X}   (fallthrough on failure)
      scalar:   True for scalar unions (RequestId/ErrorCode style)
      variants: [(go_field_name, variant_struct)] in declaration order
    """
    if "UnmarshalJSON" not in td.methods:
        return None
    body, _ = td.methods["UnmarshalJSON"]
    text = "\n".join(body)
    disc = None
    dm = re.search(r'if v, ok := m\["([^"]+)"\]; ok \{\s*\n\s*json\.Unmarshal\(v, &disc\)', text)
    if dm:
        disc = dm.group(1)
    cases = []
    for cm in re.finditer(r'case "([^"]+)":\s*\n\s*var v ([A-Z][A-Za-z0-9_]*)', text):
        cases.append((cm.group(1), cm.group(2)))

    # Walk block starts: a line "{" followed by "var v X".
    blocks = []
    lines = body
    i = 0
    n = len(lines)
    while i < n:
        if lines[i].strip() == "{" and i + 1 < n:
            vm = re.match(r"^\s*var v ([A-Z][A-Za-z0-9_]*)\s*$", lines[i + 1])
            if vm:
                vname = vm.group(1)
                # chunk until the next block start or end of function
                j = i + 2
                chunk = []
                while j < n:
                    if lines[j].strip() == "{" and j + 1 < n and re.match(r"^\s*var v [A-Z]", lines[j + 1]):
                        break
                    if j + 1 < n and re.match(r"^\s*var v [A-Z]", lines[j + 1]) and lines[j].strip() == "{":
                        break
                    chunk.append(lines[j])
                    j += 1
                ctext = "\n".join(chunk)
                if "var match bool = true" in ctext:
                    mkeys = re.findall(r'if _, ok := m\["([^"]+)"\]; !ok', ctext)
                    ekeys = re.findall(r'elem\["([^"]+)"\]', ctext)
                    if ekeys:
                        blocks.append({"kind": "arr_presence", "variant": vname, "keys": ekeys})
                    else:
                        blocks.append({"kind": "presence", "variant": vname, "keys": mkeys})
                elif "if json.Unmarshal(b, &v) == nil" in ctext:
                    blocks.append({"kind": "direct", "variant": vname, "keys": []})
                # else: switch-case variant (already captured in `cases`)
                i = j
                continue
        i += 1

    # Scalar unions (RequestId/ErrorCode style): only unguarded attempts and
    # every variant is a scalar alias (not a struct).
    scalar = False
    if (
        not cases
        and blocks
        and all(b["kind"] == "direct" for b in blocks)
        and all(types.get(b["variant"], TypeDef("x")).kind == "alias" for b in blocks)
    ):
        scalar = True
    if not cases and not blocks:
        attempts = re.findall(r"\{\s*\n\s*var v ([A-Z][A-Za-z0-9_]*)\s*\n\s*if json\.Unmarshal\(b, &v\) == nil", text)
        if attempts:
            scalar = True
            blocks = [{"kind": "direct", "variant": a, "keys": []} for a in attempts]
    variant_fields = [f for f in td.fields if f.tag is None]
    if not variant_fields:
        return None
    return {"disc": disc, "cases": cases, "blocks": blocks, "scalar": scalar,
            "variants": [(f.go_name, f.go_type.lstrip("*")) for f in variant_fields]}


def map_go_type(t: str, types, depth: int = 0):
    """Return (rust_type, wrapper, target_kind).

    wrapper: '' | 'opt' | 'vec' | 'map_any' | 'any_opt'
    target_kind: underlying Go kind for omitempty skip decisions.
    Named aliases keep their Rust name but adopt the wrapper/target of their
    aliased form (e.g. ToolCallStatus behaves like a string).
    """
    if t.startswith("[]"):
        inner, w, tgt = map_go_type(t[2:], types, depth + 1)
        return f"Vec<{inner}>", "vec", tgt
    if t.startswith("*"):
        inner, w, tgt = map_go_type(t[1:], types, depth + 1)
        return f"Option<{inner}>", "opt", tgt
    if t == "map[string]any":
        return "HashMap<String, Value>", "map_any", "map"
    if t == "any":
        return "Value", "any_opt", "any"
    if t in ALIAS_TARGETS:
        return ALIAS_TARGETS[t], "", t
    td = types.get(t)
    if td is not None and td.kind == "alias" and depth < 4:
        _, w, tgt = map_go_type(td.alias_target, types, depth + 1)
        return t, w, tgt
    return t, "", "named"


def unwrap_type(t: str):
    """Strip pointer/slice/map wrappers to get the named type, if any."""
    while t.startswith("*") or t.startswith("[]"):
        t = t[1:] if t.startswith("*") else t[2:]
    return t if t[:1].isupper() else None


def compute_closure(types, seeds):
    """BFS over field types, union variants, and interface method signatures."""
    seen = set()
    queue = list(seeds)
    while queue:
        name = queue.pop()
        if name in seen or name not in types:
            continue
        seen.add(name)
        td = types[name]
        refs = []
        for f in td.fields:
            u = unwrap_type(f.go_type)
            if u:
                refs.append(u)
        if td.kind == "alias":
            u = unwrap_type(td.alias_target)
            if u:
                refs.append(u)
        if td.union:
            for _, v in td.union["variants"]:
                refs.append(v)
        for _, params, rets in td.iface_methods:
            for sig in (params, rets):
                for tok in re.findall(r"[A-Z][A-Za-z0-9_]*", sig):
                    if tok in ("Context", "Error", "RawMessage", "json"):
                        continue
                    refs.append(tok)
        for r in refs:
            if r in types and r not in seen:
                queue.append(r)
    return seen


def emit_skip_helpers(out):
    out.append("// --- serde skip helpers (Go `omitempty` semantics) ---\n")
    out.append("""
pub fn skip_if_false(b: &bool) -> bool {
    !*b
}

/// Skip/empty helper for string-kind fields (String, string aliases,
/// newtypes). The `AsRef<str>` bound keeps type inference unambiguous
/// (plain `s.as_ref()` is ambiguous — String has several AsRef impls).
pub fn go_str_empty<T: AsRef<str>>(s: &T) -> bool {
    s.as_ref().is_empty()
}

pub fn skip_if_i64_zero(i: &i64) -> bool {
    *i == 0
}

pub fn skip_if_f64_zero(f: &f64) -> bool {
    *f == 0.0
}

pub fn skip_if_none_or_empty_map(m: &Option<HashMap<String, Value>>) -> bool {
    match m {
        None => true,
        Some(m) => m.is_empty(),
    }
}
""")


def is_defaultable(types, closure, name, stack=None):
    """True if the type can derive Default (unions have no zero state)."""
    stack = stack or set()
    if name in stack:
        return False
    td = types.get(name)
    if td is None:
        return True  # primitives / String / Value etc.
    if td.kind == "alias":
        return True
    if td.kind == "union":
        if name in stack:
            return False
        u = td.union
        if u["scalar"]:
            return True  # Null / i64 / String defaults are always available
        variants = u.get("variants") or []
        if not variants:
            return False
        _, first_vtype = variants[0]
        u = unwrap_type(first_vtype)
        if u is None:
            return True  # primitive first variant
        stack.add(name)
        ok = is_defaultable(types, closure, u, stack)
        stack.discard(name)
        return ok
    if td.kind == "struct":
        stack.add(name)
        for f in td.fields:
            u = unwrap_type(f.go_type)
            if u and not is_defaultable(types, closure, u, stack):
                return False
        stack.discard(name)
    return True


def emit_struct(out, types, td, closure):
    name = td.name
    derives = ["Debug", "Clone", "PartialEq", "Serialize", "Deserialize"]
    if is_defaultable(types, closure, name):
        derives.append("Default")
    out.append(f"#[derive({', '.join(derives)})]")
    out.append("#[serde(rename_all = \"camelCase\")]")
    doc = f"/// Go `{name}` (acp-go-sdk {SDK_VERSION} types_gen.go)."
    out.append(doc)
    out.append(f"pub struct {name} {{")
    for f in td.fields:
        if f.tag is None:
            continue
        rust_t, wrapper, tgt = map_go_type(f.go_type, types)
        fname = rust_field_name(f.go_name)
        attrs = []
        if f.go_name == "Meta":
            attrs.append('#[serde(rename = "_meta", default, skip_serializing_if = "skip_if_none_or_empty_map")]')
            if not f.go_type.startswith("*"):
                rust_t = f"Option<{rust_t}>"
        elif f.omitempty:
            if wrapper == "opt":
                attrs.append('#[serde(default, skip_serializing_if = "Option::is_none")]')
            elif wrapper == "vec":
                attrs.append('#[serde(default, skip_serializing_if = "Vec::is_empty")]')
            elif wrapper == "map_any":
                attrs.append('#[serde(default, skip_serializing_if = "skip_if_none_or_empty_map")]')
                rust_t = f"Option<{rust_t}>"
            elif wrapper == "any_opt":
                attrs.append('#[serde(default, skip_serializing_if = "Option::is_none")]')
                rust_t = f"Option<{rust_t}>"
            elif tgt == "bool":
                attrs.append('#[serde(default, skip_serializing_if = "skip_if_false")]')
            elif tgt == "string":
                attrs.append('#[serde(default, skip_serializing_if = "go_str_empty")]')
            elif tgt in ("int", "int64"):
                attrs.append('#[serde(default, skip_serializing_if = "skip_if_i64_zero")]')
            elif tgt == "float64":
                attrs.append('#[serde(default, skip_serializing_if = "skip_if_f64_zero")]')
            else:
                # struct-valued field with omitempty: Go never omits structs,
                # but missing input decodes to the zero value.
                attrs.append('#[serde(default)]')
        else:
            if wrapper == "any_opt":
                pass  # required `any` stays Value
        if attrs:
            out.extend("    " + a for a in attrs)
        out.append(f"    pub {fname}: {rust_t},")
    out.append("}")
    out.append("")
    # Validate method
    if "Validate" in td.methods:
        body, start = td.methods["Validate"]
        emit_validate(out, types, td, body, start)


def translate_validate_body(types, td, body):
    """Best-effort Go->Rust translation of a Validate body.

    Returns (rust_lines, ok). ok=False means manual porting is required.
    """
    text = "\n".join(body)
    # Union "exactly one variant set" count check: the Rust enum makes the
    # invariant structural, so there is nothing left to validate.
    if td.kind == "union" and "count++" in text:
        return ([
            "// Go validates that exactly one union variant is set;",
            "// the Rust enum enforces that structurally.",
        ], True)
    rust = []
    ok = True
    lines = [l.strip() for l in body if l.strip() and not l.strip().startswith("//")]
    j = 0
    while j < len(lines):
        l = lines[j]
        m = re.match(
            r'^if ([a-z])\.([A-Z][A-Za-z0-9_]*)\s*(==|!=)\s*(nil|""|0|len\([a-z]\.([A-Z][A-Za-z0-9_]*)\)\s*==\s*0)\s*\{',
            l,
        )
        if m:
            field, op, val = m.group(2), m.group(3), m.group(4)
            rust_field = rust_field_name(field)
            gf = next((f for f in td.fields if f.go_name == field), None)
            wrapper = tgt = None
            if gf is not None:
                _, wrapper, tgt = map_go_type(gf.go_type, types)
            cond = None
            if val == '""':
                # string-kind field: String, string alias, or newtype.
                inner = f"go_str_empty(&self.{rust_field})"
                cond = inner if op == "==" else f"!{inner}"
            elif val == "nil":
                if wrapper in ("opt", "any_opt") or (wrapper == "map_any" and gf is not None and gf.omitempty):
                    cond = f"self.{rust_field}.is_none()" if op == "==" else f"self.{rust_field}.is_some()"
                elif wrapper in ("vec", "map_any"):
                    # Go nil slice/map <-> Rust empty (required fields are Vec)
                    cond = f"self.{rust_field}.is_empty()" if op == "==" else f"!self.{rust_field}.is_empty()"
                else:
                    ok = False
            elif val == "0":
                cond = f"self.{rust_field} == 0" if op == "==" else f"self.{rust_field} != 0"
            else:
                mm = re.match(r"len\([a-z]\.([A-Z][A-Za-z0-9_]*)\)\s*==\s*0", val)
                rf = rust_field_name(mm.group(1))
                cond = f"self.{rf}.is_empty()" if op == "==" else f"!self.{rf}.is_empty()"
            # collect the if-block until closing }
            block = []
            j += 1
            while j < len(lines) and not lines[j].startswith("}"):
                block.append(lines[j])
                j += 1
            j += 1
            if len(block) == 1 and re.match(r'return (fmt\.Errorf|errors\.New)\("([^"]*)"\)$', block[0]):
                em = re.match(r'return (?:fmt\.Errorf|errors\.New)\("([^"]*)"\)$', block[0])
                rust.append(f"if {cond} {{")
                rust.append(f'    return Err("{em.group(1)}".into());')
                rust.append("}")
            else:
                ok = False
            continue
        if l == "return nil":
            j += 1
            continue
        ok = False
        break
    return rust, ok


def emit_validate(out, types, td, body, start_line):
    rust, ok = translate_validate_body(types, td, body)
    out.append("")
    out.append(f"impl {td.name} {{")
    out.append(f"    /// Go `(*{td.name}).Validate` (types_gen.go:{start_line}).")
    out.append("    ///")
    out.append("    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.")
    out.append("    pub fn validate(&self) -> Result<(), String> {")
    if ok:
        out.extend("        " + l for l in rust)
        out.append("        Ok(())")
    else:
        out.append(f'        unimplemented!("port Validate from acp-go-sdk {SDK_VERSION} types_gen.go:{start_line}");')
        out.append("        #[allow(unreachable_code)]")
        out.append("        Ok(())")
    out.append("    }")
    out.append("}")
    out.append("")


def emit_alias(out, td, constants):
    rust_t = alias_rust_target(td.alias_target)
    if constants:
        # newtype with named constructors (Go constants of this alias type)
        derives = ["Debug", "Clone", "PartialEq", "Eq", "Hash", "Default", "Serialize", "Deserialize"]
        out.append(f"/// Go `type {td.name} {td.alias_target}` with named constants.")
        out.append(f"#[derive({', '.join(derives)})]")
        out.append("#[serde(transparent)]")
        out.append(f"pub struct {td.name}(pub String);")
        out.append("")
        out.append(f"impl {td.name} {{")
        for cname in constants:
            suffix = cname
            if suffix.startswith(td.name):
                suffix = suffix[len(td.name):]
            fn = snake_case(suffix) if suffix else snake_case(cname)
            fn = escape_kw(fn)
            val = constants[cname]
            out.append(f"    /// Go `{cname}`.")
            out.append(f'    pub fn {fn}() -> Self {{')
            out.append(f'        Self("{val}".into())')
            out.append("    }")
        out.append("}")
        out.append("")
        out.append(f"impl From<&str> for {td.name} {{")
        out.append(f"    fn from(s: &str) -> Self {{")
        out.append(f"        Self(s.into())")
        out.append("    }")
        out.append("}")
        out.append("")
        out.append(f"impl From<{td.name}> for String {{")
        out.append(f"    fn from(v: {td.name}) -> Self {{")
        out.append("        v.0")
        out.append("    }")
        out.append("}")
        out.append("")
        out.append(f"impl AsRef<str> for {td.name} {{")
        out.append(f"    fn as_ref(&self) -> &str {{")
        out.append("        &self.0")
        out.append("    }")
        out.append("}")
    else:
        out.append(f"/// Go `type {td.name} {td.alias_target}` (acp-go-sdk {SDK_VERSION} types_gen.go).")
        out.append(f"pub type {td.name} = {rust_t};")
    out.append("")


def emit_union(out, types, td, u, closure):
    name = td.name
    variants = u["variants"]
    out.append(f"/// Go `{name}` union (acp-go-sdk {SDK_VERSION} types_gen.go).")
    out.append("///")
    if u["disc"]:
        out.append(f"/// Wire shape: discriminated by `{u['disc']}`; decode tries the")
        out.append("/// discriminator first, then falls back to required-field presence,")
        out.append("/// mirroring the generated Go `UnmarshalJSON`.")
    elif u["scalar"]:
        out.append("/// Scalar union: decode mirrors the generated Go attempt order.")
    else:
        out.append("/// Wire shape: matched by required-field presence, mirroring the")
        out.append("/// generated Go `UnmarshalJSON`.")
    out.append("#[derive(Debug, Clone, PartialEq)]")
    if not u["scalar"]:
        # Go unions store variant POINTERS, so size imbalance between variants
        # is inherent to the wire shape; boxing every variant would fight the
        # hand-written consumer code for no wire-compat gain.
        out.append("#[allow(clippy::large_enum_variant)]")
    out.append(f"pub enum {name} {{")
    if u["scalar"]:
        # Scalar unions carry the underlying scalar directly; the Go wrapper
        # types (RequestIdNull/Number/Str) collapse to unit/i64/String.
        for vname, vtype in variants:
            if vname == "Null":
                out.append(f"    {vname},")
            else:
                out.append(f"    {vname}({scalar_variant_rust(types, td, vname)}),")
    else:
        for vname, vtype in variants:
            out.append(f"    {vname}({vtype}),")
    out.append("}")
    out.append("")
    # Go's zero-value union is "no variant set" (marshals as an error); Rust
    # enums cannot represent that state, so `Default` picks the FIRST variant
    # in Go's declaration order. Reachable only when a peer omits `result`
    # (Go `SendRequest` returns the zero value T there); documented in
    # docs/port/acp.md deviations. Skipped when the first variant type is not
    # itself Default-able (cycle guard mirrors is_defaultable).
    if is_defaultable(types, closure, name):
        first_vname, first_vtype = variants[0]
        out.append(f"impl Default for {name} {{")
        out.append("    /// Go zero value ≈ first declared variant (see deviation note above the enum).")
        out.append("    fn default() -> Self {")
        if u["scalar"]:
            if first_vname == "Null":
                out.append("        Self::Null")
            else:
                scalar_t = scalar_variant_rust(types, td, first_vname)
                out.append(f"        Self::{first_vname}({scalar_t}::default())")
        else:
            out.append(f"        Self::{first_vname}(Default::default())")
        out.append("    }")
        out.append("}")
        out.append("")
    # Validate method: Go union bodies either count variants ("exactly one
    # variant set" — structural in the Rust enum) or `return nil`; both
    # translate cleanly, and the dispatch (agent_gen.go/client_gen.go) calls
    # `p.Validate()` on every params type, unions included.
    if "Validate" in td.methods:
        body, start = td.methods["Validate"]
        emit_validate(out, types, td, body, start)
    # Serialize
    out.append(f"impl serde::Serialize for {name} {{")
    out.append(f"    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {{")
    out.append("        match self {")
    for vname, _ in variants:
        if u["scalar"]:
            if vname == "Null":
                out.append(f"            Self::{vname} => Value::Null.serialize(s),")
            else:
                out.append(f"            Self::{vname}(v) => v.serialize(s),")
        elif u["disc"]:
            disc_val = case_value_for(types, td, u, vname)
            if disc_val is None:
                # No switch case for this variant (e.g. Stdio in
                # UnstableMcpServer): Go re-marshals the variant object
                # unchanged, without injecting a discriminator.
                out.append(f"            Self::{vname}(v) => v.serialize(s),")
            else:
                out.append(f"            Self::{vname}(v) => {{")
                out.append("                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;")
                out.append("                if let Some(obj) = val.as_object_mut() {")
                out.append(f'                    obj.insert("{u["disc"]}".into(), Value::String("{disc_val}".into()));')
                out.append("                }")
                out.append("                val.serialize(s)")
                out.append("            }")
        else:
            out.append(f"            Self::{vname}(v) => v.serialize(s),")
    out.append("        }")
    out.append("    }")
    out.append("}")
    out.append("")
    # Deserialize
    out.append(f"impl<'de> serde::Deserialize<'de> for {name} {{")
    out.append(f"    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {{")
    out.append("        let v = Value::deserialize(d)?;")
    out.append(f"        Self::from_value(v).map_err(serde::de::Error::custom)")
    out.append("    }")
    out.append("}")
    out.append("")
    out.append(f"impl {name} {{")
    out.append("    /// Mirror of the generated Go `UnmarshalJSON` dispatch.")
    out.append("    pub fn from_value(v: Value) -> Result<Self, String> {")
    if u["scalar"]:
        # Go tries each variant in declaration order; `null` is a no-op for
        # every variant type, so the FIRST variant in order always wins for
        # null (RequestId->Null; ErrorCode->ParseError(0), a faithful quirk).
        order = [vname for vname, _ in variants]
        first = order[0]
        first_int = next((vn for vn in order if scalar_variant_rust(types, td, vn) == "i64"), None)
        first_str = next((vn for vn in order if scalar_variant_rust(types, td, vn) == "String"), None)
        out.append("        match v {")
        if first == "Null":
            out.append("            Value::Null => Ok(Self::Null),")
        elif first_int == first:
            out.append(f"            Value::Null => Ok(Self::{first}(0)),")
        elif first_str == first:
            out.append(f'            Value::Null => Ok(Self::{first}(String::new())),')
        if first_int:
            out.append("            Value::Number(n) => match n.as_i64() {")
            out.append(f"                Some(i) => Ok(Self::{first_int}(i)),")
            out.append('                None => Err("no matching variant for union".into()),')
            out.append("            },")
        if first_str:
            out.append(f"            Value::String(s) => Ok(Self::{first_str}(s)),")
        out.append('            _ => Err("no matching variant for union".into()),')
        out.append("        }")
    else:
        needs_m = bool(u["disc"]) or any(b["kind"] == "presence" for b in u["blocks"])
        if needs_m:
            # Go parses the input as an object first; non-objects (and arrays)
            # fall through every m-based check to "no matching variant".
            out.append("        let m = match &v {")
            out.append("            Value::Object(m) => m,")
            out.append('            _ => return Err("no matching variant for union".into()),')
            out.append("        };")
        if u["disc"]:
            out.append(f'        if let Some(dv) = m.get("{u["disc"]}") {{')
            out.append("            if let Some(disc) = dv.as_str() {")
            # If-chain (not a `match`): Go's switch falls through to the
            # presence checks when no case matches, and a match with one case
            # + wildcard trips clippy's single_match/collapsible_match lints.
            for cv, vt in u["cases"]:
                vfield = go_field_for_variant(types, td, vt)
                out.append(f'                if disc == "{cv}" {{')
                out.append(f"                    let parsed: {vt} = serde_json::from_value(v.clone())")
                out.append(f'.map_err(|_| "invalid variant payload".to_string())?;')
                out.append(f"                    return Ok(Self::{vfield}(parsed));")
                out.append("                }")
            out.append("            }")
            out.append("        }")
        for b in u["blocks"]:
            vt = b["variant"]
            vfield = go_field_for_variant(types, td, vt)
            if b["kind"] == "presence":
                # Go lists the exact keys each variant must have (discriminator +
                # required fields); keep them verbatim.
                keys = b["keys"]
                checks = " && ".join(f'm.contains_key("{k}")' for k in keys) if keys else "true"
                out.append(f"        if {checks} {{")
                out.append(f"            let parsed: {vt} = serde_json::from_value(v.clone())")
                out.append(f'.map_err(|_| "invalid variant payload".to_string())?;')
                out.append(f"            return Ok(Self::{vfield}(parsed));")
                out.append("        }")
            elif b["kind"] == "arr_presence":
                # Go checks element keys inside the `arr` parse guard.
                keys = b["keys"]
                checks = " && ".join(f'e.get("{k}").is_some()' for k in keys)
                out.append("        if let Value::Array(arr) = &v {")
                out.append(f"            if arr.iter().all(|e| {checks}) {{")
                out.append(f"                let parsed: {vt} = serde_json::from_value(v.clone())")
                out.append(f'.map_err(|_| "invalid variant payload".to_string())?;')
                out.append(f"                return Ok(Self::{vfield}(parsed));")
                out.append("            }")
                out.append("        }")
            elif b["kind"] == "direct":
                # Unguarded attempt: failure falls through to the next step.
                out.append(f"        if let Ok(parsed) = serde_json::from_value::<{vt}>(v.clone()) {{")
                out.append(f"            return Ok(Self::{vfield}(parsed));")
                out.append("        }")
        out.append('        Err("no matching variant for union".into())')
    out.append("    }")
    out.append("}")
    out.append("")


def variant_struct_name(types, td, go_field):
    for f in td.fields:
        if f.go_name == go_field:
            return f.go_type.lstrip("*")
    return go_field


def go_field_for_variant(types, td, variant_struct):
    for f in td.fields:
        if f.go_type.lstrip("*") == variant_struct:
            return f.go_name
    return variant_struct


def vname_for(types, td, go_field):
    return variant_struct_name(types, td, go_field)


def case_value_for(types, td, u, go_field):
    vt = variant_struct_name(types, td, go_field)
    for cv, v in u["cases"]:
        if v == vt:
            return cv
    return None


def scalar_variant_rust(types, td, go_field):
    vt = variant_struct_name(types, td, go_field)
    target = types.get(vt)
    if target and target.kind == "alias":
        return ALIAS_TARGETS[target.alias_target]
    return "i64"


def parse_constants(src):
    """Return (untyped/typed consts by name, const blocks)."""
    consts = {}
    lines = src.split("\n")
    i = 0
    n = len(lines)
    while i < n:
        line = lines[i]
        m = re.match(r"^const \($", line)
        if m:
            i += 1
            while i < n and not lines[i].startswith(")"):
                cm = re.match(r"^\t([A-Z][A-Za-z0-9_]*)\s+([A-Z][A-Za-z0-9_]*)?\s*=\s*(.+)$", lines[i])
                if cm:
                    name, ctype, val = cm.group(1), cm.group(2), cm.group(3).strip()
                    consts[name] = (ctype, val)
                i += 1
            i += 1
            continue
        m = re.match(r"^const ([A-Z][A-Za-z0-9_]*)\s*(?:([A-Z][A-Za-z0-9_]*)\s*)?=\s*(.+)$", line)
        if m:
            consts[m.group(1)] = (m.group(2), m.group(3).strip())
        i += 1
    return consts


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("sdk_dir")
    ap.add_argument("--seeds")
    ap.add_argument("--out", default="crates/acp/src/sdk/types_gen.rs")
    args = ap.parse_args()

    import os

    types_src = open(os.path.join(args.sdk_dir, "types_gen.go")).read()
    constants_src = ""
    p = os.path.join(args.sdk_dir, "constants_gen.go")
    if os.path.exists(p):
        constants_src = open(p).read()

    types = parse_go(types_src)
    for td in types.values():
        if td.kind == "struct" and any(f.tag is None for f in td.fields):
            u = parse_union(types, td)
            if u:
                td.kind = "union"
                td.union = u

    seeds = set()
    # Always seed the SDK interfaces (hand-written traits reference these).
    for iname in ("Agent", "Client", "AgentLoader", "AgentExperimental", "ExtensionMethodHandler"):
        if iname in types:
            seeds.add(iname)
    if args.seeds:
        for line in open(args.seeds):
            line = line.strip()
            if line and not line.startswith("#"):
                seeds.add(line)

    closure = compute_closure(types, seeds)

    # Typed enum constants (PlanEntryPriorityHigh, ToolKindRead, ...) live in
    # types_gen.go const blocks; method constants live in constants_gen.go.
    consts = parse_constants(types_src)
    consts.update(parse_constants(constants_src))
    # Group typed constants by type for newtype emission.
    consts_by_type = {}
    for cname, (ctype, val) in consts.items():
        if ctype:
            consts_by_type.setdefault(ctype, OrderedDict())[cname] = val.strip('"')

    out = []
    out.append("// @generated — mechanical port of acp-go-sdk " + SDK_VERSION + " types_gen.go")
    out.append("// by crates/acp/scripts/gen_types.py. DO NOT EDIT BY HAND.")
    out.append("//")
    out.append("// Regenerate with:")
    out.append(f"//   python3 crates/acp/scripts/gen_types.py <acp-go-sdk@{SDK_VERSION} path> \\")
    out.append("//     --seeds crates/acp/scripts/acp_seeds.txt \\")
    out.append("//     --out crates/acp/src/sdk/types_gen.rs")
    out.append("//")
    out.append("// Wire semantics mirror the generated Go: struct tags/omitempty map to")
    out.append("// serde attributes; unions decode discriminator-first then by required-field")
    out.append("// presence; required fields error when missing (Go defers to Validate,")
    out.append("// dispatch maps both to invalid_params).")
    out.append("")
    out.append("use std::collections::HashMap;")
    out.append("")
    out.append("use serde::{Deserialize, Serialize};")
    out.append("use serde_json::Value;")
    out.append("")
    emit_skip_helpers(out)

    # constants_gen.go constants
    out.append("// --- constants (acp-go-sdk constants_gen.go) ---")
    out.append("")
    pv = consts.get("ProtocolVersionNumber")
    if pv:
        out.append(f"/// Go `ProtocolVersionNumber`.")
        out.append(f"pub const PROTOCOL_VERSION_NUMBER: i64 = {pv[1]};")
        out.append("")
    for group, prefix in (("AgentMethod", "AGENT_METHOD"), ("ClientMethod", "CLIENT_METHOD")):
        for cname, (ctype, val) in consts.items():
            if cname.startswith(group) and ctype is None:
                rust_name = snake_case(cname).upper()
                out.append(f"/// Go `{cname}`.")
                out.append(f'pub const {rust_name}: &str = {val};')
        out.append("")

    # Aliases
    emitted = set()
    for name in sorted(closure):
        td = types[name]
        if td.kind == "alias" and name not in emitted:
            emitted.add(name)
            emit_alias(out, td, consts_by_type.get(name, {}))
    # Aliases referenced only as union scalars (e.g. RequestIdNumber)
    for td in types.values():
        if td.kind == "union":
            for _, vt in td.union["variants"]:
                vtd = types.get(vt)
                if vtd and vtd.kind == "alias" and vt not in emitted:
                    emitted.add(vt)
                    emit_alias(out, vtd, consts_by_type.get(vt, {}))

    # Structs
    for name in sorted(closure):
        td = types[name]
        if td.kind == "struct" and not td.union and name in closure:
            emit_struct(out, types, td, closure)

    # Unions
    for name in sorted(closure):
        td = types[name]
        if td.kind == "union":
            emit_union(out, types, td, td.union, closure)

    # Interfaces: not emitted (hand-written traits in agent.rs/client.rs), but
    # report which seeds were interfaces for the build log.
    ifaces = [n for n in closure if types[n].kind == "interface"]
    if ifaces:
        print("interfaces (hand-ported):", ", ".join(sorted(ifaces)), file=sys.stderr)

    unimpl = []
    for name in sorted(closure):
        td = types[name]
        if "Validate" in td.methods:
            _, ok = translate_validate_body(types, td, td.methods["Validate"][0])
            if not ok:
                unimpl.append(name)
    if unimpl:
        print("Validate needs manual port:", ", ".join(unimpl), file=sys.stderr)

    text = "\n".join(out)
    with open(args.out, "w") as f:
        f.write(text)
    # Keep the generated file rustfmt-clean (matches `cargo fmt` gating).
    subprocess.run(["rustfmt", "--edition", "2021", args.out], check=False)
    print(f"wrote {args.out}: {len(closure)} types in closure", file=sys.stderr)


if __name__ == "__main__":
    main()
