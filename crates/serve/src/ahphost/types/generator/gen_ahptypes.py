#!/usr/bin/env python3
"""Generate Rust serde types from the ahptypes Go package (agent-host-protocol go client v1.1.0).

Parses *.generated.go, computes the transitive closure of symbols used by
pkg/ahphost, and emits Rust modules under crates/serve/src/ahphost/types/.

Union styles handled:
  - marker-interface unions (`Value isX`) with lenient default -> Unknown(Value)
  - marker-interface unions that are strict (missing/unknown disc -> error)
  - probe unions (all `json:"-"` fields, required-member probes; SnapshotState)
  - variants lacking the discriminator field get it injected on marshal (ReconnectResult)

Bitset uint32 types -> newtypes with has()/or(); string kinds -> renamed enums;
`Extra map[string]json.RawMessage` fields -> #[serde(flatten)] capture maps.
StringOrMarkdown/URI/JSONObject/AnyValue/RootResourceURI stay hand-written in
common.rs (never generated, never reported missing).
"""

import os
import re
import sys
from collections import OrderedDict
from pathlib import Path

# Go module cache (read-only source of truth); override with $AHPTYPES_DIR.
AHPTYPES = Path(
    os.environ.get(
        "AHPTYPES_DIR",
        str(Path.home() / "go/pkg/mod/github.com/microsoft/agent-host-protocol/clients/go@v1.1.0/ahptypes"),
    )
)
# Output module dir = the `types/` folder holding this `generator/` dir.
OUT = Path(__file__).resolve().parent.parent
USED = Path(__file__).resolve().parent / "used_symbols.txt"

GEN_FILES = [
    "state.generated.go",
    "actions.generated.go",
    "commands.generated.go",
    "messages.generated.go",
    "notifications.generated.go",
    "errors.generated.go",
    "version.generated.go",
    "common.go",
]

# Symbols hand-written in common.rs (or ported as functions elsewhere); the
# closure never reports them missing and the generator never emits them.
HANDWRITTEN = {
    "URI", "JSONObject", "AnyValue", "RootResourceURI", "StringOrMarkdown",
    "NewStringOrMarkdownPlain", "NewStringOrMarkdownMarkdown",
    "NegotiateProtocolVersion", "SupportedProtocolVersions", "CountsAgainstWindow",
    "ProtocolVersion", "JsonRpcMessage",
    # Custom string-or-ContentRef Marshal/UnmarshalJSON the generator can't
    # express (reduce slice, see docs/port/serve-ahphost.md T-1).
    "ToolInput",
}

# Wire types the ahptypes dependency's own test suite exercises but
# `pkg/ahphost` does not reference directly (ported 1:1 into
# crates/serve/src/ahphost/types/tests.rs, incl. the 149-fixture
# round-trip corpus switch).
FORCE_INCLUDE = {
    "ActionEnvelope", "StateAction", "Customization", "SessionStatus",
    "ChangesetOperationTarget", "ChatInputQuestion", "SessionSummary",
    "SessionAddedParams", "PartialSessionSummary", "Implementation",
    "InitializeResult", "CreateChatParams", "ChatSource", "Snapshot",
    "SubscribeParams", "SubscribeResult", "ReconnectResult",
    "ChannelFrameParams", "ChannelCreditParams", "ReconnectParams",
    "TcpDataParams", "TcpEofParams", "TcpResetParams",
    "CreateTcpConnectionParams", "ResourceReadParams", "ResourceReadResult",
    "AuthenticateParams",
    "JsonRpcRequest", "JsonRpcSuccessResponse", "JsonRpcErrorResponse",
    "JsonRpcNotification", "JsonRpcError", "JsonRpcVersion", "JsonRpcV2",
}

# Variant structs whose Go MarshalJSON forces the canonical discriminator
# on encode even when the field holds a conflicting value
# (commands.generated.go: `raw.Kind = ChatSourceKindFork` etc.).
FORCE_DISC = {
    "ForkChatSource": ("kind", "fork"),
    "SideChatSource": ("kind", "sideChat"),
    "ChatMoveToSessionDestination": ("kind", "session"),
    "ChatMoveToNewSessionDestination": ("kind", "newSession"),
}

RUST_KEYWORDS = {
    "as", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
    "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await",
    # permanently reserved (never usable as identifiers, any edition)
    "abstract", "become", "box", "final", "macro", "override", "priv", "typeof",
    "unsized", "virtual", "yield", "try",
}

# ---------------------------------------------------------------- parsing ---

STRUCT_RE = re.compile(r"^type (\w+) struct \{\n(.*?)^\}", re.M | re.S)
FIELD_RE = re.compile(r"^\t(\w+)\s+([^`\s]+(?:\s+[^\s`]+)*?)\s+`json:\"([^\"]*)\"`", re.M)
TAGLESS_FIELD_RE = re.compile(r"^\t(\w+)\s+(\S+)$", re.M)
STRING_TYPE_RE = re.compile(r"^type (\w+) string$", re.M)
UINT32_TYPE_RE = re.compile(r"^type (\w+) uint32$", re.M)
ALIAS_RE = re.compile(r"^type (\w+) = (\S+)$", re.M)
MARKER_IMPL_RE = re.compile(r"^func \(\*(\w+)\) (is\w+)\(\) \{\}", re.M)
CONST_BLOCK_RE = re.compile(r"^const \(\n(.*?)^\)", re.M | re.S)
CONST_LINE_RE = re.compile(r"^\t(\w+)\s+(\S+)\s*=\s*(.+?)\s*(?: //.*)?$", re.M)
SINGLE_CONST_RE = re.compile(r"^const (\w+)(?:\s+(\S+))?\s*=\s*(.+?)\s*(?: //.*)?$", re.M)
UNMARSHAL_RE = re.compile(
    r"^func \(\w+ \*?(\w+)\) UnmarshalJSON\(data \[\]byte\) error \{\n(.*?)^\}", re.M | re.S
)
DISC_RE = re.compile(r'readDiscriminator\(data, "(\w+)"\)')
CASE_RE = re.compile(r'case "([^"]+)":\n\s*var (?:value|v) (\w+)')
PROBE_EMPTY_RE = re.compile(r"case len\(probe\) == 0:\n\s*(\w+)\.(\w+) = &(\w+)\{\}")
PROBE_CASE_RE = re.compile(r'case containsAll\(probe, ([^)]+)\):\n\s*var (?:value|v) (\w+)')


class Symbol:
    def __init__(self, name, kind, file):
        self.name = name
        self.kind = kind  # struct | union | probe_union | string | uint32 | alias | const
        self.file = file
        self.fields = []  # (go_field_name, go_type, wire_name, omitempty, is_extra)
        self.variants = []  # union: (disc, variant_struct_name)
        self.probes = []  # probe union: ordered (keys-or-None, variant_name)
        self.disc_field = None
        self.strict = False  # union: unknown/missing disc is an error, not Unknown
        self.inject_disc = False  # union: variants lack the disc field; inject on marshal
        self.const_type = None
        self.const_value = None
        self.alias_target = None
        self.markers = []


def parse_package():
    symbols = OrderedDict()
    texts = {f: (AHPTYPES / f).read_text() for f in GEN_FILES}

    def put(sym):
        if sym.name in symbols and symbols[sym.name].kind != sym.kind:
            print(f"WARN duplicate {sym.name}: {symbols[sym.name].kind} vs {sym.kind}", file=sys.stderr)
        symbols[sym.name] = sym

    for fname, text in texts.items():
        for m in STRUCT_RE.finditer(text):
            name, body = m.group(1), m.group(2)
            s = Symbol(name, "struct", fname)
            for fm in FIELD_RE.finditer(body):
                rust_name, go_type, tag = fm.group(1), fm.group(2).strip(), fm.group(3)
                if tag == "-":
                    s.fields.append((rust_name, go_type, "", False, True))
                    continue
                omitempty = tag.endswith(",omitempty")
                wire = tag.split(",")[0]
                s.fields.append((rust_name, go_type, wire, omitempty, False))
            for tm in TAGLESS_FIELD_RE.finditer(body):
                # fields without a json tag (e.g. XUnknown.Raw)
                if tm.group(1) not in {f[0] for f in s.fields}:
                    s.fields.append((tm.group(1), tm.group(2), "", False, False))
            put(s)

    for fname, text in texts.items():
        for m in STRING_TYPE_RE.finditer(text):
            put(Symbol(m.group(1), "string", fname))
        for m in UINT32_TYPE_RE.finditer(text):
            put(Symbol(m.group(1), "uint32", fname))
        for m in ALIAS_RE.finditer(text):
            s = Symbol(m.group(1), "alias", fname)
            s.alias_target = m.group(2)
            put(s)

    for fname, text in texts.items():
        for m in MARKER_IMPL_RE.finditer(text):
            variant, marker = m.group(1), m.group(2)
            if variant in symbols:
                symbols[variant].markers.append(marker)

    # marker-interface unions: struct with a single `Value isX` field
    for name, s in list(symbols.items()):
        if s.kind == "struct" and len(s.fields) == 1:
            fname, go_type, _, _, is_extra = s.fields[0]
            if fname == "Value" and go_type.startswith("is") and not is_extra:
                s.kind = "union"
                s.markers = [go_type]

    # probe unions: every field is `json:"-"` and the struct has ≥2 fields
    for name, s in list(symbols.items()):
        if s.kind == "struct" and len(s.fields) >= 2 and all(f[4] for f in s.fields):
            body = None
            for um in UNMARSHAL_RE.finditer(texts[s.file]):
                if um.group(1) == name:
                    body = um.group(2)
                    break
            if body and "containsAll(probe" in body:
                s.kind = "probe_union"

    # union discriminators, variants, strictness, probe order
    for fname, text in texts.items():
        for m in UNMARSHAL_RE.finditer(text):
            name, body = m.group(1), m.group(2)
            if name not in symbols:
                continue
            s = symbols[name]
            if s.kind not in ("union", "probe_union"):
                continue
            dm = DISC_RE.search(body)
            if dm:
                s.disc_field = dm.group(1)
            if "missingDiscriminatorError" in body or "unknownDiscriminatorError" in body or "UnmarshalTypeError" in body:
                s.strict = True
            for cm in CASE_RE.finditer(body):
                if s.kind == "union":
                    s.variants.append((cm.group(1), cm.group(2)))
            if s.kind == "probe_union":
                # ordered probe list
                events = []
                for em in PROBE_EMPTY_RE.finditer(body):
                    events.append((em.start(), ([], em.group(3))))
                for cm in PROBE_CASE_RE.finditer(body):
                    keys = re.findall(r'"([^"]+)"', cm.group(1))
                    events.append((cm.start(), (keys, cm.group(2))))
                events.sort()
                s.probes = [(keys if keys else None, variant) for _, (keys, variant) in events]

    for fname, text in texts.items():
        for block in CONST_BLOCK_RE.finditer(text):
            for line in CONST_LINE_RE.finditer(block.group(1)):
                s = Symbol(line.group(1), "const", fname)
                s.const_type, s.const_value = line.group(2), line.group(3)
                put(s)
        for m in SINGLE_CONST_RE.finditer(text):
            s = Symbol(m.group(1), "const", fname)
            s.const_type = m.group(2) or "string"
            s.const_value = m.group(3)
            put(s)

    return symbols


# ------------------------------------------------------------- mapping ------

PRIMITIVE_MAP = {
    "string": "String",
    "bool": "bool",
    "int": "i64",
    "int32": "i32",
    "int64": "i64",
    "uint32": "u32",
    "uint64": "u64",
    "float64": "f64",
    "json.RawMessage": "serde_json::Value",
}

symbols = None  # set in main


def map_type(go_type, owner=None, under_ptr=False):
    t = go_type.strip()
    if t.startswith("*"):
        return f"Option<{map_type(t[1:], owner, True)}>"
    if t.startswith("[]"):
        return f"Vec<{map_type(t[2:], owner)}>"
    mm = re.fullmatch(r"map\[string\](\S+)", t)
    if mm:
        return f"BTreeMap<String, {map_type(mm.group(1), owner)}>"
    if t in PRIMITIVE_MAP:
        return PRIMITIVE_MAP[t]
    if owner and t == owner:
        # direct self-reference: a pointer needs Box to break the size cycle
        # (Vec/BTreeMap items are heap-allocated by their containers)
        return f"Box<{t}>" if under_ptr else t
    if t in symbols:
        return t
    print(f"ERROR unmapped type {t}", file=sys.stderr)
    sys.exit(1)


def resolve_named(go_type):
    t = go_type.strip()
    changed = True
    while changed:
        changed = False
        if t.startswith("*") or t.startswith("[]"):
            t = t[1:] if t.startswith("*") else t[2:]
            changed = True
        mm = re.fullmatch(r"map\[string\](\S+)", t)
        if mm:
            t = mm.group(1)
            changed = True
    return None if t in PRIMITIVE_MAP else t


# ------------------------------------------------------------- closure ------

def compute_closure(seeds):
    seen = set()
    work = list(seeds)
    while work:
        name = work.pop()
        if name in seen or name in HANDWRITTEN:
            continue
        seen.add(name)
        if name not in symbols:
            print(f"ERROR missing symbol {name}", file=sys.stderr)
            sys.exit(1)
        s = symbols[name]
        if s.kind == "const":
            ct = resolve_named(s.const_type)
            if ct and ct in symbols:
                work.append(ct)
            for other in symbols.values():
                if other.kind == "const" and other.const_type == s.const_type:
                    work.append(other.name)
        elif s.kind == "alias":
            tgt = resolve_named(s.alias_target)
            if tgt:
                work.append(tgt)
        elif s.kind in ("struct", "union", "probe_union"):
            if s.kind in ("union", "probe_union"):
                # the single `Value isX` field is the marker, not a reference
                for _, variant in s.variants:
                    work.append(variant)
                for _, variant in s.probes:
                    work.append(variant)
                continue
            for _, go_type, _, _, is_extra in s.fields:
                if is_extra:
                    continue
                ref = resolve_named(go_type)
                if ref:
                    work.append(ref)
        elif s.kind in ("string", "uint32"):
            # every const of this type comes along (tests and reducers use them)
            for other in symbols.values():
                if other.kind == "const" and other.const_type == name:
                    work.append(other.name)
    return seen


# ------------------------------------------------------------- naming -------

def pascal_to_snake(name):
    out = []
    for i, ch in enumerate(name):
        if ch.isupper() and i > 0:
            prev = name[i - 1]
            nxt = name[i + 1] if i + 1 < len(name) else ""
            if prev.islower() or prev.isdigit() or (prev.isupper() and nxt.islower()):
                out.append("_")
        out.append(ch.lower())
    return "".join(out)


def field_rust_name(go_name):
    snake = pascal_to_snake(go_name)
    if snake in RUST_KEYWORDS:
        return f"r#{snake}"
    return snake


def screaming(name):
    return pascal_to_snake(name).upper()


def const_suffix(const_name, type_name):
    return const_name[len(type_name):] if const_name.startswith(type_name) else const_name


# ------------------------------------------------------------- emit ----------

def serde_attrs(rust_type, wire, fname, omitempty):
    # Go decoding is lenient: a missing field decodes to its zero value
    # without error (unknown_members.go `unmarshalWithExtra`), so every
    # field gets `default` to mirror that tolerance.
    attrs = ["default"]
    bare = fname[2:] if fname.startswith("r#") else fname
    if wire and wire != bare:
        attrs.append(f'rename = "{wire}"')
    if omitempty:
        if rust_type.startswith("Option<"):
            attrs.append('skip_serializing_if = "Option::is_none"')
        elif rust_type.startswith("Vec<"):
            attrs.append('skip_serializing_if = "Vec::is_empty"')
        elif rust_type.startswith("BTreeMap<"):
            attrs.append('skip_serializing_if = "BTreeMap::is_empty"')
        elif rust_type == "String":
            attrs.append('skip_serializing_if = "String::is_empty"')
        elif rust_type == "bool":
            attrs.append('skip_serializing_if = "std::ops::Not::not"')
    return attrs


def struct_field_lines(s):
    lines = []
    for go_name, go_type, wire, omitempty, is_extra in s.fields:
        if is_extra:
            if go_type == "json.RawMessage" and go_name == "Raw":
                continue  # XUnknown raw carrier; unions use Unknown(Value)
            lines.append("    /// Unrecognized wire members, kept for full round-trips")
            lines.append("    /// (Go `Extra map[string]json.RawMessage`).")
            lines.append("    #[serde(flatten)]")
            lines.append("    pub extra: BTreeMap<String, serde_json::Value>,")
            continue
        if go_type == "json.RawMessage" and omitempty:
            # Go `json.RawMessage` + omitempty: absent stays absent, present
            # (even `null`) round-trips.
            rt = "Option<serde_json::Value>"
        else:
            rt = map_type(go_type, owner=s.name)
        fname = field_rust_name(go_name)
        attrs = serde_attrs(rt, wire, fname, omitempty)
        if attrs:
            lines.append(f"    #[serde({', '.join(attrs)})]")
        lines.append(f"    pub {fname}: {rt},")
    return lines


def emit_struct(s, out):
    forced = FORCE_DISC.get(s.name)
    derives = ("#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]" if not forced
               else "#[derive(Debug, Clone, PartialEq, Default, Deserialize)]")
    lines = [f"/// Port of `ahptypes.{s.name}` (`{s.file}`).",
             derives,
             f"pub struct {s.name} {{"]
    lines += struct_field_lines(s)
    lines.append("}")
    lines.append("")
    if forced:
        disc, value = forced
        # Go `X.MarshalJSON` (commands.generated.go) uses `type wire X` and
        # overwrites the discriminator with the canonical constant, so the
        # wire form is exact even for a conflicting field value.
        clones = []
        for go_name, _, _, _, is_extra in s.fields:
            if is_extra:
                if go_name == "Raw":
                    continue
                clones.append("extra: self.extra.clone()")
                continue
            fname = field_rust_name(go_name)
            clones.append(f"{fname}: self.{fname}.clone()")
        lines += [f"/// Internal mirror for the forcing marshal (Go `type wire {s.name}`).",
                  "#[derive(Serialize)]",
                  f"struct {s.name}Wire {{"]
        lines += struct_field_lines(s)
        lines += ["}", "",
                  f"impl Serialize for {s.name} {{",
                  "    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {",
                  f"        let mut obj = serde_json::to_value({s.name}Wire {{ {', '.join(clones)} }})",
                  "            .map_err(serde::ser::Error::custom)?;",
                  f'        obj["{disc}"] = serde_json::Value::String("{value}".to_string());',
                  "        obj.serialize(serializer)",
                  "    }",
                  "}", ""]
    out.append("\n".join(lines))


def pascal_disc(disc):
    """PascalCase of a discriminator string: `chat/turnStarted` → `ChatTurnStarted`."""
    parts = re.split(r"[/\-\s]+", disc)
    name = "".join(p[:1].upper() + p[1:] for p in parts if p)
    return name or "Variant"


def union_variant_names(s):
    """(disc, variant_struct, enum_variant_name) with unique enum names."""
    out = []
    used = {"Unknown"}
    for disc, variant in s.variants:
        name = pascal_disc(disc)
        base = name
        i = 2
        while name in used:
            name = f"{base}{i}"
            i += 1
        used.add(name)
        out.append((disc, variant, name))
    return out


def emit_union(s, out):
    arms = union_variant_names(s)
    lines = [f"/// Port of `ahptypes.{s.name}` (`{s.file}`): discriminated union on the",
             f'/// `"{s.disc_field}"` member' + ("; unknown discriminators are errors" if s.strict
             else "; unknown discriminators are kept as raw JSON (Go `XUnknown`)"),
             "//",
             "// Wire unions mirror the Go interface variants, whose sizes vary widely by",
             "// protocol message; boxing payloads is deferred to a perf pass. Allowed here",
             "// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).",
             "#[allow(clippy::large_enum_variant)]",
             "#[derive(Debug, Clone, PartialEq)]",
             f"pub enum {s.name} {{"]
    for disc, variant, vname in arms:
        lines.append(f"    {vname}({variant}),")
    if not s.strict:
        lines.append(f"    /// A variant this build does not know (Go `{s.name}Unknown`): raw JSON.")
        lines.append("    Unknown(serde_json::Value),")
    else:
        lines.append("    /// Go's nil interface state: the zero value marshals as `null`.")
        lines.append("    /// Not constructible from any wire input — decoding `null` errors,")
        lines.append("    /// matching Go's `missingDiscriminatorError`.")
        lines.append("    Null,")
    lines.append("}")
    lines.append("")

    # variant lacks the disc field -> inject on marshal
    needs_inject = set()
    for disc, variant, vname in arms:
        if variant in symbols:
            has_field = any(wire == s.disc_field for _, _, wire, _, extra in symbols[variant].fields if not extra)
            if not has_field:
                needs_inject.add(variant)

    lines.append(f"impl {s.name} {{")
    lines.append(f"    /// Go `{s.name}.UnmarshalJSON`: dispatch on `{s.disc_field}`.")
    if s.strict:
        lines.append("    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {")
    else:
        lines.append("    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {")
    lines.append(f'        let disc = value.get("{s.disc_field}").and_then(serde_json::Value::as_str).unwrap_or("").to_string();')
    lines.append("        match disc.as_str() {")
    for disc, variant, vname in arms:
        lines.append(f'            "{disc}" => Ok(Self::{vname}(serde_json::from_value(value).map_err(|e| e.to_string())?)),' if s.strict
                     else f'            "{disc}" => Ok(Self::{vname}(serde_json::from_value(value)?)),')
    if s.strict:
        lines.append(f'            "" => Err("{s.name}: missing \\"{s.disc_field}\\" discriminator".into()),')
        lines.append(f'            other => Err(format!("{s.name}: unknown {s.disc_field} {{other:?}}")),'  )
    else:
        lines.append("            _ => Ok(Self::Unknown(value)),")
    lines.append("        }")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl Serialize for {s.name} {{")
    lines.append("    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {")
    lines.append("        match self {")
    for disc, variant, vname in arms:
        if variant in needs_inject:
            lines.append(f"            Self::{vname}(v) => {{")
            lines.append(f'                let mut obj = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;')
            lines.append(f'                obj["{s.disc_field}"] = serde_json::Value::String("{disc}".to_string());')
            lines.append("                obj.serialize(serializer)")
            lines.append("            }")
        else:
            lines.append(f"            Self::{vname}(v) => v.serialize(serializer),")
    if not s.strict:
        lines.append("            Self::Unknown(v) => v.serialize(serializer),")
    else:
        lines.append("            Self::Null => serializer.serialize_unit(),")
    lines.append("        }")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl<'de> Deserialize<'de> for {s.name} {{")
    lines.append("    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {")
    lines.append("        let value = serde_json::Value::deserialize(deserializer)?;")
    if s.strict:
        lines.append(f"        Self::from_value(value).map_err(de::Error::custom)")
    else:
        lines.append(f"        Self::from_value(value).map_err(de::Error::custom)")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    if s.strict:
        lines.append(f"impl Default for {s.name} {{")
        lines.append("    /// Go zero value: the nil interface, which marshals as `null`.")
        lines.append("    fn default() -> Self {")
        lines.append("        Self::Null")
        lines.append("    }")
        lines.append("}")
        lines.append("")
    else:
        lines.append(f"impl Default for {s.name} {{")
        lines.append("    /// Go zero value: a nil interface, which marshals as `null`.")
        lines.append("    fn default() -> Self {")
        lines.append("        Self::Unknown(serde_json::Value::Null)")
        lines.append("    }")
        lines.append("}")
        lines.append("")
    out.append("\n".join(lines))


def emit_probe_union(s, out):
    lines = [f"/// Port of `ahptypes.{s.name}` (`{s.file}`): snapshot-state union. The active",
             "/// variant is probed from required members in canonical order; an object with",
             "/// no members is the empty state; anything else is kept as raw JSON.",
             "#[allow(clippy::large_enum_variant)]",
             "#[derive(Debug, Clone, PartialEq)]",
             f"pub enum {s.name} {{"]
    for keys, variant in s.probes:
        lines.append(f"    {variant}({variant}),")
    lines.append("    /// A state this build does not know: raw JSON, kept for round-trips.")
    lines.append("    Unknown(serde_json::Value),")
    lines.append("}")
    lines.append("")
    lines.append("/// Go `containsAll` (`state.generated.go`): every key present in the object.")
    lines.append("fn probe_has_all_keys(value: &serde_json::Value, keys: &[&str]) -> bool {")
    lines.append("    match value {")
    lines.append("        serde_json::Value::Object(object) => keys.iter().all(|k| object.contains_key(*k)),")
    lines.append("        _ => false,")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl {s.name} {{")
    lines.append(f"    /// Go `{s.name}.UnmarshalJSON`: probe required members in order. A",
                 )
    lines.append("    /// variant whose members are present must decode, or the error stands")
    lines.append("    /// (Go returns it); no members is the empty state; nothing matches is")
    lines.append("    /// `Unknown`.")
    lines.append("    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {")
    lines.append("        if let serde_json::Value::Object(object) = &value {")
    lines.append("            if object.is_empty() {")
    for keys, variant in s.probes:
        if keys is None:
            lines.append(f"                return Ok(Self::{variant}({variant} {{}}));")
    lines.append("            }")
    lines.append("        }")
    for keys, variant in s.probes:
        if keys is None:
            continue
        keylist = ", ".join(f'"{k}"' for k in keys)
        lines.append(f"        if probe_has_all_keys(&value, &[{keylist}]) {{")
        lines.append(f"            return Ok(Self::{variant}(serde_json::from_value(value)?));")
        lines.append("        }")
    lines.append("        Ok(Self::Unknown(value))")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl Serialize for {s.name} {{")
    lines.append("    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {")
    lines.append("        match self {")
    for _, variant in s.probes:
        lines.append(f"            Self::{variant}(v) => v.serialize(serializer),")
    lines.append("            Self::Unknown(v) => v.serialize(serializer),")
    lines.append("        }")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl<'de> Deserialize<'de> for {s.name} {{")
    lines.append("    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {")
    lines.append("        let value = serde_json::Value::deserialize(deserializer)?;")
    lines.append("        Self::from_value(value).map_err(de::Error::custom)")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl Default for {s.name} {{")
    lines.append("    /// Go zero value: no active variant, which marshals as `null`.")
    lines.append("    fn default() -> Self {")
    lines.append("        Self::Unknown(serde_json::Value::Null)")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    out.append("\n".join(lines))


def emit_string_kind(s, consts, out):
    variants = OrderedDict()
    seen_values = set()
    for c in consts:
        variant = const_suffix(c.name, s.name)
        if not variant:
            print(f"WARN string const {c.name} has no suffix on {s.name}", file=sys.stderr)
            continue
        if variant in variants:
            continue
        value = c.const_value.strip('"')
        if value in seen_values:
            print(f"WARN string const {c.name} value {value!r} duplicates a variant of {s.name}",
                  file=sys.stderr)
            continue
        variants[variant] = value
        seen_values.add(value)
    lines = [f"/// Port of `ahptypes.{s.name}` (`{s.file}`): wire string enum. Go string",
             "/// types accept any wire value; values this build does not know are kept",
             "/// verbatim in `Unknown` so that they round-trip (open-enum semantics).",
             "#[derive(Debug, Clone, PartialEq, Eq, Hash)]",
             f"pub enum {s.name} {{"]
    for variant in variants:
        lines.append(f"    {variant},")
    lines.append("    /// A value this build does not know: kept verbatim for round-trips.")
    lines.append("    Unknown(String),")
    lines.append("}")
    lines.append("")
    lines.append(f"impl {s.name} {{")
    for variant in variants:
        full = s.name + variant
        sym = symbols.get(full)
        go_name = sym.name if sym else full
        lines.append(f"    /// Go `{go_name}`.")
        lines.append(f"    pub const {screaming(variant)}: Self = Self::{variant};")
    lines.append("    /// The wire form of this value (unknown values verbatim).")
    lines.append("    pub fn as_wire(&self) -> &str {")
    lines.append("        match self {")
    for variant, value in variants.items():
        lines.append(f'            Self::{variant} => "{value}",')
    lines.append("            Self::Unknown(s) => s,")
    lines.append("        }")
    lines.append("    }")
    lines.append("    /// Decode a wire value; unknown values become `Unknown`.")
    lines.append("    pub fn from_wire(value: &str) -> Self {")
    lines.append("        match value {")
    for variant, value in variants.items():
        lines.append(f'            "{value}" => Self::{variant},')
    lines.append("            other => Self::Unknown(other.to_string()),")
    lines.append("        }")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl Default for {s.name} {{")
    lines.append("    /// Go zero value: the empty wire string — an unknown kind.")
    lines.append("    fn default() -> Self {")
    lines.append("        Self::Unknown(String::new())")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl Serialize for {s.name} {{")
    lines.append("    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {")
    lines.append("        serializer.serialize_str(self.as_wire())")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append(f"impl<'de> Deserialize<'de> for {s.name} {{")
    lines.append("    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {")
    lines.append("        let value = String::deserialize(deserializer)?;")
    lines.append("        Ok(Self::from_wire(&value))")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    out.append("\n".join(lines))


def emit_bitset(s, consts, out):
    lines = [f"/// Port of `ahptypes.{s.name}` (`{s.file}`): bitset enum.",
             "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]",
             "#[serde(transparent)]",
             f"pub struct {s.name}(pub u32);",
             "",
             f"impl {s.name} {{"]
    for c in consts:
        variant = const_suffix(c.name, s.name)
        if not variant:
            print(f"WARN bitset const {c.name} has no suffix on {s.name}", file=sys.stderr)
            continue
        lines.append(f"    /// Go `{c.name}`.")
        lines.append(f"    pub const {screaming(variant)}: Self = Self({c.const_value});")
    lines.append("    /// Go `Has`: every flag in `other` is set in `self`.")
    lines.append("    pub fn has(&self, other: Self) -> bool {")
    lines.append("        self.0 & other.0 == other.0")
    lines.append("    }")
    lines.append("    /// Go `Or`: the two bitsets combined.")
    lines.append("    pub fn or(&self, other: Self) -> Self {")
    lines.append("        Self(self.0 | other.0)")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    out.append("\n".join(lines))


def emit_const(c, out):
    rt = PRIMITIVE_MAP.get(c.const_type, c.const_type)
    if rt == "string":
        rt = "&'static str"
    out.append(f"/// Go `{c.name}` (`{c.file}`).")
    out.append(f"pub const {screaming(c.name)}: {rt} = {c.const_value};")
    out.append("")


def emit_alias(s, out):
    out.append(f"/// Go `ahptypes.{s.name}` (`{s.file}`).")
    out.append(f"pub type {s.name} = {map_type(s.alias_target)};")
    out.append("")


def compute_preamble(body, fname, seen):
    """Emit only the imports the file body actually references.

    The `-D warnings` clippy gate rejects unused imports, so the preamble
    is computed per file instead of emitted uniformly.
    """
    imports = []
    if re.search(r"\bBTreeMap\b", body):
        imports.append("use std::collections::BTreeMap;")
    serde_names = [n for n in ("Deserialize", "Deserializer", "Serialize", "Serializer")
                   if re.search(rf"\b{n}\b", body)]
    if re.search(r"\bde::", body):
        serde_names.append("de")
    if serde_names:
        imports.append("use serde::{%s};" % ", ".join(serde_names))
    # Sibling wire types live in other generated modules (and `common`);
    # `types/mod.rs` re-exports them all, so a glob import covers them.
    defined_here = {n for n in seen if symbols[n].file == fname}
    candidates = set(seen) | {"URI", "JSONObject", "AnyValue", "RootResourceURI", "StringOrMarkdown"}
    if any(re.search(rf"\b{re.escape(name)}\b", body)
           for name in candidates if name not in defined_here):
        imports.append("// Sibling wire types live in other generated modules (and `common`);\n"
                       "// `types/mod.rs` re-exports them all.\n"
                       "use super::*;")
    return ("\n".join(imports) + "\n\n") if imports else ""


def main():
    global symbols
    symbols = parse_package()
    seeds = [l.strip() for l in USED.read_text().splitlines() if l.strip()]
    seeds += sorted(FORCE_INCLUDE - HANDWRITTEN)
    seen = compute_closure(seeds)

    by_file = {f: [] for f in GEN_FILES}
    for name in sorted(seen):
        by_file[symbols[name].file].append(name)

    OUT.mkdir(parents=True, exist_ok=True)
    header = ("// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.\n"
              "// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.\n"
              "// See docs/port/serve-ahphost.md for the port ledger.\n\n")

    for fname in GEN_FILES:
        names = by_file[fname]
        if not names:
            continue
        out = []
        ordered = ([n for n in names if symbols[n].kind in ("struct", "union", "probe_union")]
                   + [n for n in names if symbols[n].kind == "string"]
                   + [n for n in names if symbols[n].kind == "uint32"]
                   + [n for n in names if symbols[n].kind == "alias"]
                   + [n for n in names if symbols[n].kind == "const"])
        for n in ordered:
            s = symbols[n]
            if s.kind == "struct":
                emit_struct(s, out)
            elif s.kind == "union":
                emit_union(s, out)
            elif s.kind == "probe_union":
                emit_probe_union(s, out)
            elif s.kind == "string":
                # consts may be declared in another file than their kind
                consts = [symbols[c] for c in sorted(seen)
                          if symbols[c].kind == "const" and symbols[c].const_type == n]
                emit_string_kind(s, consts, out)
            elif s.kind == "uint32":
                consts = [symbols[c] for c in sorted(seen)
                          if symbols[c].kind == "const" and symbols[c].const_type == n]
                emit_bitset(s, consts, out)
            elif s.kind == "alias":
                emit_alias(s, out)
            elif s.kind == "const":
                ct = resolve_named(s.const_type)
                csym = symbols.get(ct) if ct else None
                if csym and csym.kind in ("string", "uint32"):
                    if ct in seen:
                        continue  # emitted as associated consts on the kind
                    # kind not in the closure: emit with its underlying primitive
                    prim = "&'static str" if csym.kind == "string" else "u32"
                    out.append(f"/// Go `{s.name}` (`{s.file}`).")
                    out.append(f"pub const {screaming(s.name)}: {prim} = {s.const_value};")
                    out.append("")
                    continue
                emit_const(s, out)
        body = "\n".join(out)
        target = OUT / ("gen_" + fname.split(".")[0] + ".rs")
        target.write_text(header + compute_preamble(body, fname, seen) + body)
        print(f"wrote {target.name}: {len(names)} symbols")


if __name__ == "__main__":
    main()
