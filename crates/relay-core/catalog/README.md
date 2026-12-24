# Model catalog

This catalog describes model metadata and display order, not which models
a particular account can use.

- To change the default [order](#order), edit [model-order.json](model-order.json).
  Its [schema](model-order.schema.json) covers the policy used in account and
  API inventories, pool lists, editors and managed client catalogs.
- To consume the public metadata, [generate an export](#export-for-consumers)
  and check its source revisions and freshness.
- To investigate a missing model, check [route evidence](../../../docs/architecture/CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence)
  and [client limits](../../../docs/architecture/CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits).

## Order

Array positions define provider, family, class, and variant ranks. Models
compare by provider, family, class, descending numeric version, and variant.
Within the same variant, named aliases precede explicit parameter sizes;
larger sizes precede smaller ones.
An undated alias precedes dated snapshots; newer snapshots precede older ones.
The normalized model ID breaks remaining ties.

Provider aliases and inference patterns also live in the JSON. Anchored family
patterns use Rust regex syntax and optional named captures:

- `version`, `variant`, `suffix`: generation and variant components.
- `parameters`: a size such as `22m`, `27b`, `2.4t`, or `8x22b`, compared numerically.
- `snapshot`: a release tag in `YYMM` or `YYMMDD` format.
- `snapshot_month`: `MM-YYYY`, used by families such as Cohere Command.
- `snapshot_day`: `MMDD` or `MM-DD`, using the reference release year when
  available. Without it, the sortable date key retains year zero.

Full `YYYYMMDD` and `YYYY-MM-DD` snapshots are recognized before family parsing.
A dated or size-only ID can obtain its omitted generation from a reference
display name recognized by the same family and class. A date or parameter size
never becomes a generation.

Class aliases match complete hyphen-separated segments; the longest match wins.
A class with no aliases is the default for recognized variants. In families
with classes, an unlisted line keeps its recognized variant suffixes together:
`gpt-7-orbit-mini` sorts with `gpt-7-orbit`, not with `gpt-7-mini`. Unlisted
lines follow listed classes, with versions descending within each line.
Hosting modifiers after `:` belong to the variant and do not change its class
or hide a dated snapshot.

Unlisted providers follow alphabetically. Unlisted families use reference
family metadata, a name prefix, and numeric versions without a guessed
capability rank. Unknown identities remain available. The same rules work
without downloaded metadata; reference identity resolves hosted aliases when
available. Ambiguous reference leaves are never assigned a manufacturer by name.

New numeric versions need no new entry. Edit the JSON to give a new class
or family a specific priority. Increase `revision` when changing a published
policy; reserve `schemaVersion` for format changes.
An explicit saved model order overrides the default. Sorting neither rewrites
route IDs nor grants model access, capabilities, prices, or protocol support.
Pool member editors follow their installation's catalog order, including for
disabled models. A group toggle changes the member's whole group on save, not
just the models visible in search.
Direct native ChatGPT sign-in keeps the application's own catalog.

## Export for consumers

From the repository root:

```sh
bun scripts/build/cargo.mjs run --manifest-path crates/relay-core/Cargo.toml --locked --example export_model_catalog
```

The command refreshes Relay's public metadata sources and writes
`.build/output/model-catalog/`. Pass a directory after `--` to choose another location.
The generated catalog is validated against its JSON Schema before an atomic
write. It generates four consumer files:

- `model-catalog.json`: ordered reference records with `position`, parsed
  `identity`, and validated `metadata`, including names and capabilities.
- `model-catalog.schema.json`: the export's JSON Schema.
- `model-order.json`: the policy used to calculate positions.
- `model-order.schema.json`: the policy's JSON Schema.

Consumers can read the `models` array as supplied, or filter their own available
IDs and retain the same relative order. `id` identifies a reference record;
`metadata.canonicalModelId` links a hosted alias when the reference supplies it.
`identity.provider` is the display manufacturer, whereas `metadata.provider`
retains the reference namespace. Account access and route identity are resolved
independently from display identity.

In export schema 2, `orderRevision` identifies the policy; `metadataRevision` identifies the merged
reference data. `sources` records each source's revision, fetch time, and stale
state: `models_dev`, `models_dev_details`, `models_dev_v2`, `openrouter`,
`litellm`, `vercel`, and `cerebras`.
Unavailable sources may leave a partial or stale export; inspect these fields.
No usable reference data makes the export fail.

`metadata.details` contains optional reference facts: provider APIs and their
individual controls, media formats, caching, hosted tools and lifecycle hints.
`capabilities.reasoningMethods` lists independent controls; `reasoningMethod`
is a compatibility preference, not a restriction to that single control.
`reasoningMandatory` and `reasoningDefaultEnabled` have distinct meanings.
An absent flag means unknown, not false. A suggested successor is not an alias.
Consumer exports include expanded field provenance and are bounded at 256 MiB.

`quality` counts provider/model records, not unique underlying models or
accessible routes. `chatAndResponses` includes only those explicit model types.
Known booleans include false; `reasoningMethodKnown` counts supported reasoning
with a named control. `limitConflicts` counts affected records once;
`conflictsByField` counts records per field, including stale disagreements.

`fieldConfidence` uses the keys of `metadata.fieldProvenance`. `direct` is
the host's own public feed, `corroborated` indicates agreement across fresh
projects (`corroboratedBy` lists matching sources), and `reference` is other
fresh evidence. Three models.dev feeds count as one project. `disputed` flags
fresh disagreements, `stale` a stale winner, `version_alias` a decimal spelling
match, `unverified` missing revision evidence and `policy` a Relay preference.
These labels describe evidence, not probabilities. Read the parsed value:
a rejected field can still have raw provenance.

The command prints a JSON summary with any sources awaiting confirmation
and the change since the prior cached revision. Cold starts have no comparison.
Changes include additions, removals, missing limits, at least twofold limit
changes and lost capabilities, with up to eight example IDs per category.

The export includes public reference records only. `.cache/` stores local
refresh state. Generating the export does not publish it.
