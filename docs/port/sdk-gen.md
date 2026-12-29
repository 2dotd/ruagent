LOGIC: 8/8 applicable Go source files = 100% (main, typescript, zod, toolsets, config, overrides, toolsetconfig, schema.go's non-reflective funcs addDef/defName/enumSchema/goRef/joinNonEmpty; 72/72 applicable funcs). N/A, excluded: gosrc.go (Go package loader) and schema.go's 18 funcs that walk Go types by reflection — Rust has no Go types; the defs come from the published schema and the rule-based parts are re-derived from the Rust sources.

# `crates/sdk-gen` — port of docker-agent `sdk/typescript/gen`

Owner: ru-tooling (wave 7). Package `ruagent-sdk-gen` (lib + `sdk-gen` bin,
`publish = false`).

```sh
cargo run -p ruagent-sdk-gen -- --dir path/to/sdk/typescript [--toolsets toolsets.json]
```

Writes `src/generated/*.ts` and `schemas/*.json` like `go run ./sdk/typescript/gen`.
`--rust-rules` re-derives the override schemas and the `Toolset` union (one
variant per type, restricted by the Rust `Toolset::validate`, read with syn like
Go reads `validate()` with go/ast). `--from-registry` builds ruagent's builtin toolsets (Go `collectToolsets`) for the
tool lists and argument schemas instead of reading them from the package.

## Migrated vs left out

Migrated: every emitter (TypeScript, Zod, index, both JSON Schema documents,
`jsonschema-go` encoding), naming rules, collision checks, `writeDir`, and
`collectToolsets` over the ruagent toolset registry (same specs as Go,
including the Recall variant of background_jobs, the fork skill, the
mcp_catalog extras and the dynamic-toolset exclusions).

Also migrated: the override schemas, the Toolset union built from the Rust
validation rules, the event union, enum and def-name checks
(`builder.rs`); rebuilding the published defs with them is a no-op (tested).

Left out on purpose (N/A): the reflection walk over Go types (`schema.go`
struct/field funcs, `gosrc.go`). The API/event/config defs come
from the published `docker-agent.schema.json` until Rust wire types derive
`schemars::JsonSchema`.

## Toolset drift (Rust tools vs the published SDK)

`rust_toolsets_match_the_published_sdk` builds every builtin toolset and
compares it with the published `toolsets.ts`/`tool-args.schema.json`. All
toolset and tool names match. 28 argument schemas differ and are listed in
`testdata/toolset-drift.txt` (the test fails on anything new):

- Rust tool schemas omit `"additionalProperties": false`; Go reflection always
  sets it. Regenerating from the registry would turn the SDK's
  `z.strictObject` into `z.looseObject` for those tools, so the published
  package is still generated from the published schemas.
- Go slices are `"type": ["null", "array"]`; Rust uses `"array"`.
- `open_url`: Rust emits an empty `properties`, Go omits it.

These are wire-schema fixes for the `crates/tools` owner, not sdk-gen logic.

## Module map

| Go file | Rust |
|---|---|
| `main.go` (`generate`, `build`'s output, `emitJSONSchema`, `addFiles`, `writeDir`) | `lib.rs` (`generate`, `add_files`, `write_dir`), `schema.rs` (`emit_json_schema`) |
| `typescript.go` | `typescript.rs` |
| `zod.go` | `zod.rs` |
| `toolsets.go` naming (`pascalName`, `camelName`, `initialisms`) + `typescript.go` (`literal`, `propertyKey`, `jsDoc`) | `names.rs` |
| `toolsets.go` (`collectToolsets`, `paramsSchema`, `stripProse`, `addDescriptionParam`) + `config.go` toolset specs | `toolsets.rs` (`collect_toolsets`, `default_specs`, `drift`) |
| `overrides.go` (all 7 override schemas), `toolsetconfig.go` (`toolsetSchema`, `toolsetRestrictions`, `allowedTypes`, `referencedFields`, `returnedMessage`), `main.go` `eventUnion`, `schema.go` `enumSchema`/`addDef`/`defName` | `builder.rs` (`overrides`, `apply_overrides`, `toolset_restrictions` over the Rust `Toolset::validate` via syn, `toolset_union`, `event_union`, `enum_schema`, `check_def_names`, `rebuild_with_rust_rules`) |
| `schema.go` Go-type reflection (struct walking, `jsonFields`, `nilable`, …), `gosrc.go` | N/A: replaced by `schema.rs` (`defs_from_document`, `toolsets_with_args`, `parse_toolsets_ts`) — see Deviations |

## Patterns

- `*jsonschema.Schema` → `serde_json::Value` (workspace `preserve_order`),
  so property order is the document order (Go `PropertyOrder`).
- `jsonschema-go` marshalling (key order `type, properties, dependencies,
  items`, then struct order; `{}` ↔ `true`, `{"not":{}}` ↔ `false`; sorted
  `$defs`) → `schema::canonical`; `encoding/json` HTML escaping → `canonical_json`.
- `errUnsupportedSchema` / `errUnsupportedZod` sentinels → `ErrorKind`
  variants; `fmt.Errorf("%s: %w")` → `Error::wrap`.
- `reservedNames` / `allowedShadows` / `unionName` / `header` kept verbatim
  (the header still says `go run ./sdk/typescript/gen` so the published
  files stay byte-identical).

## Deviations

- **No reflection front end.** Go reflects over `pkg/api`, runtime events,
  `config/latest`, toolset arg structs and builds every toolset to read its
  tools. Rust has no runtime reflection and wire types don't derive
  `schemars::JsonSchema` (that needs every crate owner's buy-in; proposed in
  WAVES.md, not done). The source of truth is therefore the published JSON
  Schema (`docker-agent.schema.json`, `tool-args.schema.json`): defs are read
  back from it, modules come from each def's `$comment` (Go `goRef`: `<file>
  <Name>`) through Go's `modules` table, and toolset tool lists from a JSON
  file or the package's own `toolsets.ts`. The emitters are full ports.
  When wire types gain `JsonSchema` derives, a builder producing `Def`s plugs
  into `generate` unchanged.
- Consequence: the regeneration test proves the Rust emitters reproduce the
  published package exactly; it does not prove the Rust wire types match the
  schema. `every_rust_event_is_in_the_union` adds one cross-check (every
  `ruagent_runtime` `EVENT_TYPES` tag is in the SDK union).

## Test ledger (Go: 22 funcs, one row each)

| Go file | Go test | Rust test | Status | Notes |
|---|---|---|---|---|
| schema_test.go | TestGenerateIsDeterministic | `generate_is_deterministic` | ported |  |
| schema_test.go | TestEveryAPITypeIsGenerated | `regenerates_published_package_byte_for_byte` | adapted | every published def is regenerated; Go reflects over api roots instead |
| schema_test.go | TestEveryEventIsInTheUnion | `every_rust_event_is_in_the_union` | adapted | checked against `ruagent_runtime` `EVENT_TYPES` |
| schema_test.go | TestSchemasMatchEncodedValues | `regenerates_published_package_byte_for_byte` | adapted | Go encodes sample Go values and validates them; Rust has no reflected Go values, so compatibility is the byte-exact schema/TS regeneration |
| schema_test.go | TestStreamIdleTimeoutSchema | `builder::tests::overrides_match_published_defs` | adapted | every override, StreamIdleTimeout included, equals the published def |
| toolsets_test.go | TestEveryToolsetTypeIsBuiltOrDynamic | `rust_toolsets_match_the_published_sdk` | adapted | every published toolset must be built from the Rust registry/constructors (missing-toolset drift fails) |
| toolsets_test.go | TestValidateCasesAreToolsetTypes | `builder::tests::restrictions_follow_rust_validate` | adapted | restrictions read from the Rust `Toolset::validate` |
| toolsets_test.go | TestToolsetUnionHasAVariantPerType | `builder::tests::toolset_union_reproduces_published_variants` | adapted | rebuilt union and every variant equal the published defs |
| toolsets_test.go | TestToolsetRestrictionsMatchValidate | `builder::tests::restrictions_follow_rust_validate` | adapted | incl. `TOOLSET_FIELDS` and method/alias-resolved fields |
| toolsets_test.go | TestEveryBuiltinToolNameIsGenerated | `toolset_lists_cover_every_tool_arg` | adapted | tool lists ↔ argument schemas instead of building Go toolsets |
| toolsets_test.go | TestCollectToolsetsKeepsPropertyOrder | `regenerates_published_package_byte_for_byte` | adapted | property order preserved through serde_json `preserve_order`; byte-exact `toolArgs.ts` proves it |
| toolsets_test.go | TestMCPCatalogExtrasMatchToolset | — | skipped | checks Go mcpcatalog extras against Go `latest.Toolset` fields; no Go types in Rust |
| typescript_test.go | TestEmitTypeScriptGolden | `emit_typescript_golden` | adapted | sample defs written as JSON Schema; output byte-equal to `sample.ts.golden` |
| typescript_test.go | TestEmitIndex | `emit_index_lists_files_sorted` | ported |  |
| typescript_test.go | TestAddFilesRejectsCollisions | `add_files_rejects_collisions` | ported |  |
| typescript_test.go | TestBuildFailsLoudly | `defs_from_document_requires_known_module` | adapted | "package without module" case kept; the 5 reflection-builder cases (Marshaler override, name collision, shadowed global, enum constants, non-string enum) have no Rust builder |
| typescript_test.go | TestEmitTypeScriptRejectsUnsupportedSchemas | `emit_typescript_rejects_unsupported_schemas` | ported |  |
| zod_test.go | TestZodOf | `zod_of_table` | ported | all 18 rows |
| zod_test.go | TestZodOfFailsOnUnsupportedSchemas | `zod_of_fails_on_unsupported_schemas` | ported | all 18 rows |
| zod_test.go | TestUniqueToolArgsRejectsConflictingSchemas | `unique_tool_args_rejects_conflicting_schemas` | ported |  |
| zod_test.go | TestEmitZodRejectsNameCollisions | `emit_zod_rejects_name_collisions` | ported |  |
| zod_test.go | TestNames | `names` | ported |  |

Rust-only tests: `emit_typescript_imports_cross_module_refs_and_wraps_long_unions`, `canonical_encoding_matches_jsonschema_go`, `write_dir_replaces_stale_files`.

Rust-only (added with collectToolsets): `rust_toolsets_match_the_published_sdk`, `params_schema_strips_prose_and_defaults_to_no_arguments`.

Rust-only (builder): `apply_overrides_keeps_comment`, `enum_schema_dedupes_and_appends_extras`, `def_names_reject_globals_and_collisions`, `event_union_rebuilds_published_union`, `toolset_union_rejects_unknown_restricted_field`, `rebuild_with_rust_rules_is_a_no_op_on_the_published_defs`.

Totals: 22 Go funcs: 9 ported, 12 adapted, 1 skipped with reason; 28 Rust tests.
