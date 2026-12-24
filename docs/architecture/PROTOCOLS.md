# Core and Desktop: request and response formats

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

See also [connection methods](CONNECTION_METHODS.md) for route eligibility and [continuations](CONTINUATIONS.md) for ownership across requests.

[Protocol adapters](#protocol-adapters) ·
[Shared conversion architecture](#shared-conversion-architecture) ·
[Conversation and routing contracts](#conversation-and-routing-contracts) ·
[Excel / Basis Points](#excel--basis-points) ·
[Request timezone](#request-timezone) ·
[Tool catalog](#tool-catalog)

## Protocol adapters

### Shared conversion architecture

Jump to [Interactions](#gemini-interactions), [native forwarding](#native-and-translated-requests),
[SSE](#sse-and-error-boundaries), [WebSockets](#websocket-ingress),
[tool calls](#streamed-tool-calls) or [history](#conversation-and-routing-contracts).

Five wire contracts: Responses, Chat Completions, Anthropic Messages, Gemini
Generate Content, and Gemini Interactions. Matching contracts use native
forwarding. For Desktop API sources all twenty converted directions use
one typed pipeline:

`client codec → translation/model.rs → upstream codec`, with the inverse return path.

Start at [source dispatch](../../crates/relay-core/src/protocol/adapter/contracts/source.rs)
and the [portable model](../../crates/relay-core/src/protocol/adapter/translation/model.rs).
These directions are not a Hosted capability list. The [Hosted builder](../../crates/relay-core/src/runtime/build/sources.rs)
prepares one native supplier binding. [Hosted execution](../../crates/relay-core/src/gateway/hosted.rs)
can pair it with a different client protocol only for a
[qualified direction and feature set](CONNECTION_METHODS.md#hosted-client-and-supplier-protocols).
See the [server boundary](HOSTED_TARGET.md#provider-onboarding-and-native-api-surfaces).

#### Gemini Interactions

Gemini Interactions uses `POST /v1/interactions` or `/v1beta/interactions`. Select
Interactions explicitly; a bare Google API host then resolves to `/v1/interactions`.
Generate Content discovery does not enable it. Native model routes preserve
the wire contract. Converted routes carry text, supported image/PDF inputs,
generation controls and client function calls/results in JSON/SSE. For
Interactions, provider-hosted tools stay native. Agents, background execution
and remote retrieval/cancellation are outside the model route.

`previous_interaction_id` and native long-decode `continuation_token` are scoped
to the caller, model, and original route. Relay forwards a native SSE checkpoint
before the first output and retains its route binding if the stream drops.
Stored hops can resume with both fields; `store: false` uses the token with
resent input and does not bind an interaction ID.
Converted replies use a Relay ID and a bounded local checkpoint. `store: false`
does not bind that ID or retain the portable transcript. For a converted
partner tool turn with an explicit dialog, the bounded RAM store can match
the full transcript fingerprint and restore only the original assistant
tool turns. After a tool result, each completed answer advances the fingerprint
without retaining that answer's text. The next request must include the calls,
results and answers unchanged. An incomplete reply cannot advance the binding.
Changing the key, dialog, grant revision, model or endpoint does not restore it.
For Interactions → Chat Completions, client `thought` steps in stateless
history cannot supply `reasoning_content`. The adapter captures the original
assistant tool turn when the provider completes it, even if the caller switches
from stored to stateless on the next request. See the
[JSON and SSE checks](../roadmaps/DESKTOP.md#interactions-to-chat-completions)
and the [narrower Hosted input rules](../roadmaps/HOSTED.md#continuation-profiles-to-distinguish).
Conversion **to** Interactions uses stateless requests with original signed
steps in order, never a foreign ID.
Lifecycle-only SSE is not generation; modern `requires_action` waits for
`interaction.completed` and its final usage. Failures retain known partial usage.

#### Native and translated requests

Dispatch is in [source.rs](../../crates/relay-core/src/protocol/adapter/contracts/source.rs); preparation distinguishes
`PreparedAdapterRequest::Native` from `Translated`. Portable content is separate
from opaque provider state in `AdapterContinuationState` and the bounded volatile
`AdapterContinuationStore`. No pair-specific runtime or second replay cache is needed.

Native JSON retains object order and arbitrary-precision numbers, not original
whitespace/escaping. Allowlisted repeated HTTP headers retain their value bytes
and per-name order. Both directions exclude credential fields and fields named by
any `Connection` option, including a value containing unrelated opaque bytes.
Responses omit duplicate singleton content-type, retry and request-identity fields;
JSON/SSE factories keep their own content type. Forwarding follows
[HTTP field ordering](https://www.rfc-editor.org/rfc/rfc9110.html#section-5.3)
and [connection options](https://www.rfc-editor.org/rfc/rfc9110.html#section-7.6.1).
Ambiguous client state headers remain excluded. Native SSE/WS frames
retain wire bytes except explicit terminal validation, bounded-frame rejection,
and safe error rewriting. The first valid terminal ends consumption without
waiting for EOF or trailing data.

Client authentication accepts one credential header: Bearer, Messages
`x-api-key`, or Gemini `x-goog-api-key`. LAN admission uses the same credential
as the route handler. Relay-generated HTTP rejections use the client API's
error envelope; Messages includes a matching `request-id` and `request_id`.

#### SSE and error boundaries

Relay bounds each incoming SSE event and the buffered pre-output prefix to
64 MiB. This is a local memory safeguard, not a provider limit or a cap on total
response length. Coalesced events share no total stream budget. Oversized events
fail explicitly, retain known usage, and do not authorize replay of uncertain
execution or penalize account availability. BPS keeps its separate 16 MiB event
limit.

Shared SSE parsing preserves
[event-stream framing](https://html.spec.whatwg.org/multipage/server-sent-events.html#parsing-an-event-stream):
CR/LF/CRLF, blank-line dispatch, fragmented/coalesced input and per-event limits.
Native forwarding retains byte-exact frames; each protocol owns event and terminal
validation. Responses text/tool deltas still require validation, while usage,
model identity, terminal events and opaque compaction retain their full checks.

Structured context overflow requires HTTP 400 or an error event without an
embedded HTTP status; explicit authentication, throttling and server statuses
retain their own classification.
`invalid_access_program` and `unsupported_access_program` are terminal 400
request errors; `access_program_not_enabled` is a terminal 403 request refusal.
Status-less SSE/WS events share these categories. These program refusals neither
repair history, retry or rotate accounts, nor affect account health or cooldown;
the requested model/mode is never silently downgraded.

Structured provider `budget_reached` is a terminal session-budget refusal (400),
distinct from account quota. HTTP requires status 400; SSE/WS also accept an
error without an embedded HTTP status. Explicit 401/403/429 retain their own
classification. The first terminal ends the response, retaining known usage;
later completion events and retry hints cannot revive it. History repairs,
rotation, cooldown and account penalties do not apply to this refusal.

An explicit 403 `invalid_workspace_selected` is terminal for the request. The
structured `detail.code`, then `error.code`, takes precedence; only an absent
body code permits the bounded, validated `x-error-json` identity hint. Ambiguous
or duplicate-key envelopes and prose alone do not establish this failure.
Relay returns it without history repair, candidate rotation or account cooldown.
Transient authorization refresh failures preserve the existing revision-bound
credentials; this workspace refusal does not turn them into a generic expired login.

Messages identity checks include the `message_start` model, server-side
`fallback` block boundaries and `usage.iterations` entries of type `fallback_message`.
Diagnostics retain the last validated serving declaration in
`upstreamResponseModel`, without changing the requested/resolved route.
A fallback handoff proves execution even without text or token counters, so
rejecting a substituted model cannot replay the generation on another member.
Relay does not inject a fallback policy or enable model substitution. The wire
reference is [Anthropic refusals and fallback](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback).

#### WebSocket ingress

Native WebSocket ingress starts serialized Ping heartbeats immediately after
upgrade, including the wait before the first request. The 30-second heartbeat
does not extend the fixed 60-second initial-request deadline, dispatch work,
or consume quota; closure ends that loop without a detached writer.
Native WebSocket forwarding checks message size, served model, late events,
usage/replay and safe errors. Committed output disables inapplicable retry parsing,
not served-model validation. Converted text, reasoning, refusal and argument
snapshots change only after append-only/identity checks and successful emission.
Closed Messages blocks reject mutations; deferred Gemini and tool-search calls
stay behind their output barriers. Numeric normalization preserves exact values
and does not release unfinished arguments. Service tiers, effort and cancellation
do not change as a side effect of parsing optimizations.
Outbound text requests larger than 1 MiB use masked text/continuation frames with
payloads of at most 1 MiB, retaining one WebSocket message. Each frame awaits
backpressure within the existing single write deadline. A partial or timed-out send remains
execution-uncertain and is not replayed. The reqwest client still owns proxies,
TLS and HTTP upgrade; the native frame layer verifies the handshake and rejects
unrequested extensions and subprotocols.
The ChatGPT WebSocket setting controls client ingress and the managed profile,
not provider transport. Catalog changes do not override it. BPS and converted
routes use the HTTP executor behind the same client socket; usage records the
client transport. A failed client restart does not roll back a saved setting.
`routing.transport` separately records the executor's upstream HTTP/WS boundary,
native/conversion/BPS mode, HTTP-bridge reason, and observed response format.
This is dispatch provenance, not proof of provider acceptance or execution.
HTTP content type is taken from the response.
WS handshake time covers only the upgrade attempt, not auth preparation, queueing,
or content TTFT; a reused socket and older records leave it absent, not zero.
Optional `reauth` marks a new native WS attempt whose authorization differs from
the last successfully opened socket for the same candidate in this client session.
Both the credential fingerprint and login incarnation participate; failed
handshakes keep the previous successful baseline. Initial and same-auth opens
record false; reused turns and HTTP leave it absent. Diagnostics expose only
the flag, never credential material or its fingerprint.
These fields share existing routing JSON storage and add no retry or transport policy.
Optional `codexServerTiming` records allowlisted numeric native
`responsesapi.websocket_timing` values separately from Relay timings: backend
overhead, inference, engine TTFT and inter-token intervals. They are not additive
phases, cache-hit evidence or end-user latency. Missing/invalid measurements stay
absent. Only an active response may receive a measurement; reused connections
require an exact response ID, while an ID-less event needs the sole first response.
Concurrent measurements use their exact response owner and any supplied lane
must agree. Timing notifications bypass per-response setup buffers and forward
unchanged without supplying usage, semantic output or generation commitment.
They cannot disable a safe pre-output repair. Unmatched and late events never
attach to the next response. Raw events and IDs
are not retained in this diagnostic object. BPS does not synthesize these values.
Messages streams finalize native text/thinking snapshots when their block closes
and append signature fragments in place. Portable deltas still stream immediately;
only a fully closed response can supply replayable native continuation state.
Converted Messages tool arguments may stream incrementally, but their block-stop
is withheld until the complete upstream response passes validation. A failed
terminal cannot release an executable tool call or establish continuation state.
BPS search progress alone does not mark its output item as delivered; a terminal-only
search item is materialized before the shared protocol bridge validates completion.

#### Streamed tool calls

An output limit may truncate a tool's JSON object. Responses and Chat clients
retain that incomplete argument string, the limit reason, and known usage;
Responses marks the function-call item incomplete. Only an end-of-input parse
failure in empty input or an object prefix is accepted, never malformed completed
calls or non-object input. Object-valued Messages/Gemini output and custom/tool-search
conversions still reject arguments they cannot represent. Incomplete turns have
no reusable continuation or history key, and Relay never closes the JSON for them.

Converted Chat Completions streams validate `stream_options.include_usage`.
Only an explicit `true` adds `usage: null` to ordinary chunks and a final
usage-only chunk. Upstream usage collection is independent of this client flag.
Native usage capture ignores data after its terminal marker, including later
usage, tier, and model changes. Gemini candidate endings do not end capture:
its separate trailing usage remains observable until the stream ends.
Converted Messages replies include `output_tokens_details.thinking_tokens` only
when the count is known and fits within `output_tokens`. It is not added again.
When converting from Messages, keep an explicit total; otherwise sum input
(including cache reads and writes) and output only when both are known and the
sum fits. These rules apply to JSON and SSE.

Chat and Messages tool choices are validated using their own wire shapes and
per-variant fields. Messages `none` carries no parallel-use modifier: no tools
can execute, so a separate parallel restriction is redundant. Native forwarding
keeps its existing extension policy; Responses selectors use their own resolver.
Responses custom-input deltas and missing suffixes in final text snapshots append
in place after the existing identity, prefix, and closed-block checks.

Completed streams move existing history and native continuation state into the
saved checkpoint without cloning the entire prepared request. Validation and
response encoding precede the transfer; final client emission keeps its checks.
The validated checkpoint is saved before final tool/terminal frames reach the
client, so an immediate tool-result request cannot outrun continuation storage.
Usage and lease settlement remain tied to client-stream completion.
Terminal native output moves into the checkpoint without copying its opaque
payload. Tool-argument normalization borrows unchanged input or an unchanged
buffered prefix; its owning string is retained/truncated in place, and a new
output buffer is allocated only when numeric spelling must change.
Within quoted JSON strings, normalization uses vectorized quote/backslash search
instead of visiting every payload byte. Existing escape handling, exact numeric
bounds and withholding of unfinished numbers remain unchanged. Differential
tests compare Unicode prefixes, escaped strings and malformed fragments against
the previous scalar scanner; final JSON validation stays with its existing owner.
The streaming gateway takes the completed translated response by ownership,
without cloning its body or continuation. Taking the result does not reopen a
terminal bridge or repeat its output.
Gemini native Parts retain their original order and signature/thought boundaries.

Responses stream interruptions emit one explicit `response.failed` at a safe
SSE boundary, even after visible output. An already forwarded partial frame
cannot be replaced or have another event inserted into it. Interrupted streams
retain known usage, never fabricate `response.completed`, and do not authorize
replaying an execution with unknown effects.
Transport diagnostics retain fixed timeout/body/decode, I/O and typed HTTP/2
reset/GOAWAY/reason categories, not error strings, URLs, credentials, or provider
payloads. Text that resembles an HTTP/2 failure creates no transport evidence;
the diagnostic classification does not authorize retries.

Every meaningful converted field is represented, handled locally under a stated
contract, or rejected. Conversion does not invent capabilities, weaken a schema,
disable reasoning, or turn unsupported controls into prompt text. Official
references and the [conversation acceptance matrix](../../.agents/skills/relay-protocol-adapters/references/acceptance.md)
own field-level review; third-party proxies are comparisons, not specifications.

Completed Responses identities, content and executable arguments remain immutable
between `output_item.done` and the terminal snapshot. Documented nullable fields may alternate between omission
and `null`: message `phase`, reasoning `encrypted_content`, and tool `caller`.
Completed reasoning's string `encrypted_content` comes from
`response.output_item.done`, as required for replay by the official Responses SDK.
Before comparing the terminal snapshot, retain that exact opaque value even if
the terminal omits, nulls or replaces its copy. Invalid terminal ciphertext types
still fail. Other non-null values, content, identities, arguments, and lifecycle
states must match. Without a completed reasoning item, the terminal remains the
source of continuation state. Mismatch diagnostics name only fixed protocol
fields, never provider keys or values. They distinguish index/identity failures
from changed fields and carry an allowlisted item kind, addition/removal/change
reason and before/after value shapes. BPS JSON, SSE and stored usage preserve
these locally authored details without relaxing completion validation.
Hosted web-search actions additionally reconcile their documented optional
`query`, `queries`, `sources` and open-page `url` metadata. Missing/null projections
retain already observed values; terminal metadata may fill absent fields and append
sources. Existing non-null values, action kind, item identity and lifecycle cannot
be replaced. Unknown action extensions remain strict. The shared rule covers
buffered BPS, native replay and converted streams; rejected nested fields use
fixed diagnostic paths without query text or URLs. The field shapes follow the
[official web-search item type](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_web_search.py).

### Conversation and routing contracts

- Responses HTTP recognizes the observed Codex Desktop Companion Page envelope:
  an `agent`-namespaced `function_call_output` containing only `type`, `namespace`,
  `name`, and `output`, with a valid open-page payload or numbered snapshot header.
  It preserves the exact text and item order as user input before continuation
  validation. Call identities, extra envelope fields, malformed context and
  duplicate JSON members remain outside this compatibility rule. The same
  bounded body-reading workers handle identity, gzip and zstd requests; other
  client protocols retain their original inputs.
- Messages `metadata.user_id` is opaque user attribution, not prompt content.
  Gemini conversions send its stable SHA-256 pseudonym (first 63 hexadecimal
  characters) as the documented `labels.safety_identifier`; null remains absent
  and an empty ID remains empty. Native requests stay unchanged. Arbitrary
  OpenAI metadata is not safety attribution and still requires a compatible
  endpoint rather than being discarded or relabeled.
- Responses client-executed tool search keeps its call/result kind, IDs,
  namespaces and original catalog across JSON/SSE and both continuation modes.
  Foreign models receive a callable search function; the client still executes
  the lookup and receives native `tool_search_call` items. Deferred functions
  become callable only after discovery or an explicit choice. Historical calls
  remain replayable but cannot reactivate a tool removed from discovery results.
  Exact schemas stay in the catalog/checkpoint; foreign search results carry
  loaded names rather than a second schema copy. An exact Messages endpoint
  with confirmed `tool_references` may encode the current loaded subset as
  [client search references](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool).
  Never infer this from the model name, generic tool support or a text probe.
  The search itself stays client-owned. Mixed or revoked results keep the
  portable representation, and deferred definitions get no cache breakpoint.
  MCP, file search and code
  execution remain native service features, not fake client functions.
- Converted Responses client tool-search items use `tsc_` item IDs, independently
  of their `call_id`. A precise pre-execution input-ID rejection can normalize
  legacy search item IDs once, updating item references without touching call
  links or opaque reasoning. Existing IDs are reserved to avoid collisions.
- Native Messages preserves inline tool additions/removals, their ordered system
  messages and the original tool catalog. A configured cache lifetime changes
  only `ttl` on existing ephemeral markers, retaining scope and extensions.
  Without markers, an explicit TTL marks the stable system or tool prefix
  and latest cacheable turn, skipping thinking-only tails. After 20 blocks
  it may also mark one earlier user boundary. Provider defaults and native
  threads get no automatic markers.
  On converted Responses/Chat routes,
  Relay validates and applies client-owned changes to the final callable catalog,
  preserving exact historical declarations as ordered system text. This is local
  tool-availability lowering, not native inline-tool support or native cache
  preservation. Schemas and forced choices remain enforced; unknown references,
  MCP changes and incompatible late-system targets fail explicitly.
  Contract: [Messages inline tools](https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages).
- Desktop [Message Threads](https://platform.claude.com/docs/en/build-with-claude/message-threads)
  forwards `thread.type: create` or `continue` on native `/v1/messages` with
  `anthropic-version: 2026-10-21` and `anthropic-beta: message-threads-2026-08-12`.
  Compatible sources other than the direct Claude API need confirmed
  `message_threads` support. Cache controls and usage stay provider-managed.
  Continue with `previous_message_id` and only the new messages, omitting
  top-level `system` and `tools`. Keep provider-fixed fields such as
  `cache_control` and the beta set unchanged. A changed beta set or top-level
  cache policy on a known route returns `400 thread_fingerprint_mismatch`
  before dispatch. Reordering flags or object fields does not change the
  binding or rewrite the request. Relay keeps a hashed binding in
  bounded memory for up to five minutes, scoped to the local key, model, provider
  workspace/profile, and exact upstream route and credential. Continuations
  don't write persistent tool or prompt affinity. Bind after a valid
  JSON terminal or SSE `message_stop`, including `pause_turn`; skip refusals,
  fallback turns, cut-off tool calls and interrupted streams. Unknown ownership
  returns `404 thread_not_found`. Native thread errors reach the client without
  route changes or replay; the client keeps history to create a new thread.
  Threads are unavailable through conversion or `count_tokens` and are not
  eligible for Anthropic zero data retention.
- Responses `web_search` / `web_search_2025_08_26` can use the native Messages
  `web_search_20250305` tool. JSON and SSE retain search IDs, queries, URL sources
  and URL citations, including mixed hosted searches and client functions.
  A citation covers its Messages text block; `cited_text` is a source quotation,
  not an offset into the answer. Original results, encrypted handles and citation
  blocks replay through the existing route-scoped continuation, for both
  `previous_response_id` and full history. Public URLs cannot reconstruct missing
  native state. Domain allowlists and approximate user location are mapped;
  unsupported controls, non-direct callers, failed/incomplete results and other
  server tools fail explicitly. Gemini/Chat search conversion remains unsupported.
  This bridge does not emulate `pause_turn` (see below). Native routes are unchanged.
  Endpoint references: [Responses web search](https://developers.openai.com/api/docs/guides/tools-web-search)
  and [Messages web search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool).
- `POST /v1/messages/count_tokens` and Gemini
  `/v1beta/models/{model}:countTokens` (also `/v1/models/...`) forward to native
  API sources only, under existing key, model and source permissions. They share
  text-route capacity regardless of diagnostics and do not generate a reply,
  estimate tokens locally, convert between tokenizers, use
  account transports or record generation usage/health success. Request bodies
  retain existing gateway bounds; upstream execution is bounded to 30 seconds
  and count responses to 256 KiB. Missing/invalid counts fail, never become zero;
  upstream error bodies are not exposed. Custom API prefixes and source-model
  aliases are retained. The maintained official references are the
  [Messages token-count API](https://platform.claude.com/docs/en/api/messages/count_tokens)
  and [Gemini token-count API](https://ai.google.dev/api/tokens).
- Converted Gemini text formats accept both legacy `responseMimeType`/schema
  and `responseFormat.text`; conflicting forms or non-text formats fail.
- Base64 PDF inputs preserve bytes and representable filenames. Responses,
  Messages and Interactions can carry HTTPS PDF URLs, including from Gemini
  `fileData`; Relay does not fetch them. Chat and converted Generate Content
  inputs require inline PDF data. Responses and Messages preserve PDF tool
  results; both Gemini formats also carry unlabelled inline PDFs. Interactions
  carries mixed Generate Content JSON and media as ordered text/media blocks.
  Files API references, unsupported labels and document controls stay native.
- Native Gemini `CONTINUATION` is an incomplete generation with a required opaque
  candidate token. JSON/SSE retain it and trailing usage. Its route owner is
  bound through the existing affinity store to the local key, model and exact
  original `contents`; unknown/changed contexts cannot rotate to another owner.
  Relay never resumes a generation automatically. `cachedContent` stays native
  and provider-owned; cache creation/expiry are not emulated by conversion.
- Messages `pause_turn` means an unfinished server-tool loop, not token
  exhaustion. Converted routes reject it with `stop_reason` rather than invent
  a token-limit result; matching native routes keep their continuation contract.
- Converted JSON responses reject supplied non-assistant Responses output roles
  and invalid/nonzero Chat choice indexes instead of relabeling their identity.
- Converted Messages replies validate supplied assistant roles in JSON and SSE.
  Chat history accepts both the `refusal` field and refusal content parts,
  preserving the text once and rejecting conflicts or non-assistant refusals.
  Responses-to-Chat history retains refusal parts instead of ordinary text.
- Historical Chat `function` results pair by function name, not an invented call
  ID. Ordinary Chat participant names have no lossless mapping here and fail
  with `messages[].name`; matching native requests retain them unchanged.
- Converted Chat/Messages terminal reasons must agree with their calls: a tool
  stop needs a tool call, while ordinary completion cannot contain one. The
  shared JSON/SSE completion boundary rejects contradictions with `finish_reason`
  before publishing a successful terminal or reusable continuation.
- Required or named tool choices need an actual call before a converted reply
  can complete normally. A plain-text success is rejected with `tool_choice`;
  refusals, content filtering and token-limit outcomes retain their own meaning.
- Preserve instruction/block order and protocol-specific roles. Responses/Chat
  conversion retains distinct `system` and `developer` roles in their original
  positions, including continuation identity. For targets with a top-level
  system field, initial system/developer attachments before the first
  assistant turn join that field in instruction order; user content order stays
  unchanged. Do not hoist instructions past an earlier assistant turn.
  Messages routes with explicit `interleaved_system` support instead retain
  text-only system messages at their original positions, including after tool
  results. Each consecutive system group follows a user turn and precedes an
  assistant turn or ends the input. Leading instructions retain the top-level
  system field. Reference and exact-route exclusions remain binding; model names
  and generic Messages support never enable this feature. Nonleading developer
  roles, invalid placement and unrepresentable content remain explicit errors.
  This capability does not extend Gemini's roles or qualify live provider support.
  Converted Messages input validates its own system contract before lowering
  tool changes: consecutive inline messages form one placement group, following
  a user turn or an assistant turn ending in a supported server-tool result.
  After the first assistant turn, the group ends the input or precedes an
  assistant turn. Existing text-only client startup attachments before that boundary
  retain their separate instruction/user order; this exception does not admit
  misplaced tool changes. Root instructions use the top-level field. Root and
  plain inline sections use Messages text blocks; supported tool changes retain
  their separate lowering. Null/empty inline content cannot disappear during
  conversion. Native requests remain pass-through.
  Nullable aliases cannot erase explicit limits;
  conflicting non-null limits fail before transport.
- Preserve call kind, namespace, declared name, item ID versus `call_id`,
  parallel grouping, arguments, and results. Only argument deltas concatenate;
  repeated identity fields do not. Tool names retain their declared identity;
  new calls require distinct nonblank call IDs, preserved without normalization.
  The shared conversion boundary rejects whitespace-only IDs in history, JSON,
  and streams. Malformed Chat call lists, mixed legacy/current call fields, and
  calls attached to tool-result messages fail instead of being silently discarded.
  Responses history items validate a supplied non-null `status` against the
  documented `in_progress`/`completed`/`incomplete` enum before conversion;
  malformed values report `input.status`. Native forwarding remains unchanged.
  Fresh calls to the same tool, including repeated stateful observations, are
  not suppressed by name or argument equality; replaying an old call is distinct.
- An explicit client serial-call policy remains binding. HTTP, compaction and
  WebSocket default to full Responses regardless of native catalog Lite flags.
  Client-facing catalogs and managed Codex profiles publish
  `use_responses_lite: false`, including compatible cached rows; original account
  manifests stay unchanged. An upstream Lite preference does not disable full
  Responses parallel calls: the owning native card must still confirm parallel
  support, and explicit reference exclusions remain binding.
  [Codex selects its request format from this flag](https://github.com/openai/codex/blob/5b792948f9414288b9196ae0559f218439affe20/codex-rs/core/src/client.rs#L1016-L1118).
  Only an explicit client Lite header or WebSocket metadata selects Lite; its
  omitted parallel policy defaults to serial after route selection, and a
  conflicting parallel policy fails before dispatch. WebSocket reuse includes
  the negotiated Lite/full mode; a changed mode reconnects before the next turn.
  Its marker does not serialize BPS or API-source calls. Ordinary tool support
  does not establish parallel support. Native catalog transport exclusions and
  reference exclusions win.
- Explicit `max_output_tokens` remains client-owned for native full/Lite
  generation over HTTP and WebSocket. An omitted limit stays omitted; an upstream
  refusal is returned through the existing error policy, without resending the
  request after dropping its limit. Legacy native `/responses/compact` omits
  generation limits independently of normal request preparation.
- Responses custom outputs accept strings and typed content lists, including
  representable images. Empty lists mean no content, not literal `[]`. Untyped
  custom results fail. Chat tool messages cannot carry images.
- Function and custom-tool output text stays literal when converted to Gemini:
  JSON-looking stdout is wrapped under `output`, or `error` for an explicitly
  failed Messages result. A source-file `error` key does not change execution
  status, and whitespace, duplicate JSON keys and numeric spellings survive.
  Native Gemini structured results and Relay-owned discovery remain structured,
  following the [FunctionResponse contract](https://github.com/googleapis/googleapis/blob/bc7e3baa28fbb223fa93782e130260fab8205bfc/google/ai/generativelanguage/v1beta/content.proto).
- Responses function-result names, when supplied, must match their recorded call; a
  name or item ID cannot replace `call_id`. Standalone outputs without a call
  have no foreign tool-history mapping and fail with `input.call_id`; matching
  native Responses input is preserved, not converted to invented calls or text.
- Equivalent `caller: direct` / `async: false` history is accepted. Async/program
  execution and an unexpected upstream namespace cannot silently become direct
  calls. Native Responses retains those fields unchanged.
- Schemas retain constraints. Gemini's OpenAPI and JSON Schema alternatives are
  mutually exclusive; Part payloads and supplied IDs/arguments are validated.
  Unsupported ordering/name restrictions fail instead of disappearing.
  Converted foreign tools with omitted `strict` explicitly use `strict: false`
  on Responses so its automatic strict normalization cannot change optional
  fields or object openness. Explicit booleans and schema contents are preserved;
  native Responses keeps its documented normalization default.
- Known model exclusions for temperature use the client's wire location,
  including Gemini `generationConfig.temperature`, before route admission;
  absent/null values do not request a sampling override.
- Missing reasoning settings keep provider defaults. Effort/budget rendering
  uses model evidence; a budget-based model needs a budget. Messages requires an
  output limit: an omitted limit defaults to at most 8,192, capped by a known
  model limit. Explicit incompatible limits fail rather than being rewritten.
- Messages `thinking.display` supports `summarized` and `omitted` on enabled
  or adaptive thinking. The display policy does not change effort or budget.
  Omitted summaries produce no thinking blocks/deltas; visible SSE block indices
  remain contiguous. Hiding applies only to the public projection. Portable Chat
  reasoning and original native output stay in scoped continuation state for the
  next tool-result turn, without fabricated client signatures. Native Messages
  retains its wire policy.
  Explicit summarized display requests Responses `reasoning.summary: "auto"`
  or Gemini `includeThoughts: true`; Chat has no portable summary-generation
  control and rejects that explicit request instead of discarding it.
- Gemini `generationConfig.thinkingConfig.includeThoughts` uses the same display
  policy without changing its exact level/budget or enabling thinking. False
  hides only client output; null/absence keeps provider defaults. True alone can
  request a Responses summary without inventing effort. Messages needs an
  already representable enabled/adaptive thinking control; otherwise explicit
  summary generation fails with the original Gemini parameter. Zero budgets and
  known non-reasoning models keep their disabled/default controls. Native Gemini
  retains the original flag. JSON/SSE tool continuations preserve full portable
  reasoning and original provider-owned state for both visible and hidden output.
- Provider ciphertext, Messages signatures/redacted blocks, and Gemini thought
  signatures are replayed unchanged only to their compatible owner. Public
  summaries are not signatures. Missing opaque state cannot be reconstructed
  from visible reasoning or an invented sentinel.
  Completed Responses reasoning snapshots may omit their optional `status`
  while another completed snapshot reports `completed`. This equivalence only
  affects comparison: the original payload stays intact, and explicit partial,
  null or invalid states never become completed. Buffered BPS and foreign-stream
  conversion share this check.
- Image history fingerprints retain non-default `detail`. Omitted detail and
  `auto` share the documented default; other changes cannot reuse an older
  native checkpoint. Wrong detail types and misplaced controls fail before
  conversion instead of silently becoming the default.
- Output formats validate fields by variant. Text/JSON-object modes cannot
  silently discard schema controls; nested and flat schema envelopes cannot
  compete. Invalid schema names and Gemini MIME types fail before conversion.
  Absent/null optional controls retain their defaults. Messages/Gemini encoding
  does not build an unused OpenAI-format copy of the response schema.
- Chat plaintext `reasoning_content` / `reasoning` aliases must agree. Messages
  clients may replay translated summaries with absent/null/empty signatures;
  nonempty foreign signatures fail. A new ordinary user turn can carry completed
  portable history, not an unfinished foreign tool loop. Without a native
  checkpoint, unsigned Messages summaries before that new user turn become
  visible assistant text on Responses/Gemini; they are never fabricated native
  reasoning. An available checkpoint still restores its original opaque state.
- Preserve supported URL citations and Unicode offsets. Unsupported citations
  or meaningful output extensions fail rather than disappearing.
- Metadata and advisory cache hints follow the target contract. Valid foreign
  cache hints do not promise equivalent TTLs, hits, or pricing. Required context
  edits and unsupported hosted tools are not advisory and must fail.
  The exact `clear_thinking_20251015` edit with `keep: "all"` preserves the
  converter's complete history; actual clearing, compaction and unknown controls
  remain unsupported. This policy does not grant opaque-state ownership.
- JSON, gzip, and zstd share request decoding. Compressed bodies and identity
  JSON above 64 KiB share read/decode/parse jobs bounded by available CPUs.
  Compressed and declared-large requests wait before reading; unknown lengths
  stop polling once a small prefix and the crossing chunk need worker admission.
  Small identity JSON stays inline without waiting for those jobs. Cancellation
  releases a pending read or retains its permit until blocking parsing finishes.
  HTTP body reads allow 60 seconds without new nonempty data, then return a
  local `408 request_timeout` and release read admission. Empty chunks do not
  renew the idle deadline. Admission queue time is excluded; progressing uploads,
  decoding, parsing and upstream generation have no new total deadline.
  Desktop HTTP JSON accepts up to 128 MiB on the wire and 128 MiB after
  decoding, counting bytes as they arrive even without `Content-Length`.
  Concatenated compressed frames share the expanded limit. Strict validation
  bounds the document to 1,048,576 values before materialization. Encoding
  errors, field order and exact numbers are preserved.
  The process shares a 512 MiB budget for upload buffers, decoded JSON,
  estimated preparation and translation copies, and buffered replies.
  Collection reserves space for response parsing and conversion before
  appending each chunk. Structural separators outside quoted text contribute
  to this estimate; it is not a validation decision. The final byte charge
  follows the last local clone of a buffered reply. Large allocations leave
  1 MiB for small work. This is not a process RSS cap.
  Before dispatch oversized input returns `413 request_too_large`, contention
  `429 admission_queue_full` and unavailable resources `503 gateway_unavailable`,
  rendered in the client's error format. Buffered upstream replies are bounded
  to 128 MiB; a local collection failure after sending is not permission to
  replay. Live delivery is not subject to a cumulative reply limit. Separate
  image endpoint and Hosted limits are unchanged.
  HTTP and WebSocket reject duplicate JSON object fields at any depth with
  `invalid_request` before routing. An ambiguous WebSocket `stream_id` is not echoed.
  Completed, Incomplete, and Invalid remain separate across JSON and streaming. SSE/WS lifecycle and
  terminal status must agree; EOF or bare `[DONE]` is not proof of completion.
- Incomplete/refused/invalid responses retain known usage but do not establish
  reusable converted continuation or successful route health. Temporary native
  WS continuation is limited to the same live connection and owner.

Gemini conversion supports one candidate and drains late usage after a finish
reason under a deadline. After upgrading and sending the first request, the native
WS bridge allows up to 16 active responses, including the default lane, on one
physical upstream socket. It accepts up to 32 distinct named lanes per client connection.
Each lane stays FIFO; independent lanes can overlap when their selected route,
model, headers, search mode and authorization permit reuse of that socket.
The first response's setup frames remain buffered until generation or a terminal
event, while other lanes can start before any upstream application event arrives.
That buffer is bounded to 1,024 frames and 128 MiB. Reported setup usage is retained
immediately, including on disconnect or overflow, without committing the request
for retry purposes. Reused lanes keep their existing setup-event delivery.
The bridge retains each lane's latest response identity, allowing cross-lane forks
without replacing the socket or losing the source lane.
Incomplete responses keep only volatile affinity on that connection. Replacing
or closing the socket clears all lane-local identities and volatile bindings;
it does not reset the client connection's named-lane count. A request-scoped terminal
failure preserves sibling requests and queued work, including on the default lane.
An identifier-free request error belongs to the active default lane, or the sole
active owner for legacy streams. Explicit connection-limit errors, and unscoped
errors without an unambiguous owner, end the connection and settle every owner;
ambiguous response output is rejected rather than assigned to an arbitrary lane.
Unscoped transport notifications forward without altering lane usage. Failed
same-lane continuations retire their cached parent; failed cross-lane forks
preserve the source lane's parent. Route, model and authorization checks still
govern reuse; portable replay remains the existing owner's responsibility.
Each active native response owns its candidate lease together with its request,
usage and replay capture; terminal settlement and cancellation release that
response's reservation. Explicit upstream lane and response identifiers are
checked before retries, accounting, model guards or client output, including
initial buffered events. An event naming an inactive lane or a different response
from that lane's identified active owner is ignored, including a late cached
parent arriving before another lane obtains its response ID. Events without a
lane can use a known active response ID or the active default lane. Identifier-free
legacy events remain accepted with one owner; ambiguous named-lane output is rejected.
Requests requiring a replacement socket wait for active owners to drain. Capacity
wait and authorization renewal keep reading active upstream responses and bounded
client input. A capacity wait yields to a pending safe retry. An authorization
reservation is separate from dispatched generations; cancellation
releases that reservation while a started grant rotation finishes persistence.
Admission rechecks the current route and authorization before dispatch. Replacement
retains the request identity and budget, and rejects an opaque-only predecessor
before another upgrade when its authorization incarnation changed. A safe
pre-execution retry settles its failed attempt and retains its request identity
and budget while waiting for siblings; new work does not postpone that handoff.
Handshake and live pre-output rejection borrow one `ConnectRecovery` owner.
One-shot history and identifier repairs remain consumed across reconnects,
deferred retries and HTTP fallback. The typed HTTP handoff carries the current
repaired request, continuation ownership, reset permission, transport reason and
any existing candidate reservation. HTTP reconsiders transport-specific candidate
exclusions; physical attempts retain the original request identity and shared
budget. A slow optional handshake keeps its selected member and one rotation
step, while retaining source/account attribution on native-only reconnects.
Exhausting a pre-output retry reports its error without closing the client
connection, including on the default lane. A queued fork retains its original
parent's replay history when the source lane advances before dispatch; repair
does not adopt the source's newer branch. Known usage stays on the physical
attempt that reported it.
An unknown disconnect is not replayed. Disconnect settlement releases every
active owner's lease and retains its own observed usage.
Desktop stops admitting new generations on a physical client WebSocket at
58 minutes. Active responses can finish until the hard 60-minute limit, but
queued requests are not dispatched. After the last terminal write, unserved
work gets one connection-level `websocket_connection_limit_reached` event
before close; otherwise the connection closes normally. The transport field
`clientWebsocketAgeMs` measures that client connection at usage emission,
not the SIWC upstream `socketAgeMs` or the cause of a disconnect. For a
cancellation, `clientWebsocketLimitReached` records whether the physical
owner selected the hard deadline before settlement. False does not identify
the disconnecting peer; absent means unobserved.
One client-socket owner retains pending `response.create` frames in per-lane FIFO order
across native connection preparation, retry and HTTP fallback. The local queue
allows at most 32 requests and 64 MiB of retained wire data; these are Relay
resource limits, not provider concurrency limits. A frame waiting for socket
replacement keeps its queue position and byte budget. Queued requests are prepared
only after the preceding response in their lane finishes, so continuations resolve against
completed state and acquire their own current policy, budget and lease. Invalid
queued JSON, queue overflow and unsupported controls return a local request error
without cancelling the running response. Invalid initial or follow-up requests,
missing continuation state and incompatible HTTP-fallback lanes leave the connection
usable; queued valid requests retain their order. Initial validation errors do
not extend the first-request deadline. Native-mode HTTP fallback proceeds to the next request
after a pre-output rejection without replaying the failed request; failure after
partial output remains connection-terminal. Disconnect drops pending frames
without dispatching them; control frames remain outside the generation queue.
HTTP-only transport observations are bounded, expiring, and credential/route-scoped.

When upstream WebSockets are disabled at client connection time, the HTTP bridge
multiplexes independent client lanes over its existing HTTP request executor.
It allows 16 active requests, including the default lane, and 32 distinct named
lanes for the connection lifetime. The shared pending queue retains at most
32 requests and 64 MiB; busy lanes are skipped without reordering their own
requests. Each lane prepares its next request after the prior owner settles
usage and releases its lease. Completed HTTP continuation state can fork across
lanes under the existing key, route and authorization ownership rules; this does
not establish same-native-socket opaque continuation support. The connection
stays HTTP-backed if the upstream WebSocket setting changes while it is open.
Validation errors and late stream failures stay lane-scoped. The client reader
and lane owners keep running while one physical writer flushes frames in order.
A lane advances only after its frame is flushed. Controls are bounded separately
to eight frames per lane and 16 KiB per frame. Overflow of the 16-frame queue
for local errors and heartbeats closes the connection.
Disconnect cancels active owners, releases their leases and discards pending
requests without dispatching them. Native-enabled connections use the shared-socket
bridge described above; their automatic HTTP fallback remains sequential. A handoff
drains native owners first and preserves deferred logical retries and pending client
frames, including their request identities and dispatch budgets.

### Excel / Basis Points

BPS has a dedicated [executor contract](BASIS_POINTS.md): access and request
context, executable-call validation, diagnostics, batch replay, catalog discovery,
cache boundaries, attachments, and capability limits. Read it when changing that
executor. For shared execution rules, see [pool and execution](ROUTING.md#pool-and-execution).

## Request timezone

Timezone rewriting uses the assigned proxy's validated, observed IANA zone
automatically. Startup removes the retired `requestTimezone` settings from
saved gateway state without changing other controls. Unverified legacy proxy
zones are discarded; older successful IP checks can supply observation evidence.

Proxy observations join the shared bounded refresh service as Metadata jobs.
Startup, import and configuration events register them without mounting a view.
Manual checks join the same single-flight resource. Good observations expire
after 15 minutes, with a refresh scheduled 30 seconds before expiry; failures
and missing timezone evidence retry no faster than one minute. Retry floors,
background-session pause and proxy identity/result ordering fences still apply.
Expiry is checked in the request path without network or disk I/O; unknown or
expired evidence preserves the client's timezone, never guesses a region.
Backend events coalesce redacted proxy-summary reads in visible views, not probe
requests; a newer saved check replaces an older manual result in the UI.
The HTTPS exit-IP probe
uses `https://www.cloudflare.com/cdn-cgi/trace` through the selected proxy without
account credentials, redirects, or a direct-network fallback, bounded to 12 seconds
including HTTP admission. Its displayed duration excludes optional geolocation
and is labeled as an HTTPS check, not ICMP or provider latency.

After primary success, a best-effort probe checks the other IP family through
the same proxy using `api.ipify.org` or `api6.ipify.org`. Its address and geography
share a 3-second budget and do not change the displayed primary duration.
An unavailable second family does not fail a working proxy. Conflicting countries,
regions or known timezones clear the single region/city and automatic timezone;
conflicting countries also clear the country. Both addresses remain in details.

Exit country is taken from the same Cloudflare trace as the observed exit IP.
It remains available if optional city/timezone discovery fails. No local geography
database, file import, license key, or user setup is required. The bounded optional
lookup uses `https://ipwho.is/{observed-ip}` through the selected proxy, with only
IP, country, region, city, `timezone.id`, and network ASN, operator and ISP fields
and a separate 3-second budget. Network details refer only to the primary exit.
The returned IP must match the original exit; a conflicting country discards city
and timezone rather than mixing locations. This also handles rotating proxies.
The proxy gateway hostname and login selectors are never treated as observed
geography. Cards show exit location, observed UTC offset and HTTPS duration;
addresses, timezone and sources are in the diagnostics. Only a valid IANA identifier is
stored, never a guess from a country,
IP prefix, or numeric UTC offset. A failed check retains the known zone; a
confirmed changed exit without a valid zone clears stale state. Proxy identity
and check timestamps fence stale results. Persistence precedes a hot update of
the running bound accounts, including common-proxy inheritance; the scheduler,
listener, and applications are not restarted. There is no renderer polling or
per-generation geolocation request.

Proxy cards also expose an explicit speed-test icon between the connectivity and
account actions in the unchanged bottom action strip. The middle uses a divided,
centered two-by-two grid: location and HTTPS-check time above, visible speed and
an account icon/count below. Diagnostic IPs, check time, and failure details stay
in hover/focus tooltips. Optional proxy names persist with the stored entry;
renaming never changes its identity, endpoint, or assignments.
Opening diagnostics starts neither a download nor a reputation lookup. A manual
speed test acquires one cancellable FIFO slot before its 20-second budget starts.
Three zero-byte requests to Cloudflare establish median HTTPS latency. A separate
connection streams uncompressed binary data through the same selected proxy
for up to 8 seconds or 25/100/250 decimal MB including warm-up. A scoped channel
reports 250 ms windows alongside independent HTTPS probes. Speed is the median
of at least three complete seconds after 2 seconds of warm-up; peak uses the same
windows. Failed, truncated or short tests never replace a saved result.
The private local cache keeps six successful samples per proxy (256 total) by
opaque ID, without addresses or credentials. Comparison uses these results only.
The last check retains up to 24 outcomes, not a history of exit addresses.

Reputation checks require a confirmed source and an exact IPv4 or IPv6 exit
from a successful observation under 15 minutes old. Spamhaus DROP is matched
locally against the public family list cached for one day with its date and
attribution. AbuseIPDB (30-day reports) and CrowdSec CTI (observed activity)
receive only the selected IP and their own one-use user-supplied key over HTTPS.
Keys are not persisted; results are scoped to the dialog, proxy and address.
Missing or invalid evidence is not a negative finding. No diagnostic follows
redirects, falls back to direct traffic, uses account credentials, estimates
provider access or changes routing, billing or model requests.

Only existing unambiguous timezone fields in user `environment_context` and
web-search location fields change. Ordinary text, dates, non-user messages,
missing fields, OS settings, and API-source bodies stay unchanged. Every attempt
uses its selected account's current proxy evidence, including SIWC generation
and compaction. Updates are fenced and do not rebuild the scheduler.
Desktop subscription checks use the selected transport's fresh zone to compute
minutes west of UTC at send time, including daylight saving changes. Without
valid evidence they send a UTC offset of zero, not the host's offset.
The account proxy dialog shows
the saved redacted route and current zone evidence, and flags different proxy
settings among linked methods. Editing one saved method does not edit the others.

## Tool catalog

Native routes forward the client's catalog without local relevance search,
hidden tools, or legacy optimization flags. Catalog telemetry grants no permission.

Tool-search diagnostics reflect an explicitly supplied search control together
with deferred definitions, not an inferred provider capability. A text answer
without a tool call is normal for `auto` or `none`, not a missing-tool warning.
BPS renders shared invocation/schema guidance once and indexes merged tool
definitions without changing current-over-history precedence or schema contents.
Its compact/discovery presentation and bounds are owned by the BPS executor
contract above, not by native-route relevance filtering.

Converted Responses catalogs use explicit root declarations as current execution
permissions, including an empty array. Historical discoveries and call/result
pairs remain replayable but cannot restore omitted tools or namespace children.
Without a root catalog, declarations remain incremental. Nested namespaces have
reversible opaque aliases and retain descriptions. Custom tools use one `input`
string. Unsupported hosted or client-search execution fails explicitly. Only
direct client execution is representable; empty/non-direct caller policies are
not widened.

Forced/allowed tool choices cannot enable undeclared tools or broaden a restricted
set. Choices reset per request; a continuation omitting the catalog retains its
definitions. Historical call kind/namespace remains independent of later catalogs.

Messages client-owned discovery validates the complete catalog, then exposes
non-deferred, explicitly referenced, historically called, or forced tools.
References must resolve to root definitions in successful paired user results.
Responses conversion places the initial callable catalog before history in a
developer `additional_tools` item, then introduces deferred schemas once after
the discovering result or before a retained call when discovery history was
compacted. The explicit initial item also preserves unused initial definitions
through SIWC preparation. Forced tools without history load at the end. Requests
with inline replacements/removals retain their final root catalog authority.
Other converted APIs use their root callable catalog.
Relay preserves the discovery marker and does not search, execute tools, emulate
hosted search, or promise a provider cache hit.

Parallel calls stay in one assistant turn. Every result must match an outstanding
call before ordinary user text or the next model turn. Unknown/duplicate/missing
results fail. A disabled parallel policy rejects a second generated call, including
on protocols where this must be enforced locally.

Tool results preserve text, supported media, and error meaning. Gemini IDs are
mapped separately from client IDs, and signatures remain on original Parts.
Custom input is unwrapped once; exact integral function arguments may be rendered
as integer syntax without changing fractional, string, negative-zero, or large values.
