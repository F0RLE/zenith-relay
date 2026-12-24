# Core and Desktop: usage accounting and diagnostics

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

For UI reads see [statistics and refresh](CORE_AND_DESKTOP.md#statistics-and-refresh). Hosted wallet settlement is a [separate server operation](../../hosted/server/EXECUTION.md).

[Usage and prices](#usage-and-prices) ·
[Diagnostic collection](#diagnostic-collection) ·
[Observed conversation turns](#observed-conversation-turns) ·
[Request records and retention](#request-records-and-retention) ·
[Diagnostic exports](#diagnostic-exports) ·
[Reported usage and cache evidence](#reported-usage-and-cache-evidence) ·
[Request compression](#request-compression) ·
[Cost estimates and remaining quota](#cost-estimates-and-remaining-quota) ·
[Weekly-capacity history](#weekly-capacity-history) ·
[Price provenance and service tiers](#price-provenance-and-service-tiers) ·
[Context comparison](#context-comparison)

## Usage and prices

### Diagnostic collection

Detailed request telemetry is opt-in through the existing Desktop debug mode.
Selected-route latency/cache-affinity explanations and BPS per-model catalog
diagnostics are collected only when requested; admission, health measurements,
model validation and cache ownership use the same policy in either mode.
Without it, request context/schema byte counting, cache-context fingerprints
and comparisons, BPS catalog size diagnostics, and preparation-stage clocks
are skipped. The runtime reads the host's
setting without rebuilding the listener; each admitted request retains its
initial diagnostics setting. Forwarded tool catalogs are observed read-only
after conversion and before transport encoding. Historical tool-policy settings
remain readable but cannot filter tools or reject a new request.
The UI hides route, context, and tool diagnostic panels
outside debug mode, including those in historical rows; history is not erased.
Token/cache usage, pricing, total latency, TTFT/generation speed, outcomes,
attempt history, errors, and all authorization/schema/size guards stay active.
No debug setting changes routing, provider caching, or tool execution policy.

Support exports show the saved request TTFT and latest retained send timing
with or without request phase detail. Total time outside that send is not a
retry timer. With retained phases, the summary puts first upstream reasoning,
tool activity, native tool completion, and client-call readiness on the request
clock for the latest send. Interval summaries compare those milestones, not
matched calls or receipt. Unknown or reversed intervals stay null.

Desktop saves, configuration/route switches, and refresh commands record bounded
`command_save`, `command_switch`, and `command_refresh` samples in the existing
local performance store while Debug is enabled. Each sample spans
the renderer's IPC dispatch through promise settlement and contains only the
static command name, `ok`/`error`, and elapsed milliseconds. Arguments, results,
account identifiers and error text are excluded. Recording uses the existing
asynchronous SQLite worker without awaiting diagnostic storage or replacing the
command result. A command that only queues work measures its acknowledgement, not that
work's eventual completion. These timings include IPC/queueing but exclude later
snapshot reloads and rendered frames; they are not isolated lock-wait or provider
latency measurements.

New request diagnostics retain only JSON byte counts for client and prepared
instructions, conversation, tool catalog, and whole body, across all four APIs.
The counts measure serialized JSON bytes; provider-injected context is outside
their scope.
BPS measures the final dispatched body, including its embedded catalog after
preloading/fallback.
Cached tokens still occupy context; never subtract them from the displayed
window or remove valid instructions/tools merely to reduce the counter.

#### Observed conversation turns

For an explicit session or thread, Desktop's local SQLite
[conversation_turns view](../../desktop/src-tauri/src/local_pool/store/telemetry_db/migrations/conversation.rs)
groups retained, measured attempts by local key and opaque dialog tag.
`observed_turn` numbers the requests in that sample, not the entire history.
All attempts for one request share its number.

| To compare two turns | Read |
| --- | --- |
| What went over the wire? | `delivery`: native `delta`, restored `replay` or `full`. A restored replay can still send a full body. |
| Was there extra traffic? | `physical_sends` and `total_body_bytes` include an uncompressed retry after a gzip 415, not another generation. |
| Did the route change? | `source_changed` and `worker_changed` compare account/source and process respectively. Neither proves a cache hit. Missing measurements stay `NULL`. |

The view follows diagnostic retention. Neither join tag establishes
[continuation ownership](CONNECTION_LIFECYCLE.md#continuation-ownership-and-replay)
or appears in a [support export](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/usage_export/conversation.rs).

### Request records and retention

Trace [writes](../../desktop/src-tauri/src/local_pool/usage_writer.rs),
[schema changes](../../desktop/src-tauri/src/local_pool/store/telemetry_db/migrations.rs),
[reads](../../desktop/src-tauri/src/local_pool/store/telemetry_db/reader.rs)
and [retention tests](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/retention_batches.rs).

Usage retains one final result per logical client request and one consumption
record per physical send (`requestId`, `attempt`). The Usage list shows sends
directly, including retries and tool discovery, with each send's observed tokens
and API equivalent. Repeated observations replace the same send; late corrections
do not replace the logical outcome. Summary request counts, success and timing
use logical results; consumption, pricing, model/member attribution and quota
equivalents use all sends. Attempt elapsed times are never added together.
Schema 36 adds retained earlier sends to existing rollups once, preserving archived
aggregates. Missing historical sends or unknown usage are not reconstructed.
Request filter choices come from distinct values in retained physical-send
history within the selected period, not the current page or a fixed list.
Requested/routed models, pool members, protocols, transports and error categories
share this history projection across report tabs. Current inventory supplies
labels/catalog ordering, not extra filter values; retained removed members stay
selectable. Selections do not hide alternatives, and expanding the advanced panel
does not issue another report query. Period and outcome choices remain fixed
query modes.
Older Desktop hosts that omit model/member filter fields use an unfiltered,
events-free aggregate read for the same period. This compatibility path does
not substitute current inventory or one page of events; supported empty arrays
remain empty, and concurrent fallback reads for the same period join in flight.
Desktop usage reports run on a blocking worker. A read-only WAL connection pins one
snapshot/history revision under a short writer lock, then computes without holding
up request/state writes. Its 24 MiB pager and the writer's 8 MiB pager share a
32 MiB budget; in-memory tests retain one connection. Pagination decodes only
selected rows; aggregates and filter choices use narrow indexed projections.

Weekly-capacity cards and charts, cache sessions, individual request diagnostics
and API equivalents use SQL-only snapshots on that same bounded reader.
On file-backed databases they read committed observations without
waiting for the request-writer mutex. SQLite's
[WAL snapshot isolation](https://sqlite.org/isolation.html) preserves one consistent
view; transaction cleanup, query-only mode and pager budgets remain unchanged.
Usage-backed capacity collection still pairs its read with the usage revision
and retains the existing commit fences.

Logical totals/timings remain separate from physical-send consumption/pricing.
Price groups preserve member/model/tier/context boundaries. All-time reports
merge unrecorded sends into matching rollups before pricing. Bucket rounding
is separate from report totals. Every path keeps the `(requestId, attempt)` legacy
exclusion. Account quota windows use the same read snapshot and pager budget,
with pricing after snapshot release. Cache publication retains the revision
captured before reading, so concurrent writes cannot relabel stale results or
mix totals from different snapshots. Append-only index migrations do not rewrite
retained requests or sends.
Deleting/expiring usage removes corresponding attempts; missing earlier history
is not reconstructed. Actual retry/stop decisions are recorded when known.

#### Expiry and rollups

Retention captures at most 256 oldest expired request IDs in one transaction;
archiving physical sends and deleting history use exactly that captured batch.
Startup, every 256 new requests, and a once-per-minute Desktop worker use bounded
batches. The worker reserves the SQLite writer before reading a batch and defers
if it is busy. Failures log the stage and SQLite result code when available.
Aggregate totals survive expiration and caches are invalidated after a committed batch.

Schema 46 stores identical routing/tool diagnostic JSON once in an immutable,
SHA-256-indexed dictionary. Request results and physical sends retain independent
references, so late usage corrections cannot change a completed logical result.
Transactional reference cleanup follows replacement, history expiry, clearing and
account removal. Existing inline records remain readable and convert in batches
of at most 256 per table at startup and during minute maintenance.
Verbose route/cache/transport, context-size and BPS-catalog observations expire
after seven days, independently for each request/send. Core outcomes, request
timing, tool counts/policy, reported usage and pricing retain the 30-day history
window; lifetime aggregates remain available. Compaction invalidates report caches
only after commit. Freed SQLite pages are reused; startup does not run VACUUM.

Usage corrections and mixed state/purge batches are atomic with WAL/FULL durability.
Unchanged values can skip redundant updates, never request/attempt observations
or account purges. A bounded eight-statement cache excludes dynamic report queries.
Per-item inventory observations persist changed accounts/sources/keys and automation
state in one transaction before publishing memory. Full inventory replacement
merges and clears these observations atomically, preventing removal, reorder or
reimport from reviving older records. Registration revisions and usage identity
fences remain authoritative when notifying eligibility changes.

### Diagnostic exports

Follow the [export command](../../desktop/src-tauri/src/local_pool/commands/recovery.rs)
and [filtered export tests](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/usage_export.rs).
For Hosted, see [customer reports](../../hosted/server/EXECUTION.md#customer-reports).

Desktop request details show the send outcome, measured input-cache share, and
connection or model differences when known. The explicit diagnostic JSON export
contains the recorded transport, timing and admission evidence.
On explicit export only, `reasoningLatencyComparison` compares successful
single-send observations on the same recorded key/source/candidate/account,
requested/resolved model, protocol, client/upstream transport, execution mode,
and requested/observed service tier. The read examines at most the 1,000 logical
request records at or before the selected record and excludes observations more
than seven days older. It neither scans all retained history nor runs on page
entry, and does not send model requests or change reasoning defaults.
Groups use the recorded effective reasoning level; unknown settings and missing
TTFT stay excluded, not zero. Counts, nearest-rank p50, p95 (20+ samples), input
size and observed cache fractions expose sample limitations. Two groups with
five samples each are only a display threshold, not statistical significance.
This is observational evidence, not a controlled same-prompt experiment or an
inventory of currently available levels. Prompt, context, cache and provider-load
differences remain confounders; no automatic quality/latency recommendation is made.
Schema 4 keeps the logical outcome, time and summed usage in `finalRequest`.
`latestAttempt` references the corresponding row in `attempts`, where transport,
tools and cache evidence live. A differing final observation is stored alongside
that attempt; `fromFinalProjection` marks a missing original send row.
`localObservation` describes a rejection without a send. The summary counts
each retained send once.
Missing counters remain null, and each subtotal reports its observation coverage;
missing/truncated history never claims complete consumption. Intermediate,
retrying, failed, disconnected, uncertain and conflicting outcomes are distinct.
The allowlist includes up to 64 newest attempt observations, numeric usage,
known Relay error codes, protocol classifications, tool/context/catalog sizes,
routing classifications, cache comparisons and transport timings. Arbitrary
provider error text and unrecognized service-tier text are not exported; the
latter retains only a report-local reference. References are salted per report.
Prompts, tool arguments, provider messages, credentials, URLs, raw identifiers
and configuration are excluded. Reports are capped at 256 KiB and drop older
detail rows first. The summary still covers the retained sends read before this
size limit, marking omitted detail and any removed `latestAttempt` reference.
No raw provider-usage record is invented or persisted for this export.
`observedAt` is the database observation/update timestamp in UTC, not request
start time. Tool call counts before and after client translation are separate;
batch expansion can make them differ without indicating a failure.
`tools.clientWebSearchDeclared` measures a built-in search declaration in the
incoming Responses request; `routing.transport.requestPayload.webSearchDeclared`
measures the declaration in the SIWC frame actually written, after delta trimming.
Both are opt-in. A missing observation is unknown; neither flag counts search calls.
The export names the pre-transport tool-policy snapshot `tools.policyCatalog`,
not `forwarded*`: BPS embeds a catalog index and loaded contracts as prompt text.
`renderedSchemaBytes` counts parameter-schema text, not all prompt/wire bytes;
zero native `upstreamContext.toolCatalogBytes` is therefore compatible with
loaded prompt contracts. Transport `preparationAccounting` counts only observed,
non-overlapping preparation phases. SIWC's post-catalog `cacheContextMs` is measured
separately from `catalogMs`; older observations can include both in `catalogMs`.
Nested schema validation is not added again. The remainder includes unmeasured
setup and rounding.
`relayHistory` remains a same-request client-to-upstream comparison, distinct from
the previous-completed-request comparison in `upstreamHistory`.
`leadingContextAlignment` compares after leading developer/system messages and
the SIWC catalog declarations inserted by Relay. `skippedUpstreamRelayItems`
counts the explicitly marked generated prefix, including BPS developer wrappers
but excluding relocated client instructions.
The literal prefix remains separate. Either prefix count stops at the first
different item, even when later history matches; neither is provider cache evidence.
Continuation deltas are not aligned to materialized history.
`routing.recoveryProbe` records a recovery permit (`siwc_internal_close` or
`circuit`) even when the response owner determines the selection reason.
`recovery_probe` replaces the legacy reason `fallback_attempt`; neither
implies a retry. For consecutive observed sends of one tracked request,
`attemptTransition` distinguishes `route_switch` (different candidate),
`same_route_retry` and `discovery_followup`. First sends and unknown
transitions omit it. A planned retry alone is not a second send.
An interim successful-HTTP `tool_discovery` observation without error metadata
is pending, not a failed or completed logical request. `requestTiming` starts at
client ingress. For WebSocket turns handed to the shared executor, the clock
starts at `response.create` ingress and includes time queued behind another
turn, model discovery and route waits before handoff, not socket idle time.
`preAttemptMs` ends at the first observed executor start and
includes body read/parse, the HTTP BPS access check (`bpsAccessRefreshMs`), cache
accounting, and first-attempt selection and preparation. `routeCompatibilityMs`
and `routeReservationMs` are inside `candidateSelectionMs`; reusing an existing
reservation does not start a reservation clock. `routeReservation` separates
owner and prompt restore from admission. Admission includes queue-lock waits,
reservation attempts, activity publication and owner refresh. `ownerStore`
measures the durable refresh including any reported connection wait. On a
committed Desktop write, `ownerStore.phases` separates `writeUs` (including
transaction setup) and `commitUs`, excluding connection acquisition.
During one compatibility pass,
native SIWC validation, call pairing and per-model Responses history keys are
reused, but route ownership and permissions are checked for every candidate.
`preAttemptUnattributedMs` subtracts only measured top-level phases.
`priorAttemptsMs` is the interval from the
first to the latest executor start, including retries and gaps. Older unsplit
retry records use `legacyPreFinalAttemptMs`. SIWC lane wait and WebSocket upgrade
are inside the attempt clock. Discovery rounds can share that clock. `postAttemptMs`
measures settlement after the recorded latency milestone. When readiness follows
that milestone, `postAttemptBeforeClientReadyMs` and `afterClientReadyMs` split
the interval. Debug `streamSettlementMs` measures the local SSE completion callback
before readiness and usage emission; it is not an extra phase or a database timer.
`streamSettlement` separates rotation, prompt affinity, route affinity and
native replay. Route affinity includes `routeStoreMs`, which includes the
Desktop connection wait (`routeStoreWaitMs`). `routeStoreRows` counts attempted
bindings, including route fingerprints but not prompt rows or retries.
Desktop `routeStorePhases` counts committed route batches and sums `writeUs`
(transaction setup and writes after lock acquisition) and `commitUs` separately.
`firstBusyWriter` samples the operation at the first observed contention in
those batches; it does not attribute the entire wait to that operation.
A successful stream merges observed and
terminal call IDs before binding. Desktop commits response/call owners and
their route fingerprints together in batches of up to 1,024 identities.
Prompt ownership remains independently revision-checked. On Desktop the first
nonempty batch can also commit the prompt. `promptBatchFailed` is present only
for a joint attempt; rollback retries the local writes separately, never the
generation. `promptStore` measures a standalone write. Prompt lock wait,
scheduler wait and scheduler work are nested in `promptAffinityMs`. Native replay size
accounting runs outside the shared store lock; insertion checks the current limit.
The export separates `upstreamTtftMs` and `clientFirstOutputMs`; unclassified older
timing is `legacyTtftMs`.

Desktop's primary speed is all output tokens (including reasoning) divided by
elapsed seconds, including the initial wait. Rows use the displayed send duration;
the summary and Overview use the paired logical sums `speedOutputTokens` and
`speedDurationMs`, not the mean of row speeds. Both rates require successful
non-image samples, positive tokens and time, and at most one token per ms.

Output speed estimates delivery, not model compute. It subtracts reported
reasoning and one token for the first output. Attempt `generationMs` retains
first output to completion. With socket read observations, details and new
logical records use the first-to-last text interval instead, requiring a known
reasoning count and at least two deltas at distinct times. Known tool, mixed,
empty and non-streamed JSON responses do not contribute to new output estimates.
Without read observations, details omit this rate; aggregates retain the
first-output-to-completion estimate for other streams and historical records.

Native Responses passthrough records upstream text/tool/reasoning arrivals and
terminal time directly from its existing stream parser, including requests without
tools. Successful legacy `codex_*` background markers are exported as
`requestOrigin`, not error references; failed and unknown categories remain errors.
Failures after local BPS catalog lookup retain the bounded, redacted provider
error fields and observed upstream HTTP status in usage diagnostics, for both
buffered and streamed responses. Client-facing discovery errors remain generic;
retaining diagnostics does not authorize another generation or route replay.

Image debug diagnostics keep normalized client-requested options, options read
from the final outbound JSON/multipart body, provider-reported envelope/item
metadata, and observed raster-header dimensions separate in `routing.images`.
Empty per-image `reported` objects are omitted; envelope metadata is not copied
into individual outputs. Images share the request/attempt clock with text routes:
body parsing, candidate selection, request preparation, HTTP headers and upstream
completion are observed separately. Buffered JSON leaves TTFT unknown; streamed
images record first nonempty image output, and cancellation does not invent
upstream completion. Full image payloads use `stateless_image_request` as their reason.
Reasoning comparisons are inapplicable to the Images endpoint;
other endpoints require a known effective level before checking transport observations.
Collection uses the existing diagnostics gate. Only final SSE images are probed;
previews are excluded. PNG, JPEG, WebP and GIF probes decode at most 16 KiB of
header bytes per output, with at most ten output records. This is not full image
validation. URL outputs are not downloaded; missing, unsupported or malformed
headers remain unknown and do not change response bytes or retry policy.
`sentSizeMatches` compares an observed header with an explicit sent size;
`auto` and absent dimensions do not imply a match or mismatch. Provider metadata
does not prove the serving model or applied quality. Only known public model
names, allowlisted options and dimensions are retained, never prompts, image
bytes, URLs or custom identifiers. Support exports reapply this allowlist.
These diagnostics expire under the existing seven-day detail retention;
usage accounting is unchanged. Disabling diagnostics before finalization removes
the image detail from the emitted usage event.

### Reported usage and cache evidence

Counters, served model, tier, timings, and safe provider error IDs come from
upstream observations. Buffered SSE retains the last reported service tier even
after failure or truncated EOF; JSON discovery uses the shared nested-response
usage and tier readers. An omitted tier stays unknown for a new generation.
First output excludes heartbeats, empty deltas, lifecycle
events, terminal snapshots, and synthetic client SSE. Unknown timing stays unknown.
Buffered account SSE, including SIWC with a non-streaming client, observes the
first upstream output during bootstrap and collection, retaining it after a
partial failure. Its completion clock stops before client conversion. A JSON
snapshot records upstream completion, but leaves TTFT and generation unknown;
wrapping it in client SSE does not create timing evidence. Streaming SIWC clients
receive native or converted output before the upstream terminal event.
Native SIWC discovery can release a validated completed function or custom call before
terminal when parallel calls are allowed and its visible output order is known.
The terminal still validates the round. A late failure does not replay the call.
BPS envelopes and local catalog lookups remain buffered.
Each discovery generation owns its upstream first-output evidence: a follow-up interrupted
before any output keeps TTFT and generation unknown, even if an earlier lookup
already produced client-visible output. Client-output timing remains separate.
Opt-in SIWC `websocketSendToTerminalMs` measures a single frame send through its
observed terminal event, including non-discovery requests and excluding socket
setup and previous rounds. The same send publishes `websocketReads` only at a
terminal. It counts accepted events and nonempty output-text deltas (UTF-8
bytes, largest delta, first/last offset and largest gap) at decoded message
read time, before JSON processing. `maxReadWaitMs` measures the longest read
including decoding; `maxReadPauseMs` measures the longest pause between reads,
including downstream backpressure. Neither measures raw network arrival.
No terminal means neither observation is available. `socketParseMs` covers
local validation and fingerprinting; `socketPlanMs` covers checkpoint comparison
and frame encoding. `socketSettingsChanges` reports only fixed categories of
normalized setting and local discovery contract changes. For a full replay
with both inputs observed, `socketInputComparison` compares prefix lengths
before and after skipping only Relay-generated catalog headers. `boundary`
labels the prior input as a prefix, a shorter new input, or the first difference
in markers or item content. `matchingAfterBoundary` counts later equal items at
the same positions after header removal. `historyRejection` records the actual
failed check on `socket_history_changed`, separate from this comparison.
`publicInput` compares the prior input before private lookup rounds with the
current public request, excluding both catalog headers and only recorded
generated declaration slots on each side. It requires both observations and a
confirmed receipt for any previous lookup. `sharedItems` counts the exact
prefix. `firstDifference` gives zero-based positions in the prepared arrays,
fixed item kinds and, for equal content, changes to recognized root attribution,
completed message status and turn-ID markers. If markers differ first,
`laterContentDifference` locates the first subsequent content change, if any.
On catalog removal or a failed unchanged-catalog trace check,
`firstUnverifiedDifference` records the first prior-input
position that failed validation, skipping accepted omissions. A missing tail
has no current index. It is absent for other checks and older observations.
No marker values are recorded.
`markerOnlyDifferences` and `contentDifferences` count unequal positions in
the overlap without realignment. A missing tail is not an edit to each item.
`socketPriorTurnOmissions` counts verified duplicate trace omissions when
the full prior prefix was checked for these omissions. A separate difference
can still require full history. An absent count is unknown, not zero.
`socketMaterializedTurns` counts public output positions reverified in a fresh
full send or a returning socket's suffix, not unique turns, inherited positions,
later omissions or provider cache hits.
These observations never authorize continuation, restore removed tools or
indicate client intent.
On `new_session`, Desktop `socketRuntime` records how the graph was first
published (first listener, listener restart or runtime replacement), the
manager-local generation and graph age at socket setup. `priorSessionGeneration`
compares the same hashed lane with up to 128 recent setups retained for 55 minutes
across graphs. `priorTurnParked` reports whether that earlier graph still had
a parked, non-prewarm turn at replacement. Missing or busy observations are
unknown. This snapshot neither proves reuse was possible nor transfers any socket
or checkpoint. `siwcSummary` marks Relay's own
summary bridge, not an inferred client operation.
For local continuation mismatches, `continuationMismatch` reports the rejected
check and whether the graph was retired at rejection, not a verdict on every
candidate. The client error and ownership checks remain unchanged.
For local `adapter_reasoning_unsupported`, `reasoningRejection` separates the
reported admission check, normalized explicit `effort` (`other` if unknown)
and recognized `codexMode`. Missing fields are not inferred from the model.
Partial cumulative counters merge without null erasure; checked derived totals
stay unknown on overflow, and reported totals are retained.
Missing reasoning counters stay null; zero requires an explicit numeric value.
Cache diagnostics distinguish a missing observation from `unavailable` sent by
the provider. Codex server timing is WebSocket-only; a missing WebSocket event
remains unobserved.
Request-size diagnostics reuse exact serialized value sizes for both body and
section totals.
Callers that already measured the unchanged tool catalog reuse that byte count.
An `additional_tools` item contributes its tools array to the catalog, not its
wrapper to instructions or conversation. Outer object and conversation-array
delimiters contribute to body bytes. Historical sizes remain as recorded.

Cache read/write counters remain per-request observations, including explicit
zeroes. The request receipt uses only that send's reported duration, response
policy and per-duration writes. The provider's returned default is separate
from the lifetimes of individual prefixes. Older observations without provenance
show the reported duration without assigning it to a write. A cache hit, socket,
affinity binding or later send cannot establish an eviction deadline.

Managed account Responses requests preserve a client-supplied `prompt_cache_key`.
For Codex/BPS/SIWC, an absent key and identified client context supply a deterministic
opaque key scoped to the local key and resolved model, shared by HTTP and client
WebSocket paths.
SIWC does not upgrade the client's cache policy. A preserved routing-affinity
hint is not evidence of a provider cache hit; the UI labels it as affinity.
Unscoped requests and API-source bodies receive no generated key. Compact and
search endpoints keep their own contracts. Cache hints never authorize a
continuation or override quota, load, eligibility, or client cache controls.
BPS keeps explicit historical declaration updates at their original positions,
with root overrides and non-default tool controls after history; current schemas
and permissions win. Root-only catalogs retain their original stable prefix
placement. Changing a root-only catalog can
still invalidate that prefix. Default automatic selection adds no policy suffix.

### Request compression

HTTP request compression runs after final credential/continuation guards and
before dispatch admission. Only native Codex account POSTs to the official HTTPS
`chatgpt.com` Codex Responses paths opt into Zstd level 1: bodies from 64 KiB
through 8 MiB, only when encoding makes them smaller. Other origins, API-key
sources, BPS, SIWC, compact/search endpoints and already encoded bodies stay
unchanged. BPS rejects gzip/Zstd request bodies during JSON decoding; its
[observed request-encoding contract](BASIS_POINTS.md#http-request-encoding)
is independent of native Codex support. At most two encoding jobs run
concurrently; saturation keeps the identity body without queuing another job.
Encoding shares the reusable request body across the blocking worker and async
caller; the original request stays available until encoding succeeds. Local encoding
failure retains the original unsent body; remote rejection or uncertain execution
never triggers a new compression retry.
Debug diagnostics expose full/continuation payload mode, a transport/payload
reason for full input, post-guard JSON and encoded-body sizes, and encoding time.
`compressionUs` includes body preparation and blocking-pool scheduling; legacy
`compressionMs` is its whole-millisecond equivalent, not codec CPU time.
`authorizationMs` measures credential preparation and BPS access checks per
send. Subsequent setup is `httpDispatchPreparationMs` for HTTP (including
encoding) or `socketDispatchPreparationMs` for SIWC WebSocket (including
parse, lane wait, handshake, planning and final admission). These timers run
inside the attempt, unlike the earlier `requestPreparationMs`.
On converted requests, `requestPreparation.conversion` records the client
and upstream protocols and counts restored native turns, callable functions
and deferred Messages tools. It does not include names, schemas, arguments,
results or continuation IDs. Native requests omit this field.
`httpSendToHeadersMs` begins at HTTP execute and includes connection setup,
transfer and upstream waiting, not isolated upload time. It overlaps the
existing dispatch-relative headers/TTFT milestones.
These optional fields remain absent for unobserved stages and old records.
These exclude framing/TLS, do not prove delivery, and do not diagnose provider
cache misses. Missing observations stay missing. Native WebSocket setup already
opens only the selected authorized route before constructing/sending the payload;
connection reuse is recorded separately. No background all-account warmup,
`generate:false` model request, or provider cache prefill is introduced.

### Cost estimates and remaining quota

API-equivalent cost is a display-only estimate of token usage at API prices.
Price resolution uses observed provider prices, exact reference,
canonical reference, then manual fallback. Components, service tiers, and
published long-context bands stay separate; missing prices are not zero and do
not inherit another tier. Each request uses the highest applicable band for
its actual input size. A threshold is exclusive unless the schedule specifies
`inclusive: true`. A model's context limit does not create a pricing threshold.
Canonical and image lookups use indexes built with each immutable catalog, not
full-catalog scans per projected model. The indexes enforce family isolation,
alias conflicts and image-match precedence, and are replaced with the catalog.
Desktop request details itemize input, cache read/write, and output using the
same query-time catalog snapshot and component rounding as the request total.
Reasoning cost is included in output. Missing breakdowns or
rates remain unavailable; a measured zero is distinct from an unknown cost.

Desktop remaining-quota cards share the persisted weekly-capacity calibration
below for text work. Image-only pool connections receive no text-based weekly
value forecast; enabling Codex text access restores the text estimate, not an
image allowance. Provider-reported quota windows and actual image usage/pricing
remain unchanged. A full main quota window does not prove unlimited images.
Each current proven subscription ledger contributes at most its latest
valid paired measurement (at least 5% consumption and 80% priced tokens). Only
the priced component is used; missing prices are not extrapolated. Coverage is
persisted and shown. Older records default to full coverage because their
collector required it. Overview still excludes partially priced measurements.
Within a plan, weekly duration and pricing revision, each exact workload is
retained separately. Recent evidence is preferred within each profile, with the
existing 72-hour fallback. The card uses one median across the retained ledger
measurements, including mixed workloads, not a selected profile or the midpoint
of range bounds. One-subscription evidence remains explicitly labelled by sample
count, not promoted to a verified subscription allowance. This shared point is
scaled by the same remaining weekly fraction for comparable cards. Five-hour
quota observations and resets are not inputs to the weekly calibration.

Current inventory, membership and quota evidence fence persisted samples before
the collector catches up. Missing identity, unknown plan, reset, unvalidated prices,
quota corrections, expired or future observations cannot supply calibration.
Linked SIWC routes can display Codex/BPS quota meters but the association does
not establish a shared weekly value forecast. Snapshot projection performs bounded,
indexed anchor/latest-measurement reads, not request-history aggregation. Anchors
and history survive restart; there is no per-account cumulative fallback.
Catalog revisions trigger background revaluation, not a new quota baseline or
a requirement to consume another 5%. The collector prices the retained paired
interval using only its actual model/tier/context usage, then persists a separate
current-price calibration in the anchor. Unrelated catalog/metadata edits do not
discard that evidence. Real tariff changes update the estimate only when usage
is still complete and price coverage remains at least 80%; otherwise it is unknown.
New measurements retain a price-independent usage fingerprint, so repricing
rejects removed or corrected usage even when the coarse workload mix is unchanged.
Legacy anchors recover from retained intervals within 72 hours (raw sends are
retained for 30 days), skipping only compatible legacy pricing-change events in
a bounded lookup, never structural discontinuities. Original observation/reset
times and expiry remain unchanged. Historical chart rows retain their as-observed
prices; this revaluation neither rewrites history nor adds fictitious consumption.
Snapshot projection reads the persisted calibration and never reprices raw sends.
Cards show one approximate weekly remaining value or `—`; tooltips identify
workload/profile count, sample count and pricing coverage.
Cards requiring reauthentication retain historical API-equivalent usage and
payback, while hiding quota, reset-credit controls and remaining-value forecasts.
Account cards use a native lifetime-economics projection across their persisted,
explicitly linked sign-in connections. The usage tooltip shows Codex,
Excel/BPS and SIWC contributions, including inactive or reauthentication-required
connections. Individual connection usage and quota evidence remain separate.
Account associations, not matching labels or emails, define this aggregation.
Payback uses the selected connection's saved purchase cost once. Clearing that
cost leaves payback unknown; inactive routes do not restore an older price.
When editable, missing cost links directly to its field in member settings.
Wholly unpriced usage stays unknown.
Forecasts expire at target reset, stale quota or the calibration's next expiry
even without a new snapshot. Provider-reported dollar balances remain distinct.
These display-only estimates do not change quota, admission, routing or billing.

### Weekly-capacity history

Overview's weekly-capacity history estimates the **full** weekly window.
A native coalesced worker
consumes existing state events even with the window hidden; it makes no provider
requests and does not project the UI snapshot. It pairs at least 500 basis points
of quota consumption with completely priced input/cache/output usage from that
interval. Codex/BPS routes sharing a native workspace identity count once, using
the newest usable weekly window with a known plan. An explicit route group with
one unambiguous native workspace includes plan-enabled SIWC sends once in the
same estimate. This attribution is statistical: only Codex/BPS provide the
weekly percentage and reset, and SIWC app ceilings are not weekly observations.
Unknown ledger identity/plan, incomplete prices or missing observations produce
gaps. Subscription price does not determine a quota multiplier.

Desktop resumes previously excluded subscription workspaces once on upgrade.
Their forecasts require a fresh pair of quota observations. Existing measurement
cutoffs are preserved so earlier samples are not reused.

Capacity = interval API-equivalent microUSD × 10,000 / consumed basis points.
Intervals containing image usage are excluded from this text calibration even
when all generic token counters are present. Removing only their image cost
would still misattribute an unproven quota delta to the remaining text work.
The next text-only interval can establish new evidence. Image usage, API-equivalent
cost and payback continue through the separate image accounting path; no image
allowance is inferred from ChatGPT web or the Codex main window without evidence.
The default **All models** view has one series per plan. A selected model includes
only its single-model intervals; mixed-model observations remain in **All models**.
Each hour or day uses the last price revision observed in that bucket. Each shared
ledger contributes its latest measurement at those prices; the chart plots the
median of those measurements. Price revisions neither truncate nor reprice earlier
buckets. One line connects the observed buckets; buckets without measurements
have no points. Tooltips show the latest observation time and stored microUSD,
plus the empirical P10–P90 range when multiple accounts contribute.

The headline uses fully priced calibrations checked against the current subscription,
weekly window, linked accounts and price catalog. Repricing a measured interval
changes its current value, not its observation time or its historical point. Prefer
intervals wholly within 24 hours; expire at 72 hours from interval start or at reset,
whichever comes first. Without a valid calibration the headline is blank, even when
history is available. Cycle/plan changes, unexplained quota increases, and
completed drops without a paired usage measurement retire that ledger's current
estimate. Historical points stay unchanged. External usage and delayed quota
readings can bias the estimate.

The native report builds plan and model series before limiting the number of
choices, prioritizing plans and models with a current estimate. Detailed groups
retain their price revision and model/tier/context/reasoning mix (10% token-weight
bands), cache-input band (25%) and output-share band (10%). Calibration events are
not plotted. Older observations without explicit model IDs enter a model series
only when all recorded profiles name that model.

SQLite keeps anchors across restarts (up to 512 ledgers) and at most 50,000 history
rows/30 days. Existing maintenance and explicit usage-history clearing remove
these observations too. Permanent account-data deletion removes affected shared-ledger
estimates.
History stores scalar estimates and workload metadata, not credentials, prompts
or provider bodies. Collection and reports aggregate
through the WAL reader; anchor commits are fenced against history clears. Reports
return at most 32 newest workload groups, 32 model series and 32 plan/pricing
summaries. The chart after the speed charts refreshes on
capacity revision/range changes or local evidence expiry.
Selectors, range spread and observation details stay compact or in tooltips.

The Desktop Pool summary aggregates lifetime API-equivalent usage for its
current members, including each account's linked history once per account group.
Remaining value sums known estimates once per proven provider
ledger, not per linked connection and not API-source wallets; unknown identities
remain separate. Coverage counts independent ledgers; partial coverage is marked
as approximate. Actual per-connection usage is not discarded by deduplication.
Total payback divides the
usage of account groups with known purchase costs by the sum of those costs, never
averaging percentages or including API-source usage. Unknown remaining values,
zero total purchase cost, and wholly unpriced account usage stay unavailable.
Coverage details remain in tooltips. Usage-period filters do not change lifetime
account payback. Overview retains its four original counters and chart selection.

### Price provenance and service tiers

Source editors receive source-scoped resolved quotes and provenance from the
same query-time catalog and resolver as usage. A pool-wide model summary is
not a fallback for another source; it may describe a different member's quote.
Price provenance appears on hover or keyboard focus, not as row copy. Rows
show only editable prices and selectors with multiple available choices.
Manual fallback drafts stay separate from automatic placeholders, including
after reset. The editor shows USD per million tokens before the price rows.
The source tab shares tier and context selectors across a provider group with
matching tiers. A shared range uses each model's own thresholds and never adds
a price band to a flat model.
Price schedule choices require explicit rates or saved manual evidence, and
input-token price thresholds are scoped to the selected schedule. Neither a
maximum context window nor an inference speed capability creates a tariff.
Missing schedules are not offered as universal Flex/Priority/Ultrafast options.
Generic and explicitly windowed cache-write prices can coexist in one row;
provider grouping does not hide a quoted component.

Applied-tier classification is shared by request details, SQL groups, quota
windows and archive keys. An absent/default/standard tier retains the legacy
base estimate; an explicit unsupported tier is unpriced, never Standard.
Keep each normalized provider name in aggregates. No other tier supplies its input,
output or cache rate, including a zero rate. Same-tier context overlays preserve absent base fields
and apply explicit zeroes identically in the editor and the estimator.
Local migration 035 reclassifies retained tier evidence transactionally and
idempotently; old migration decoding stays fixed. Earlier archived aggregates
without their original tier retain their historical classification rather than
inventing recoverable evidence. Ordinary catalog-rate refreshes need no migration.

Cache-creation prices and cache retention are separate metadata. Preserve a
provider's explicit generic creation tariff independently of Messages-specific
window tariffs; do not label it with an assumed TTL or derive other rates using
fixed multipliers. Source adapters interpret their published field semantics.
The LiteLLM adapter recognizes the default 5-minute window for Anthropic
contracts. For OpenAI and Azure records with an explicit 12-hour creation
rate, the base creation rate is the 30-minute rate. A capability flag or
model name alone cannot assign a lifetime. Compatible catalog discovery
keeps untagged creation prices generic and accepts explicitly priced windows
separately. A read-price TTL map without a matching usage dimension is usable
only when all supplied rates agree; it never selects the cheapest window.
A missing or mixed TTL can use a generic tariff only when no different published
window tariff makes the rate ambiguous. Otherwise the affected tokens remain
unpriced. Rates, tiers and context bands refresh from catalog data without a
usage-schema migration; observing a TTL never establishes a missing price.
Provider usage is normalized before pricing: Messages input excludes its cache
read/write counters, while Gemini prompt input and Chat Completions prompt input
already include cache hits. DeepSeek's `prompt_cache_hit_tokens` is a read-counter
alias, not additional input or a cache write. Gemini thoughts join generated
output once. This request-token estimate does not measure separately billed
cache-storage token-time, hosted tools, grounding, or other non-token charges;
it is not a complete provider invoice.
Optional provider usage diagnostics retain reported web-search, web-fetch and
code-execution counters and bounded cache-creation TTL buckets. Explicit zero
and missing remain distinct; cumulative snapshots merge by maximum within an
attempt, not by adding SSE frames. Native observations survive conversion and
partial failures through the existing usage JSON. TTL buckets are subsets of
cache-write totals, not additional tokens or inferred charges; arbitrary tool
names, arguments and provider fields are excluded.
Responses `cache_write_tokens_details` retains reported 30-minute and 12-hour
buckets, including zero. Nonzero buckets establish written lifetimes instead
of treating the echoed request default as every prefix's lifetime; later frames
without usage cannot overwrite those lifetimes with the default. Missing
write totals remain unknown rather than being reconstructed from buckets.
Local migration 049 splits 30-minute and 12-hour writes out of unknown
rollup totals only for retained, already aggregated sends with a single
reported lifetime. Archived totals with no retained evidence stay unknown.
Migration 050 separates exact context boundaries for retained sends and
SVG subrequests. It never reclassifies an archived sum as one request.
Earlier strict schedules retain their original prices at every boundary.
Catalog lookup attempts retain their own provider counters; the next generation
starts a separate observation. These counters do not measure subscription quota.
Source contracts: [OpenAI pricing](https://developers.openai.com/api/docs/pricing),
[OpenAI prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching),
[GPT-6.1 Sol price schedules](https://developers.openai.com/api/docs/models/gpt-6.1-sol),
[Anthropic caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching),
[Gemini usage](https://ai.google.dev/api/generate-content#UsageMetadata),
[Gemini pricing](https://ai.google.dev/gemini-api/docs/pricing),
[DeepSeek usage](https://api-docs.deepseek.com/api/create-chat-completion), and
the [LiteLLM catalog](https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json).

### Context comparison

Debug context comparison uses bounded, salted in-memory fingerprints to compare
local request prefixes; cache hits come from provider usage. Native Responses,
SIWC and BPS Responses share this diagnostic path,
including the HTTP bridge for WebSocket clients; debug-off requests collect no
context fingerprints. BPS snapshots the actual dispatched body after catalog
preloads and attachment resolution, and refreshes it for each discovery send.
Completion compares the last dispatched prefix;
discovery usage remains separately recorded and does not complete the client
request's comparison baseline. Client cache controls and reasoning settings
remain unchanged; BPS diagnostics never add provider comparison/retention fields.
Serialization uses one reusable 8 KiB scratch buffer per capture, flushing at
each fingerprint boundary; salts, digests, exact byte budgets and item limits
are unchanged. This optimization remains debug-only, not provider cache storage.
In debug mode SIWC can request the provider's official prompt-cache comparison
against the last successful, non-overlapping response on the same local key,
client session/cache scope, account and model. This uses the existing bounded
in-memory comparison store; response IDs are never serialized into usage.
An explicit client comparison ID (including null) and cache mode/TTL are preserved.
Comparison is diagnostic only: it does not retrieve history, enable continuation,
change cache policy, add another inference, or authorize a retry. Provider
classifications and token counts are retained separately from local prefix
comparisons and observed usage; an unavailable comparison is not a cache miss.
On completed SIWC responses, `reasoningRemovals` separately summarizes observed
[`input_transformations`](https://developers.openai.com/api/docs/guides/reasoning#reasoning-item-removal-across-requests)
by fixed removal reason, without IDs, arbitrary labels or item bodies.
It counts at most 1,024 entries; `complete` describes scan coverage. No
observation is inferred when the provider omits the array.
For proven SIWC deltas, `socketCacheBaseline` records the exact physical parent's
valid terminal input/cache pair, age at planning, current suffix size and first
item kind, and whether either side was a lookup round. A supplied diagnostic
comparison ID is compared to that parent in memory; only the equality flag
leaves the socket. Prewarm, absent counters, full sends and unobserved parents
cannot supply this evidence. Parent counters never contribute to current usage.
`previousPrefixMismatchCount` records the parent's `prefix_mismatch` count only
for a complete, fully classified transformation array, including an empty one.
At catalog removal, `catalogWireChanges` compares the parent's root tools,
choice and parallel policy to the written frame after applying the tool ban,
while `catalogFrameRewrites` compares the current prepared controls to that
same frame. Neither measures provider reuse. On public deltas,
`socketPriorTurnOmissions` counts verified duplicate traces omitted from older
input (zero for an exact prefix); `outputTurnOmissions` counts them in replay
of the completed parent's output, including visible lookup items. Both refer
to the prefix excluded from the written suffix, not edits to that suffix.
Bounded debug snapshots also expose client/sent cache mode, TTL, prewarm and
key presence as allowlisted classifications, without key values. They distinguish
omitted controls from explicit settings and unknown values rather than inferring
model defaults. Content-block and function/custom-result cache markers are counted
with their last input-item position and TTL-override count; a bounded partial scan
is marked incomplete. Tool schemas and opaque state are not scanned as markers.
Native SIWC preserves explicit breakpoints (including per-block TTL), intentional
explicit-only requests with zero breakpoints, and appended configuration updates.
Relay does not insert markers, change TTL, or generate extra requests to raise
cache-hit counters. These controls do not prove cache eligibility or reuse.
Reference: https://developers.openai.com/api/docs/guides/prompt-caching
and https://developers.openai.com/api/docs/guides/prompt-caching/diagnostics
The manual `quality_probe` is opt-in, loopback-only, bounded, and separate
from background monitoring; see [operator steps](../CONTRIBUTING.md#manual-quality-observations).
