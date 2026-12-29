# `crates/sdk-gen` — port of docker-agent `sdk/typescript/gen`

Owner: ru-tooling (wave 7). Package `ruagent-sdk-gen` (lib + `sdk-gen` bin,
`publish = false`).

```sh
cargo run -p ruagent-sdk-gen -- --dir path/to/sdk/typescript [--toolsets toolsets.json]
```

Writes `src/generated/*.ts` and `schemas/*.json` like `go run ./sdk/typescript/gen`.

## Module map

| Go file | Rust |
|---|---|
| `main.go` (`generate`, `build`'s output, `emitJSONSchema`, `addFiles`, `writeDir`) | `lib.rs` (`generate`, `add_files`, `write_dir`), `schema.rs` (`emit_json_schema`) |
| `typescript.go` | `typescript.rs` |
| `zod.go` | `zod.rs` |
| `toolsets.go` naming (`pascalName`, `camelName`, `initialisms`) + `typescript.go` (`literal`, `propertyKey`, `jsDoc`) | `names.rs` |
| `schema.go` (reflection builder), `gosrc.go` (Go source loader), `config.go`, `overrides.go`, `toolsetconfig.go`, `toolsets.go` (`collectToolsets`) | replaced by `schema.rs` (`defs_from_document`, `toolsets_with_args`, `parse_toolsets_ts`) — see Deviations |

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

## Test ledger (Go: 22 funcs)

| Go test | Rust test | Status |
|---|---|---|
| TestEmitTypeScriptGolden | `emit_typescript_golden` | adapted: the sample defs Go's builder derives from `SampleEvent` are written as JSON Schema; output byte-equal to `testdata/sample.ts.golden` |
| TestEmitIndex | `emit_index_lists_files_sorted` | ported |
| TestAddFilesRejectsCollisions | `add_files_rejects_collisions` | ported |
| TestEmitTypeScriptRejectsUnsupportedSchemas | `emit_typescript_rejects_unsupported_schemas` | ported |
| TestBuildFailsLoudly (6 cases) | `defs_from_document_requires_known_module` | adapted ("package without module"); the other 5 cases (Marshaler override, name collision, shadowed global, enum constants, non-string enum) test the reflection builder — dropped |
| TestZodOf (18 rows) | `zod_of_table` | ported |
| TestZodOfFailsOnUnsupportedSchemas (18 rows) | `zod_of_fails_on_unsupported_schemas` | ported |
| TestUniqueToolArgsRejectsConflictingSchemas | `unique_tool_args_rejects_conflicting_schemas` | ported |
| TestEmitZodRejectsNameCollisions | `emit_zod_rejects_name_collisions` | ported |
| TestNames | `names` | ported |
| TestGenerateIsDeterministic | `generate_is_deterministic` | ported |
| TestEveryAPITypeIsGenerated, TestSchemasMatchEncodedValues | `regenerates_published_package_byte_for_byte` | adapted: compatibility with the published package instead of Go-value round trips |
| TestEveryEventIsInTheUnion | `every_rust_event_is_in_the_union` | adapted (Rust runtime events) |
| TestEveryBuiltinToolNameIsGenerated | `toolset_lists_cover_every_tool_arg` | adapted |
| TestStreamIdleTimeoutSchema | — | dropped: checks the Go override for `StreamIdleTimeout`; the schema is carried by the published document |
| TestEveryToolsetTypeIsBuiltOrDynamic, TestValidateCasesAreToolsetTypes, TestToolsetUnionHasAVariantPerType, TestToolsetRestrictionsMatchValidate, TestCollectToolsetsKeepsPropertyOrder, TestMCPCatalogExtrasMatchToolset | — | dropped: test Go `collectToolsets`/`toolsetconfig.go` against Go `latest.Toolset.validate()` source; the Toolset type ↔ registry sync is covered by xtask `Lint/ToolsetSchemaRegistrySync` |
| — | `emit_typescript_imports_cross_module_refs_and_wraps_long_unions`, `canonical_encoding_matches_jsonschema_go`, `write_dir_replaces_stale_files` | added |

Totals: 15 Go tests ported/adapted, 7 dropped with reason (+ 5 builder
sub-cases); 17 Rust tests.
