# Core and Desktop: request routing

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

Start with [route evidence](CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence). After dispatch, follow [response ownership and recovery](CONTINUATIONS.md).

[Pool and execution](#pool-and-execution) ·
[Account transport identity](#account-transport-identity) ·
[Native image operations](#native-image-operations) ·
[Cache keys and session affinity](#cache-keys-and-session-affinity) ·
[Weekly resets and automations](#weekly-resets-and-automations) ·
[Rotation and member selection](#rotation-and-member-selection) ·
[Admission and retry limits](#admission-and-retry-limits)

## Pool and execution

### Account transport identity

Each logical card has a deterministic transport-device profile derived from its
saved device profile key, not its local card UUID. On upgrade Desktop preserves
the previous key once: the first member of a legacy route group or the
standalone account's local account ID. Recreating the runtime or reauthenticating the
card preserves that profile; another card produces an independent installation
ID and a coordinated operating-system, Codex and browser profile. Methods
linked on the same card share that logical profile while keeping their own
separately authorized grants and browser storage. No host OS, architecture,
terminal, account credential or downstream installation ID is used as the
card's device identity.

After account selection, native Codex discovery, quota and execution set
`user-agent`, `version`, `originator` and `x-codex-installation-id` as one
profile. HTTP and WebSocket execution can use the validated client version
without inheriting the client's installation or user agent. ChatGPT Web
subscription/reset requests and Excel/BPS
headers use the same card's browser platform. Per-account HTTP clients retain
their separate connection pools. Windows retains WebView storage per saved
connection storage key, independently for each method; Linux and macOS use
ephemeral storage. Account transfer does
not export browser storage or the source installation profile: the
receiving local account ID determines its own profile, and the source profile
is cleaned only after confirmed commit.

This contract covers Relay-owned HTTP headers and browser storage. It does not
claim to reproduce the host's or another operating system's TLS/TCP fingerprint.

### Native image operations

`POST /v1/images/generations` and `/v1/images/edits` use the existing image
lane, key scope, credential authority and physical-send usage pipeline.
Desktop users first add the selected Codex connection to the pool for images;
this does not require launching the Codex application. Membership alone does
not enable text requests; the separate `codexTextModelsEnabled` opt-in does.
Native Codex accounts call their `/images/*` endpoints directly with the image
model; no text-model Responses tool request is inserted. Text-model inventory
or pricing changes do not choose an image model. The shared core publishes
`gpt-image-2.6-sunburst`, `gpt-image-2.6-flare`, `gpt-image-2.5-sunburst` and
`gpt-image-2.5-flare` for native Codex image participants. An omitted model defaults
to `gpt-image-2.6-sunburst`; an explicit selection is preserved. Catalog refresh
and Desktop snapshots use the same inventory, subject to existing pool/key rules.
The legacy `imageBaseModel`
setting remains import-compatible but has no effect on native image execution.
Native account requests carry a Relay-owned `x-codex-image-turn-id`, stable
through authorization recovery; API sources do not receive this account header.
Hosted Responses `image_generation` and native Images access are separate
capabilities. A native Images 403 is not retried as a text-model tool request.
Excel/BPS standalone Images are disabled by default: upstream availability is
not reliable. Shared-core catalog and final dispatch gates exclude even saved
image IDs; requests fail locally with HTTP 503 `image_generation_not_enabled`
and an upstream-unavailability explanation. Codex, API sources and BPS text are
unaffected. The implemented adapter can be restored by rebuilding with the
explicit `experimental-bps-images` Cargo feature (also forwarded by Desktop).
With that feature, Excel/BPS executes Images through its own Office endpoint,
using the selected Excel account, proxy and credential authority. Its Images
access is independent of the Responses model catalog. The advertised Excel
inventory includes `gpt-image-2` and the existing Sunburst/Flare IDs. Both Codex
and Excel accept explicitly requested, syntactically valid image IDs outside
that advertised inventory without rewriting the model. They retain key scope,
account model rules, hidden-model controls and authorization fences; API-key
sources remain restricted to their configured model routes. Catalog entries and
forwarding capability are not account entitlement evidence.
Excel generation uses JSON; uploaded and inline edits use multipart. Remote
image locators remain JSON and are never fetched by Relay. False/null `stream`
is omitted for Office; meaningful options, including an explicit streaming
request, retain their values and the provider decides whether to accept them.
Images do not inherit the BPS text first-progress timeout. Excel provider
refusals are returned without switching to Codex or another model. Usage flows
through the shared image accounting; missing quota or tariff evidence is not
invented. SIWC remains outside the native image executor paths. Published native image routes do
not prove account entitlement or available image quota. Relay excludes native
Codex Images when the reported plan is Free (including normalized aliases),
following provider access refusals on this route. The API rejects these requests
locally with HTTP 403 `image_generation_not_enabled`; this is not an account-auth
failure and does not disable text. Unknown plans are not treated as Free. Plan
updates reconcile the catalog and dispatch fence without restarting or enrolling
accounts. Desktop receives `poolEligible` and `imageGenerationRestriction`
from the backend: zero permitted models hides Add to pool, rejects membership
before mutation, and still allows removal of existing members.

JSON and multipart edits preserve image ordering, masks and markup overlays.
Prompts retain their exact whitespace in both formats; whitespace-only prompts
are rejected. Nullable `n` and `stream` use their omitted defaults. Invalid model
or response-format types are rejected rather than selecting a default model.
Edit image and mask references reject unsupported `file_id` values, including
references that also supply `image_url`; an account route never silently picks
one of two conflicting locators.
Multipart markup files become image-URL objects on native Codex routes; combining
markup and a mask is rejected before dispatch. API-source
multipart requests replace the public model alias without changing uploaded
bytes. GPT Image's legacy `response_format` is handled locally: nonstreaming
`url` results are data URLs, not hosted files. Streaming requires `b64_json`.
Existing nonempty image URLs from compatible API sources remain unchanged;
empty base64 fields neither hide nor replace those results.
Data-URL media types follow per-image output metadata, then envelope metadata,
then the requested format, with PNG as the omitted default. SVG and GIF retain
their media types; unknown formats use `application/octet-stream`, not PNG.
Native request fields, including `complexity`, remain unchanged; multipart GIF
`frame_count` and `frame_duration_ms` become JSON integers for account requests.
These wire-preservation rules do not grant SVG/GIF preview access or override
upstream format, model, edit, mask or streaming restrictions.
Decoded requests and buffered responses are limited to 128 MiB; a buffered SSE
event is limited to 64 MiB independently of network chunk boundaries. Multiple
valid events in one chunk do not consume one shared event allowance.
No new account generation timeout is imposed.

SSE partial images are forwarded as they arrive. The response body owns its
lease and finalization guard. Completion, missing output, invalid/truncated
streams, provider errors and client cancellation are distinct; accepted or
uncertain execution is never replayed. Already observed usage survives errors
and cancellation and is recorded once, not once per preview.
Error-status responses carrying image output or SVG authoring evidence also
stop retries, including the same-account token-refresh path after a 401. That
path inspects the bounded response before refreshing; malformed or interrupted
refusals do not authorize replay. Capability rejection is read only from the
structured error;
echoed request fields cannot disable an image route.
Native Codex edits normalize upstream `image_generation.*` events to
`image_edit.*` in both the JSON type and SSE event header. API-source event names
are not rewritten; image bytes and unrelated fields retain their meaning.

`imageUsage` stores text/image/cache token subsets and completed-image counts
on retained sends and in diagnostics. Output subsets come from
`output_tokens_details`, not an assumption that all output tokens are images.
`svgUsage` retains the author model and its separate token counters. Observed
rendering and authoring input/output/total counters are combined once in the
ordinary totals; a missing component stays unknown. Reasoning remains a subset
of output, never an extra charge. Repeated snapshots do not accumulate twice.
Rendering cache counts remain in `imageUsage.cachedInputTokens`. When SVG
authoring is present, whole-request cached input stays unknown because that
stage does not report cache coverage. Overview cache-hit percentages use paired
input/cache measurements from physical sends, weighted by their input tokens,
independently of logical request counts. Missing or inconsistent pairs are
excluded, not counted as uncached input. Chart tooltips show only the time and
observed cache-hit percentage.
Missing counters remain unknown. Image API equivalents use the catalog's separate
Standard text/image input, cached input and output rates. SVG authoring uses its
reported model's token schedule; reasoning is not added again. A token-priced
image output does not also incur a per-image estimate. Unsplit mixed-modality
cache, inconsistent counters and missing tariffs remain unpriced. An unknown
cache count does not invent a discount. These are API-equivalent estimates, not
actual subscription credit debits or evidence of consumption of the text quota.
Request details show the backend-calculated components and total response time
for images. Image observations contribute request counts, duration, tokens and
costs. The text timing aggregates use text requests.
The indexed image-usage flag is derived from the saved modality data on every
write and backfilled for retained history; aggregate timing reads stay covered
by the compact report index instead of scanning image JSON.
Known per-image costs stay visible even without token counts, including in
overview totals, request details and pool payback. Retained image observations
are revalued on upgrade. Price-independent modality rollups survive request
retention and catalog refresh; previously pruned modality detail cannot be
reconstructed. Account deletion and explicit usage clearing remove these rollups.

The public wire reference is OpenAI's image-generation guide:
<https://developers.openai.com/api/docs/guides/image-generation>.
Generation fields and formats follow
<https://developers.openai.com/api/reference/resources/images/methods/generate>.
Native OAuth routing is observed, not an official account API guarantee:
CLIProxyAPI `e96d4c4818851cf0e96d27b2bc8b67379e449d9e`,
`internal/runtime/executor/codex_openai_images.go`, Sub2API
`0e8e97aa23afd8e88a61ea64a84a8fb84f1bfdc6`,
`backend/internal/service/openai_images_direct.go`, and codex-proxy-rs
`0f5bf03e13a43b34c43b9e3a6dee935ad43f6d2b`,
`backend/crates/providers/openai/src/transport/endpoints.rs`.
OpenAI Codex `ee344ca9458351a6ea102795fa73110ad3ede5dc`,
`codex-rs/codex-api/src/endpoint/images.rs`, also implements direct image endpoints.
Synthetic tests do not establish entitlement or charges on a real account.

### Cache keys and session affinity

Explicit cache keys remain stronger than session hints. Nonblank provider keys
are opaque: leading/trailing bytes remain distinct in local affinity, matching
the unchanged upstream value. Whitespace-only values cannot create a binding.
Observed Claude Code
child/parent metadata can share soft parent affinity while keeping each child's
context separate. Without an explicit key or session, HTTP and client WebSocket
requests may derive a caller-scoped hint from the exact initial instructions and
opening user turn. This bounded (64 KiB), process-salted hint requires at least
32 bytes of user text and uses the existing model-scoped scheduler bindings.
It stores no prompts, creates no provider cache key, and grants no continuation
ownership. Arbitrary compacted tails without the opening turn are not inferred
to be the same conversation; stable client/root hints remain necessary there.

### Weekly resets and automations

Automatic weekly reset redemption defaults to a separate reserve policy. It never
deprioritizes an account merely for owning a reset. Desktop consults a read-only
projection of ordinary quota on compatible account routes; missing/stale quota
is unknown, busy capacity still preserves the reserve, and paid-credit/API
fallback is not ordinary subscription capacity. Reserve redemption requires a
current enabled rule and a fresh `0%` observation of the same account's
seven-day secondary window with a future reset date.
The existing quota cadence bounds expiry urgency and the natural-reset waiting
window. Fresh reset inventory is checked before POST. Malformed entries or
conflicting reported counts leave the balance unknown. The optional usage
summary cannot authorize redemption or invalidate otherwise valid quota windows.
A reset expiring before the next check can restore an exhausted week, unless
natural recovery comes first. Desktop manual redemption remains explicit and
preserves an earlier automatic marker for the same cycle.
Fresh paid-subscription expiry can also release this reserve when the entitlement
ends within a weekly window and before natural weekly recovery. The account must
still have an enabled matching rule and freshly confirmed weekly exhaustion;
inventory verification, credential fences and ambiguous-redemption protection
remain unchanged. A reset count is never treated as spendable quota in advance.
An explicitly linked native quota reader can serve the selected pool connection
without joining the pool itself. One usable native reader is elected per linked
group, preferring the selected native connection. Rules may target that reader
or the selected member. Both registrations and current pool selection are checked
before redemption; linked attempt history survives connection switching.
Generation-route degradation alone does not disqualify an authenticated reader
or selected member from weekly reset checks or reset-budget projection. Other
health failures, reauthentication, recovery, disabling and draining still block
automatic redemption. Generation wakes retain their own health requirements.

Editing, disabling or removing a Desktop rule saves its change and cancels
its unfinished wakes in one commit. Weekly reset fingerprints are preserved.
A countdown wake retries only after a transient refusal that Relay proves
occurred before dispatch, and honors `Retry-After`. An unconfirmed result or
interrupted claim keeps the same cycle protected after restart.

Weekly rules can instead opt into a remaining-quota threshold, stored as integer
basis points from 0 to 10,000. Existing rules and new forms leave this mode off.
Blank or 0 means exhausted only; 100% never redeems a completely full window.
It uses the same seven-day window evidence as the reserve. A short window or an
unknown duration cannot trigger either mode.
Threshold mode is independent of other accounts' ordinary capacity. Both modes
reuse the credential fences, fresh reset inventory and redemption coordinator.
Threshold dispatches persist an unresolved marker before POST. In Desktop and
Hosted, a fresh weekly `100%` reading on the original reader resolves the marker
even before a new reset date is reported. If that reading was missed, a fresh
reading on the same reader can resolve the fence once it proves a running
seven-day window that started at or after the original deadline. Elapsed time
or an overlapping window is not enough. Dispatch still requires a future reset
date. An ambiguous POST triggers one quota verification, not another POST.
Desktop records the rules that matched at dispatch; recovery at or after the
original deadline does not confirm that attempt in history.
Until recovery or a new week is observed, the linked ledger remains fenced across
restarts. Both reset modes reject expired or forbidden subscriptions and elapsed
subscription deadlines. A confirmed threshold reset is not repeated before
the originally observed weekly deadline, including after rule edits or drifting
relative reset values. The private consume endpoint chooses the redeemed credit;
Relay does not invent a client-side credit-selection contract.

Image-generation/edit response headers never update the Codex text-quota ledger.
Account model manifests are scoped to the authorization incarnation, subscription
plan and inventory revision that produced them. Late or stale manifests cannot
restore metadata from replaced credentials or a previous entitlement state.
Reauthentication retains operator settings and last-known quota before probing,
but its final settings merge preserves the new grant's quota result.

Request transport diagnostics keep observed upstream HTTP status separate from
the logical result status and, for returned HTTP streams, the constructed client
response status. These are not delivery acknowledgements. Connection failures
come from transport evidence, upstream failures from saved response evidence,
and local failures from their owning processing boundary. Missing evidence stays
unknown; status codes and free-form error text alone do not establish origin.

One redemption coordinator covers manual and automatic sends through the
post-reset quota verification. Persisted per-cycle fingerprints prevent a second
automatic redemption while a consumed reset's weekly recovery is unconfirmed,
including after restart. The cycle is recorded before POST; transport failures
and ambiguous server outcomes retain that fence, while definitive client
rejections release it. After a proven 401, Relay renews authorization and checks
inventory and eligibility again before retrying with the same request ID.
Repeated zero readings, including passive headers, keep their exhaustion
fingerprint. A newer, nonoverlapping window can establish fresh exhaustion even
when Relay did not observe the recovery in between.
Quota exhaustion edges dirty other deferred weekly
checks through the existing refresh service; they do not introduce polling or
repeat a generation. Auth/config fences and rule eligibility are rechecked at
the action boundary. The provider owns actual restoration and reset dates.

### Rotation and member selection

Follow [eligibility and reservations](#reservations-and-quota-evidence) →
[supply restrictions](#account-and-api-supply) →
[ranking](#automatic-ranking-and-load) →
[dispatch and recovery](#admission-and-retry-limits).
For the visible list instead, see [card order](#available-capacity-and-card-order)
and [saved order](#saved-order-and-rotation-policies).

Automatic and Expiring first selection filter compatible, enabled, available
members through the same admission and cache-affinity policy. Expiring first
(`subscription_expiry`, capability `rotation_subscription_expiry`) ranks independent
work by the exact earliest fresh subscription deadline rather than a three-day
band. Unknown, stale or expired dates provide no priority; absent usable dates,
normal adaptive selection applies. Existing response ownership and warm-chat
retention remain unchanged. Both modes expose the backend's displayed member
order and preserve saved request shares and concurrency limits.

#### Per-connection spend caps

Desktop stores optional spend caps per sign-in connection for the standard
5-hour and 7-day quota windows. Storage accepts 10-basis-point increments; the
Desktop slider edits the **remaining reserve** in whole percentages. It shows
100% minus the stored spend cap, without rewriting existing settings. A 33%
reserve saves a 67% spend cap; a 0% reserve removes it. The card distinguishes
a reached reserve from a wait for fresh evidence using the confirmed source
and window. Wheel edits require both focus and a settled hover; hover alone
scrolls the page. The reset countdown and reserve share a caption.
Window duration, not slot order, identifies the counter. If selected SIWC has
no own quota, its cap uses fresh per-window observations from the same linked
Excel/BPS or Codex connection shown on the card. The cap stays on SIWC, not on
that reader. Linked observations never replace quota reported by SIWC itself.
A reached cap or missing fresh evidence blocks admission and physical dispatch;
provider credits and reset deadlines do not bypass it. Within the last percentage
point before a configured cap, only one request may run on the physical member.
After a send that may have executed, the limiting window needs an observation
newer than the send before another turn. A proven non-send does not spend the
observation. This bounds concurrency, not the cost of one response. Editing the cap neither
interrupts dispatched requests nor changes continuation ownership.

#### Reservations and quota evidence

See [admission](../../crates/relay-core/src/scheduler/rotation/engine/admission.rs),
[lease lifecycle](../../crates/relay-core/src/scheduler/rotation/engine/lifecycle.rs)
and [admission tests](../../crates/relay-core/src/scheduler/rotation/engine/admission/tests.rs).

Preview, diagnostic replay and reservation use the same deterministic plan.
A reservation consumes capacity and provisionally advances independent turns.
The dispatch permit commits the turn without changing its score. Weighted
selection bounds the live score, not each partial confirmation. Only the last
outstanding turn closes the batch, using the newest committed turn's limit
regardless of confirmation order. A pre-dispatch rejection or cancellation
returns only that reservation's share, without rewinding parallel work or a
newer route policy. A cancelled or uncertain send retains its committed turn.
Eligibility checks key scope, operation, protocol, model, authorization,
membership, quota, provider waits, circuit and concurrency. Protocol aliases
share one physical vote and workload. A hard owner can never be replaced by
ranking. Dispatch rechecks authority; an old preview is not permission.
An unknown plan gives no priority. In Automatic, any admitted member without
a fresh direct or verified linked reading or a usable provider ledger keeps
its base share. Missing data is neither zero nor a full allowance. The presence
of a reading alone never breaks a tie, regardless of sign-in method. A fresh
zero in either standard window blocks ordinary quota even if the other reading
is stale. Only fresh zeros set the retry hint: use the latest of their resets,
or no estimate if any is unknown. A positive combined balance requires fresh
readings for all reported remainders. Explicit limits, independent provider credits, spend caps and
supply consent still apply.

#### Account and API supply

Desktop exposes an independent `rotation_supply` capability. In `mixed`,
Desktop opts into automatic ranking of matching accounts and API sources
together for each new request. A metered API can win even with account quota
remaining. Reserving an account pins the request to account supply before
the first send. Losing the reservation, removing that account, recovery and
protocol changes cannot authorize a paid retry. Hosts without this opt-in
retain account-first automatic admission whenever a configured account matches.
A conflicting opaque owner fails closed. Ordered strategies and
Expiring first retain mixed inventory. `accounts_only` and `api_only` restrict the source kind.
`quota_fallback` needs at least one matching account and fresh proof of
exhaustion for **every** matching account before allowing API sources.
Check before narrowing by attempts, load or cache and again before sending.
No matching account, missing evidence, a manual cap, a busy slot, a timeout
or a rate limit alone cannot authorize a purchase. Hosted keeps its own
server-side supply consent, pricing, hold and physical-claim authority.

When an account host publishes a prepared inventory revision it keeps one
scheduler, queue and continuation store. An old waiter retains its memory
charge until it exits, but no longer competes for turns. A prior reservation
may start only if its grant and permissions still match. Already dispatched
work releases its original physical slot; a late result cannot bind a
continuation or change the health of a replacement grant.

#### Automatic ranking and load

Automatic compares eligible, distinct members by stability, normalized work,
resource evidence and weighted turns. A due recovery trial cannot evict a ready
warm route. A pending SIWC internal-close trial also yields to ordinary cold
routes within the same price tier. One isolated generic transient is below the
soft health switch margin.
Hosted automatic metered selection restricts compatible requests to configured
account supply before narrowing to the lowest verified whole-request estimate;
a warm hint, latency or transient feedback cannot buy
a premium. Only measured, matching cache reads can reduce the estimate used
for ordering. This does not change a bound, price, hold or settlement.

Active work is a relative estimate from input size, output limit and reasoning,
not a token count or a bill. Under pressure the comparison includes the new
request's extra work above one ordinary turn, after measured owner reads.
In Automatic, a text lease also carries a duration estimate for its candidate,
route, reasoning level and work-size band. Use the lower median of the last
eight successful observations within ten minutes: add one, two or three units
at 15, 45 or 90 seconds. This only affects active work. On every 128th turn
with competing candidates and active predictions, compare the same decision
without the additional units. The comparison does not reserve or send.
Idle members keep their normal shares. Work is charged once per physical lease and
released even on cancellation. Auto starts with a window of four; repeated
concurrent pressure can lower it, sustained success at saturation raises it
gradually. A manual ceiling never seeds Auto: after clearing it, only recent
observations or the starting window apply. The client family alone sets
neither slots nor RPM. Desktop uses
the physical window for admission and Hosted publishes it for account claims.
Runtime capacity, explicit connector limits and quota guards still apply.
Existing claims drain after a reduction.
Completed warm and owner-bound text turns contribute to a bounded physical
work counter that halves each minute. In Automatic, independent unpriced text
turns can give less occupied peers up to three times their normal share. This
does not move warm chats, spend their independent turns or authorize a purchase.
A warm connection has one unit of load tolerance, two with a recent measured
prefix hit. Desktop read evidence is local to the binding, expires in five minutes
and is not restored from disk. Only a large request with such evidence can
briefly wait for a busy owner before using a ready spare (at most 25 ms).
It holds no dispatch slot, and existing queue pressure skips this optimization.

For unpriced Automatic text, after the failure check and before latency or
load, `cold_quota_reserve` defers cold routes with at most 1% usable quota
if a remaining peer has a fresh reading above 1%. This uses the tighter
applicable window. Recompute on each selection, including retries: a missing
or stale reading cannot justify deferral. This is not an admission block.
Owners, warm preferences and warm backups keep their existing rules.
With only cold traffic, a weekly reset that requires 0% may become eligible
later. Reset inventory cannot override the reserve.

With no pacing evidence, independent work uses a five-percentage-point
band around the best fresh positive quota. The primary warm preferred
member stays eligible regardless of that gap while its fresh remaining quota is
above 10%. At or below 10%, every eligible quota-only replacement must have
at least ten percentage points more remaining quota, not merely share the
five-point band of a stronger contender. Successful spillovers use
the same rule before moving durable prompt affinity. A linked estimate
uses a 2% low-water mark instead of 10%, with the same ten-point replacement
margin. A missing or expired estimate preserves warm affinity. While the
primary owner is quota- or rate-limited, the same margin applies to each
replacement of a warm backup using a linked estimate. A fresh linked BPS exhaustion defers
admission; a Codex estimate only ranks members. Other warm alternatives
use the five-point band. Fresh provider credits are the fallback. Local wallet
prices do not rank members. Latency affects
selection only with at least 20 measured successful physical attempts for the
same candidate and route in the previous ten minutes. Missing, insufficient,
future-dated or stale latency evidence leaves the member eligible. On initial
unpriced Automatic text selections without a response owner, first-output
latency alone cannot displace a route with a recent measured cache read for
this prompt binding. A qualifying read covers at least 4,096 cached tokens
and 75% of the input, never more than the input. It must be less than five
minutes old and belong to the exact route, not a protocol alias. This applies
to the primary and to each measured alternative. Other candidates still face
the usual exclusive 125% first-output cutoff. A cache read never overrides
failures, recovery, ownership, load or resource checks.
Soft affinity can yield to a better eligible member;
opaque response ownership cannot.
For independent work Automatic adjusts request shares by 1–8× rather than
excluding later expiry groups. Each fresh 5-hour or weekly window compares
remaining usable fraction after operator reserve with time left to reset.
Two comparable observations at least a minute apart in the same cycle can
adjust the pace. Faster refreshes accumulate toward a full minute per window;
refills and resets discard the trend. A linked estimate uses only its own verified reader's
windows; changing readers discards the previous trend. The tighter window
wins; a tight window also prevents an
expiry boost. Fresh active subscription dates and positive quota can increase
the share at a weekly-allowance horizon. When reset pressure saturates both
shares, expiry urgency breaks equal turn scores without overriding the next
member's earned share. A three-day band in an old diagnostic
is not a selection gate. Reset counts contribute only with an enabled matching weekly rule
and a fresh complete provider ledger. Disabling/deleting the rule immediately
removes that contribution without changing the routing mode. Reset inventory
is neither dispatch capacity nor permission to redeem early. Expiry may be
inherited through the existing verified linked quota reference when the selected
connection lacks a valid date, subject to plan compatibility and reference
freshness; persisted entitlement metadata is unchanged. This heuristic does not
forecast demand or guarantee consumption of every saved reset. If all warm
routes fail the load, resource or health policy, their cold replacement uses
the same comparison as independent work. Availability,
load and health exclusions cannot be undone by an earlier deadline; diagnostics
retain the effective rejection gate. Subscription updates replace this soft evidence
without a restart; removal clears it. Deadline freshness uses the connection's
subscription refresh interval, independently of OAuth expiry and quota headers.
An inherited Desktop Excel date can influence this soft preference for up to
six hours, but only while the linked quota reference remains fresh.

#### Latency observations and cache affinity

Routing diagnostics also capture first-output latency for the selected
candidate, model, operation and requested reasoning level before the request.
Max, Ultra and Persistent are separate; missing and unrecognized levels are
bounded classes. Classes do not split physical capacity, failure scores,
cooldowns or ownership. Each class's bounded in-memory window retains at
most 64 successful physical attempts from the previous ten minutes; missing
measurements have a separate count. Nearest-rank P50/P90/P95 require 20 measured
attempts. Unknown, insufficient and expired samples stay distinct, and freshness
is relative to the saved selection time. Selection uses the same measurement
readiness threshold with its existing EWMA, not the diagnostic quantiles. The
bounded readiness check allocates no snapshot or sorted sample vector. Evidence
resets with route replacement/removal, including selection EWMA and failure
scores; priority-only edits retain it. Model replacement drops only that route's
old rate-limit observation, preserving global and unchanged-route limits.
A measured latency observation starts a
new EWMA when its predecessor is stale or future-dated, rather than carrying an
old penalty into a fresh measurement window.
HTTP SSE diagnostics additionally record the first nonempty decoded body read,
first complete parsed SSE JSON and first meaningful upstream output during
bootstrap, before conversion or tool buffering. These are dispatch-relative
offsets, not additive CPU durations or client receipt times. Heartbeats,
metadata-only events and output are separate observations. A preserved
non-identity Content-Encoding leaves the decoded-body boundary unknown; no raw
pre-decompression or network-arrival boundary is invented. JSON, native
WebSocket and old records do not acquire synthetic HTTP SSE phases. Known
observations survive bootstrap failure without changing retry certainty.
HTTP SSE observations also separate the first nonempty upstream text delta,
first native function/custom call activity, and first complete native tool item.
Native item completion requires a done item with its IDs and string arguments/input;
it is not validated client-call readiness or evidence that a whole batch is complete.
Terminal snapshots do not invent these boundaries. Internal discovery generations
reset them, old records leave them absent, and no tool content is retained.
With diagnostics enabled, HTTP SSE and native WebSocket responses also retain
the first typed reasoning item/part or nonempty reasoning delta separately from
TTFT and first output. Empty reasoning structures establish activity, not visible
text, completion or retry eligibility. Missing observations remain absent; each
WebSocket turn and internal catalog generation owns its own observation.
Successful streaming/account HTTP responses with missing or mislabeled SSE MIME
types use a bounded 512-byte prefix probe. Recognition stops at an SSE field;
consumed chunks, response metadata, JSON bodies and body errors are preserved.
The existing BPS progress guard also covers probing. Undecoded encodings are not
sniffed, and structured-output validation retains its intentional buffering.
Proxy checks retain their existing HTTPS-only elapsed time and expose separate
queue, response-header/body offsets and full-check time (including optional
location/address work). Header time includes client setup, the shared HTTP gate
and upstream wait; it is not a standalone DNS/TCP/TLS measurement. No additional
provider requests or inference probes are introduced for these diagnostics.
Soft prompt affinity follows the admitted native route of its physical member
when protocol aliases are deduplicated. It cannot restore an excluded member
or move an opaque continuation to another route.
A WebSocket-to-HTTP handoff retains the original request's affinity hint;
materialized history does not create a new hint. The handoff and routed
compaction pass the parsed body to the Responses executor, which still
checks key permissions and continuation ownership.
After a successful automatic resource rebalance, the durable prompt-cache
binding follows the warmed member when its fresh quota or credit evidence has
the same material lead required by admission. Temporary load spillover and
small resource differences leave the owner unchanged. Each lease captures the
prompt-binding revision at admission; a late completion cannot replace a newer
owner, even if resources changed again while it was running. Completion on the
current owner can still refresh its expiry. This fence affects affinity writes,
not dispatch eligibility or mandatory opaque-response ownership. A late successful
spillover may still become a volatile warm alternative without replacing the
newer owner or extending its expiry.
Prompt binding writes, invalidations, and lazy restores are ordered per opaque
key across runtime replacements without holding the scheduler lock during
storage I/O. Late refreshes cannot shorten a newer expiry, lazy restoration
cannot replace a live owner, and retired runtimes cannot change prompt bindings.
Cache-write rejection can clear only the failing registration's prompt binding
at the revision seen at admission. A late rejection cannot erase a newer binding,
even if it names the same candidate.
Successful load spillovers also retain up to four volatile alternative-member
hints per prompt binding, ordered by their last successful observation. For the
same millisecond, the most recently recorded success wins. If the
primary owner is outside the admitted group, Automatic prefers a previously
successful alternative within that same load/resource/health group before
weighted rotation. When cache priority applies, measured alternatives precede
unmeasured hints, newest first within each group. Quota protection uses the
same order. Alternatives receive no extra load margin, do not replace
the durable owner, and cannot override explicit routing or opaque ownership.
Hints use the binding TTL without extending the primary owner's expiry; owner
replacement/expiry, candidate removal and candidate-scoped cache rejection clear
the corresponding hints. `cacheAffinity.warmAlternatives` counts alternatives
projected for this request. `readyWarmAlternatives` excludes unavailable and
recovery-only candidates before soft ranking. Hints contain candidate IDs,
expiry times and optional bounded read units with observation times. Reads
expire after five minutes and require the binding revision seen at admission.
Neither hints nor reads are restored from durable storage. These hints
guide route reuse. Cache usage remains provider-reported, including zero-cache
sends after a switch.

Requests with a prompt-affinity key also retain bounded `cacheAffinity` admission
evidence in routing diagnostics and the support export.
It distinguishes the preferred member, a previously used alternative, and another
selection, and records the actual availability/load/resource/health exclusion stage.
For a health exclusion, `healthFilter` identifies the first cut that removed
the preferred member: `failure_score` or `first_output_latency`. It is not
the final ranking reason. Older health observations can lack this detail.
`latencyOverride` records bounded read units and the best and preferred latency
only when a measured read prevents the ordinary latency cutoff from excluding
the primary. On eligible initial selections with alternatives, `warmRanking`
counts measured alternatives, latency exceptions (`latencyOverrides`) and
removals by failure, latency, load and resources. A latency exception is not
a final choice or a provider hit. Older records used a bounded allowance
(`latencyMargin` and `passedWithMargin`); missing override evidence is unknown.
Fresh quota and credit observations, physical in-flight/capacity counts and the
applicable switch margins and primary warm-quota low-water threshold are captured
before reservation. Hard response ownership omits the soft low-water threshold;
portable handoff evaluates it in the owner-yield probe before reservation.
Missing or stale evidence
stays null. Candidate IDs, cache keys, prompts and credentials are not included.
This is a read-only explanation of the existing policy, not provider cache-miss
diagnostics; old rows without the optional field remain supported.

Automatic response-owner yield probes the same cache-aware admission policy with
the current physical owner preferred within the bounded load margin. Load,
fresh quota, independent credit evidence,
and soft health therefore cannot disagree with ordinary request selection.
A recovery trial or another protocol alias is not a reason to move ownership.
The executor must still materialize reusable history before clearing an opaque
binding; active generations and unknown execution are never moved or replayed.

#### Available capacity and card order

Runtime snapshots publish `resourceHeadroom` from the same quota and credit
freshness checks used by admission. Desktop cards use this evidence for routing
capacity. A provider ledger must explicitly be usable; its reported balance
alone is not spendable capacity. Credit fallback requires a fresh
positive balance or confirmed unlimited credits at admission and at each wire
dispatch, including on a retained lease. A missing, expired or future-dated
observation cannot spend a dispatch attempt. Snapshots also publish `selectionRank`:
a read-only fallback preference, excluding all aliases of each preceding physical
member through the same selector. Ranking stops where text model/protocol routes
disagree or lack a candidate; it never reserves work or advances rotation.
The preview synchronizes its private scheduler clone once and prepares physical
members lazily per model/protocol. It batches only stable turns; changing resource
comparisons, recovery or a tighter credit bound require re-evaluation. Status-only
reads, including Hosted supply renewals, skip ranking. Live dispatch still
synchronizes at admission; no decision is cached across snapshots or requests.
Cards show members with active requests first, then follow this common preference
left-to-right, then down, ahead of waiting, unavailable and disabled/draining
members. Card contents retain their normal text direction. Only members with
active requests get a subtle card outline, without an activity badge; next
candidates remain neutral. The backend publishes the complete kind-qualified
card order in `poolRotation.memberOrder`; the frontend maps it to inventory
without sorting by quota, subscription, status or activity. Snapshots and
activity events carry the same physical `memberKey`; route IDs are opaque.
For ambiguous ready routes the backend uses resource pace in Automatic and
the exact deadline in Expiring first, without predicting the next request.
`poolRotation.recoveryOrder` ranks timed waits by the first projected recovery
among permitted routes. All blocking deadlines on a route must pass. For linked
BPS exhaustion, use the latest known reset of its exhausted windows, not the
freshness deadline that schedules re-evaluation. A reported limit without a
known exhausted window has no recovery forecast. Untimed waits follow timed waits.
Elapsed forecasts never mark a member ready. Recovery order does not change saved
routing or admission.
Quota waits, retry cooldowns and occupied capacity keep
distinct labels, including saved API-source cards. A quota wait does not require
a known retry deadline; occupied capacity alone is not an unavailable source.
Pool error counts include unavailable members even without a recorded error code,
but do not count capacity waits as errors. Bare unavailable telemetry alone does not override a healthy
inventory status. New activity invalidates ranks and queues a coalesced lightweight
scheduler refresh; periodic polling remains the fallback. This lightweight response
includes permitted image routes in availability, while selection ranks remain a
text-route preview. An image-only member is not unavailable merely because it has
no text route. An occupied image lane remains operationally in rotation with
`capacityWait`, not unavailable; it still cannot admit another image until release.
Configuration, authentication and quota blocks keep precedence over activity.
Activity revisions are captured under the scheduler lock with the
projected counts, before preview work, so an older snapshot cannot acknowledge
and discard a newer admission or release event. Empty routing reads carry no
activity revision and cannot acknowledge an event. Desktop projects this
activity once for both Pool and Connections. An event for a known pool member
can show work before its route appears, without granting readiness. The response
contains both runtime candidates and the backend card projection, reusing compact
inventory metadata from the last full snapshot instead of rereading credentials,
catalogs or usage ledgers. Inventory revisions prevent an older response from
replacing a newer projection. Active highlighting is
independent of readiness, so draining requests remain visible until released.
The same lightweight projection publishes kind-qualified `memberStatuses` for
cards and ordering. Live admission can recover a transient runtime block, but
never a saved auth, credential, proxy, recovery, quota or operator block. The
frontend applies those statuses rather than inferring readiness from activity.
Display previews never persist live routing projections or their process-local
revisions. The first native snapshot replaces legacy cached revisions regardless
of their magnitude; only live responses participate in freshness comparisons.
Routing previews exclude globally disabled models without hiding their in-flight
work. Visible runtime pages also force a full snapshot once per minute as a
bounded fallback for missed state notifications; hidden or unrelated pages do not.
The Pool toolbar shows observed activity and the last used route, not a next candidate.
Route-specific retry details stay in status-icon hints. Actual selection depends
on the request's model, protocol, affinity and current load.

Pool card selection is separate from the member editor and uses kind-qualified
identities. Select-all and selected count share the existing toolbar with bulk
refresh, enable/disable and confirmed removal. Mutations use the existing local
commands; membership removal never deletes stored accounts, sources or secrets.
Refresh validates selected pool members in Desktop and uses the same linked
reader fallback as a card refresh. Displayed quota does not choose the reader.
Partial failures refresh persisted state and retain selection for retry;
removed or replaced routes are pruned from selection.

#### Saved order and rotation policies

Round-robin mode follows saved member order, skips unavailable/full members,
and wraps. Its cursor and equal-priority tie-break use physical member identity,
so changing protocol aliases cannot repeat or skip that member's turn.
Interleaved requests with disjoint access scopes resume after the last member
served in their scope. Turn history is bounded by configured physical members per route.
Equal cycling ignores saved weights and soft affinity. Optional
weighted cycling uses physical-member request shares; shares are not token or
spending targets. Equal-credit ties use saved order, not protocol-alias IDs.
For scoring, credit or debt counts for at most 32 rounds of the competing group. Only
members competing for a reservation advance; a forced turn leaves all balances
unchanged. Retaining a warm session does not consume an independent turn
or accrue debt for another member. Weight, model-route and removal edits reset only
affected scheduling routes; edits to another model cannot erase accrued shares
for an unchanged route. Pool/weight changes use the current bound; equal
round-robin, hard ownership and recovery admission retain their own rules.
Failover selects the first ready member in saved priority order, without cycling.
A due lower-priority recovery route does not displace a healthy primary; a due
primary recovery still follows the bounded recovery admission policy.
If another route holds the last recovery permit, a request needing a trial waits
for its release in the capacity queue; healthy routes remain available. A busy
text or image lane cannot signal an immediate retry before physical release.
A member limit covers all its protocol routes. Blank concurrency selects Auto;
a positive value (up to 1024) is a ceiling, not guaranteed capacity. Optional
`requestsPerMinute` (0–1,000,000, absent means zero) adds a rolling 60-second
limit independent of concurrent work. The strictest nonzero member or behavior
limit wins across aliases. Zero removes only the owner's extra limit, never
quota checks, retry waits or overload protection. The `rotation_rpm` capability
enables the control. Runtime rows distinguish active requests from the current
physical target and identify minute, provider, runtime or member pressure.
`poolRotation.queuedRequests` samples the whole admission queue, including
recovery waits, not a particular member. It is omitted when the runtime is
stopped or the queue lock is busy. It does not change the inventory revision.
Policy saves are serialized and identity-checked.
The `rotation_edits` capability enables typed mode, preset, move and member-control
intents on the existing routing command. Rust applies and validates each batch
against the expected policy and current membership. The frontend queues input,
retries bounded conflicts and displays acknowledged policy and member order; it never
constructs the replacement policy. Rotation-only edits preserve retry and speed
settings changed concurrently by another control. The rotation dialog presents
strategies in a left sidebar and member controls alongside it, without preset
controls. Narrow windows place strategies above the list. The leading icon segment
shows backend status, with its label available to assistive technology and in a
tooltip; numeric controls and reorder buttons share the member row surface.

Rotation policy version three is advertised as `rotation_v3`. Known version-one
and version-two policies upgrade without changing inventory, member order,
weights, concurrency limits, or their equal-cycling semantics. Stored `in_order`
is read as `round_robin` and normalized on startup; `weighted_round_robin` explicitly opts
into shares, and `failover` explicitly opts into primary/reserve behavior.
Unknown versions and invalid legacy pairs are rejected, not normalized.
Direct local updates stay version-exact. Retired server compatibility is not retained.

Backend preset intents restore equal request shares and no extra member concurrency limits.
Strategy-only changes preserve those controls. Recommended and even-distribution
preserve member order. Accounts-first places accounts before API sources while
preserving relative order inside each group; its API reserve may spend balance.
Presets rebase onto current membership and never restore a removed member.
Policy-only updates retain active leases, continuation owners, resource evidence,
and cooldowns. No application or gateway restart is required.
Removing and re-adding a route ID, or assigning it to another physical member,
starts a new registration. The scheduler drops the old conversation bindings and
cannot use the replacement for an owner-only retry. Settings changes and model
refreshes cannot re-enroll a removed member while its active work drains.
Old leases release only their own capacity; their outcomes do not change the
new member's health, latency or recovery credits.
Concurrent successful attempts each contribute latency observations and ordinary
recovery-credit progress while only other successes have intervened. They do not
reopen an already closed incident. An intervening failure or recovery abort fences
old successes even after recovery; late failures cannot join a newer incident.
Each accepted wire dispatch captures the current circuit epoch and incident,
including dispatches on retained transport leases. A peer success between
reservation and sending cannot cause that new attempt's failure or cooldown
to be discarded as an older incident. Rejected dispatches retain their fences.

The renderer and IPC use only version-three policies; the native store owns
old-policy migration. Unsupported runtime versions remain non-editable.
Runtime strategies use explicit names: Automatic, SubscriptionExpiry, RoundRobin,
WeightedRoundRobin, and Failover. `in_order` exists only as an input alias,
not a separate runtime mode. Round-robin cursors
survive member changes while their route remains configured; removing the last
route discards its cursor, including during model-inventory replacement.

### Admission and retry limits

Admission queues, waits, and generation attempts are bounded. Local waiting
retains at most 1,024 requests and 512 MiB of estimated input and work copies,
with 256 requests and 128 MiB per principal. Immediate dispatch does not spend
a wait charge. Cancellation releases that charge synchronously. Capacity waits
rotate by authenticated key, using the oldest compatible request for each key.
An eligible capacity waiter can also wake when another allowed route's cooldown
expires. Queue eligibility and that deadline come from the same route observation;
the next admission pass rechecks current availability.
A routine slot release wakes the capacity coordinator; recovery waits still
receive availability events. One logical request owns its dispatch, transport,
auth-repair, retry, and irreversible-send budgets across HTTP, SSE, WebSocket,
and account paths. Retries require:

- a proven not-sent outcome or pre-execution rejection;
- repeatable input and valid continuation ownership;
- remaining request budget and no client-visible response bytes;
- provider Retry-After/reset deadlines respected without shortening them.

Desktop and the Hosted account bridge additionally preserve OAuth request
ownership: one logical request starts with one dispatch. In automatic mode only,
a structured SIWC subscription-quota refusal proven to precede execution unlocks
one further text Responses dispatch to another eligible SIWC account, up to the
original configured limit. With route recovery enabled, all Desktop text
protocols can use this SIWC-only handoff. A native account's structured
`usage_limit_reached` refusal before execution can likewise unlock a further
account-only attempt when waiting is enabled. This never opens a paid API.
Other 429s, ambiguous failures and local preparation errors grant no dispatch. Any repair
still shares the same request budget and ownership fences: it must satisfy the
pre-execution rule below and cannot replay a request after output or bypass
an explicit continuation owner.

A generation's HTTP `401` can trigger in-band account renewal and resend only
after a complete, bounded refusal proves rejection before execution. Output
evidence, ambiguous JSON, and interrupted bodies do not authorize resend or
invalidate the stored credential.
An interrupted error-status body can authorize route recovery only if an
unambiguous rejection was already fully received.

HTTP `Retry-After` accepts unsigned decimal seconds or a complete HTTP date under
[RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3).
Local recovery uses the longest individually valid field if an upstream repeats
the singleton, independent of field order; invalid fields do not mask valid hints.
Unrepresentable decimal delays saturate before the owning policy applies its
existing bounds. This conservative recovery floor does not authorize forwarding
ambiguous fields, widen failure scope, or make an uncertain request safe to retry.
Connection-local hints may delay Relay's own upstream connection without being
forwarded to its client. Token-count errors use the same singleton and connection
filters as other HTTP responses, retaining their redacted body and no generation
health or usage effects.

Each dispatched OAuth lease retains the revision of its latest actual send.
Authorization repair replaces that handle under the same request-budget and
credential guards as the dispatch debit; a rejected dispatch leaves it unchanged.
Settlement and cancellation retain the original execution certainty and release
capacity even after reauthentication. Only a still-current revision can update
rotation circuits, mandatory/shared cooldowns, first-output latency samples or
recovery credits. The revision guard spans the scheduler mutation and its
observation callback; replacement cannot interleave between validation and commit.
An SIWC WebSocket peer close before a terminal event counts toward the selected
account/model/operation circuit without permitting a retry of that generation.
After one `1011`, Automatic defers that route on both first sends and retries
while an ordinary eligible peer exists. Two such closes on distinct
requests within thirty minutes, without an intervening success on that route,
quarantine it for five minutes. Other close codes and local read errors do
not vote for this quarantine. After the pause, Automatic permits a single
trial for the exact response owner or a fresh request with no ordinary peer,
never an unowned retry. An existing account wake scoped to this model can
take that permit, subject to normal quota, auth and capacity checks. Its
source exclusions are scope, not prior attempts. Quarantine schedules no
extra generation. Another `1011` on a recovery
trial increases the pause to ten, twenty, then at most thirty minutes; provider
deadlines still apply. Only current successful settlement restores normal use.
The optional `siwcInternalClose` field in Debug rotation rows distinguishes
the first observation, quarantine, a due or reserved probe and recent recovery.
The first observation lasts thirty minutes; confirmed recovery remains visible
for one minute. The ordinary transient failure window is unchanged. When Desktop
replaces the router on the same listener, it carries forward pending `1011`
evidence and quarantine deadlines only for the same route, account, endpoint,
proxy and current credential revision. Live permits stay with the old router.
This evidence is in memory only and does not survive an application restart.

With diagnostics enabled, tracked HTTP request/attempt observations include
optional `requestTiming.waiting` counters for local capacity admission, scheduled
recovery, and event-only pool waits. They use the same monotonic wait budget,
survive retry/repair handoffs, and include an active wait when a request is
cancelled after a recorded attempt. Counts and durations are cumulative per
logical request, not additive across attempt snapshots. The last proposed
recovery delay is scheduler evidence, not a raw provider Retry-After or proof of
why every route was unavailable. A missing field is not a measured zero. Fixed
size counters retain no identities, prompts, headers, or provider bodies; queue
full/expired outcomes are enums. Physical attempt latency, TTFT, usage and retry
policy are unchanged. Cancellation before any send still does not invent an
attempt or a usage record.

An uncertain or completed generation is not safe to repeat. Positive reported
output or reasoning usage proves generation even without visible content and
blocks retries and body repairs; it does not establish first-token timing.
Local saturation does not vote against provider health. Request-preparation
incompatibilities stay excluded for that logical request without consuming a
generation or cooling the member. Recovery cannot loop over the same unchanged
invalid route.
Quota, cooldown, health, access, and per-model blocks remain separate states.
Account indicators in Connections and Pool share that distinction: failed quota
or model monitoring warns without marking an otherwise routable account broken;
connection cooldowns warn, recovery probes show recovery, and terminal account
or proxy blocks remain errors. Quota transport/timeouts identify the failed
refresh in the tooltip. The retry hint lists affected models unless every model
in the account or API-source route has an active retry timer; then it shows
“All models.” A member with multiple bindings uses this label only when all
bindings confirm full coverage. These are affected models, not a call history.
An explicit payment refusal has its own shared cooldown cause and HTTP 402
(`upstream_insufficient_balance` / `insufficient_balance`), not a rate-limit 429.
It pauses that source globally without waiting for payment within a request;
proven non-execution can still fall back to a healthy compatible source.
Subsequent local rejections retain the payment cause. Mixed-source cooldowns
do not imply that every source needs payment.

Structured 429s distinguish [OpenAI spending limits](https://developers.openai.com/api/docs/guides/spend-limits),
[Messages spending limits](https://platform.claude.com/docs/en/api/errors) and
[Gemini daily quotas](https://ai.google.dev/gemini-api/docs/rate-limits) from
short throttles. An unknown HTTP 429 stays a temporary model throttle. Only
recognized primary fields can establish a quota, billing or broader cooldown;
diagnostic prose and echoed errors cannot. Relay keeps the provider's
`Retry-After` without borrowing a reset time from a secondary error.
A source budget pauses that source; a daily or unspecified
model quota pauses the selected model. Neither zeros subscription counters.
Relay honors typed Google RPC `RetryInfo` but never presents its local pause
as a provider reset. A limit inside a stream does not authorize replay.
Hosted retains the outcome code and adds only a bounded service explanation.
