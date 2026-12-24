# Core and Desktop: response ownership and recovery

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

Apply the [retry limits](ROUTING.md#admission-and-retry-limits) before another send. For converted history see [protocol adapters](PROTOCOLS.md).

[Continuations, errors, and redaction](#continuations-errors-and-redaction) ·
[Transport recovery](#transport-recovery) ·
[Failure scope and cooldowns](#failure-scope-and-cooldowns) ·
[Attempt telemetry and timeouts](#attempt-telemetry-and-timeouts)

## Continuations, errors, and redaction

For [Ultra replay](../../crates/relay-core/src/providers/partner/google_ultra_replay.rs),
Core distinguishes two [conversation identities](../../crates/relay-core/src/conversation.rs).
`LogicalConversation` requires the host, the caller's key, an explicit dialog
and, on Hosted, the workspace. Its observation tag is for diagnostics only.
`ConversationScope` also binds the source, authorization revision, model
and endpoint. A missing dimension or a different final endpoint prevents
reuse. Routing hints and prompt-cache keys cannot supply that proof.
See [Hosted Interactions](../../hosted/server/EXECUTION.md#native-ultra-interactions)
for the difference between in-memory replay and a stored predecessor.

An opaque continuation retains its physical owner unless validated local replay
materializes the complete history before dispatch. Complete portable call/result
pairs need only soft affinity; an opaque predecessor is validated separately.
Automatic same-model owner yield uses the same native replay contract as hard
quota recovery, not the plaintext-only model-switch repair. A locally retained
predecessor restores ordered tool calls/results and original reasoning blocks,
including opaque ciphertext without inspecting or removing it. The current
request keeps its instructions, tools, cache key and cache policy. Local replay
checks do not establish provider acceptance across credentials; upstream errors
remain subject to the existing rejection and retry rules.
Missing/foreign/expired replay, unresolved references and explicit context
management or truncation cannot release this binding. Model changes still
require plaintext replay. This transfers conversation history, not provider
cache storage; reported cache usage and owner-scoped turn-state guards stay unchanged.
Historic pairs from earlier owners do not override the predecessor's route.
An unrelated tool-call affinity collision cannot override an exact owned
Responses predecessor when caller-scoped completed-output ownership or saved
replay proves the call/result pair. Hashed output-call ownership shares the
bounded volatile route-affinity store independently of a full materialized replay,
without retaining a second copy of history or transferring it. A reused response
ID replaces its call-set generation; old calls do not accumulate permissions. This proof is
loaded only for a conflicting hint; missing, foreign, expired or model-mismatched
evidence does not release ownership or authorize a result.
Partial histories, unpaired results, unresolved references, or foreign ciphertext
cannot release ownership. Unknown response references return
`409 response_continuation_unavailable`. Pre-dispatch continuation rejections
over HTTP, account-only compaction, and WebSocket record one Relay-local failure
without an upstream attempt, token usage, selected route, or account penalty.
WebSocket accounting covers the first and later requests, including HTTP-bridged
connections. The resolved model is retained when already known; diagnostics
exclude response IDs and tool results.
Compaction checkpoints explicitly
replace the predecessor; they are not discarded to force a retry.

Desktop routing-graph replacements reuse the host's bounded volatile adapter
and native replay stores together with route fingerprints. The runtime retains
these shared handles and its agent-message cipher in one `RuntimeContinuationStores`
owner; each store keeps its existing lock and lifetime boundaries. Late completions
write into the same stores; ownership checks still reject another key, model,
endpoint, or API-source credential. A new host/process starts empty: conversation state
is not persisted to recover a restarted application.

Graph-local cache comparisons, Codex turn-state observations and BPS catalog
preload hints belong to `RuntimeSessionState`. Policy-only updates retain this
owner; graph replacement starts fresh observations without moving late writes
from the retired graph. Each store retains its own locks, bounds and expiry;
host-owned continuation stores remain separate.
Desktop can publish a renewed SIWC login on its fenced route, or refresh an
unselected linked reader, when the principal, permissions, proxy, routing
and registered generation still match the commit. Other changes rebuild from
storage. On retirement, idle client WebSockets close for a fresh authenticated
upgrade. Active responses drain before the retirement close.
Native replay retains input history, completed output and optional public SIWC
output positions, not prior tool catalogs or unused options. Current-turn instructions,
tools and controls remain authoritative. Lookups share immutable snapshots.
Native replay uses a 16 MiB retention budget, 64-entry cap, one-hour TTL and
key/model/route isolation. Each decoded entry must fit the budget before any
compression, including two bytes per retained position when those positions fit.
Under either native replay limit, evict superseded full-history snapshots before
unrelated conversations' latest responses. Supersession requires the same local
key, candidate and model plus an exact prefix containing both the prior input
and completed output; it is a retention hint, not permission to reuse another
response ID. Within each group, a turn using a matching key, owner and model
refreshes the parent's eviction priority, not its TTL.
If removing all superseded snapshots still leaves byte pressure on current
heads, Relay tries the least recently used large inputs first. Inputs of at
least 256 KiB may be stored in memory as zstd after a lossless round trip,
charging the larger of their encoded size and one quarter of the original.
Savings below one eighth are rejected. Only if older heads cannot cover the
deficit does Relay try the incoming input. Completed output, model and positions
remain fully charged. Comparison, packing and decoding run outside the shared
store lock; a concurrent read that updates priority or a replacement invalidates
the pending swap. `streamSettlement.nativeReplayPressure` reports estimated
`excessBytes` before packing, committed older `packedHeads` and total
`reclaimedBytes` including any `incomingSavedBytes`. When observed,
`byteBudgetEvictions` counts live heads actually evicted for bytes at insertion,
not superseded entries, capacity evictions or prevented misses. Oversized snapshots do not
retire retained state. Histories that still exceed limits need client recovery.
The converted-adapter store retains its existing entry bound. BPS materializes an owned predecessor
before route preparation, so its lack of provider-side response storage does not
exclude the correct account. Missing local history fails before dispatch rather
than dropping context or reporting another candidate's ownership mismatch.
WebSocket errors preserve typed local adapter failures across the internal HTTP
bridge. Missing local replay is exposed as `previous_response_not_found` with
`param=previous_response_id`, allowing a client to reconnect and resend complete
history; diagnostics retain Relay origin and `adapter_continuation_missing`.
For a pre-dispatch miss, `localObservation.nativeReplayMiss` distinguishes
`expired`, `superseded`, `entry_capacity`, `byte_budget` and `oversized` using
the last 128 scoped loss digests within the replay TTL. `unobserved` means no
matching evidence, not proof of a restart. No history or raw IDs are retained
in this diagnostic buffer.
This does not retry an orphan delta, invent history, or reclassify ownership
mismatches. See the [Responses WebSocket contract](https://developers.openai.com/api/docs/guides/websocket-mode)
and [Codex recovery-code handling](https://github.com/openai/codex/blob/f29d55ff0697a88226e8a9811b3c007e5f719cba/codex-rs/codex-api/src/endpoint/responses_websocket.rs).
Terminal gateway errors flush before a bounded close handshake. Pending control
frames cannot force an immediate TCP drop that discards the error. Closing does
not dispatch queued input, replay a generation or retain a finalized request lease.
Full-history continuation keys compare parsed function-argument objects
independently of member order, including nested objects in arrays, following
the [JSON object contract](https://www.rfc-editor.org/rfc/rfc8259#section-4).
Comparison also normalizes exact integral decimal/exponent spellings within
the existing lossless integer bounds and joins adjacent same-role text across
message boundaries. Only comparison copies change; outgoing arguments, retained
native blocks and opaque reasoning remain unchanged. Strings, negative zero,
nonintegral values, array order, call IDs/names, roles, model and route ownership
still distinguish history. Inexact client rounding cannot restore another call.
Full-history Responses replay restores reasoning from the saved assistant turn.
A reasoning item after a new tool result or user message cannot extend that
prefix and is rejected before dispatch.
Adapter compatibility failures before candidate reservation are recorded as
Relay-local request failures for HTTP and WebSocket. WebSocket continuation
rejections at the final pre-send guard use the same diagnostics, including on
reused connections where no in-flight usage event exists yet. Such records have no
provider attempt, token usage, cooldown, or account-health side effect.
Desktop SQLite accepts these attempt-zero local rejections as logical request
outcomes, without inserting a physical send or candidate consumption. Support
exports treat their empty attempt history as complete, not missing telemetry.

An explicit pre-output `invalid_encrypted_content` rejection can repair one
reasoning item on the existing account route. Multiple items require a unique
`input[N].encrypted_content` parameter or the exact observed four-character
prefix/suffix diagnostic. Conflicting locators, duplicate identities/ciphertext,
malformed/duplicate error fields and encrypted compaction preserve the original
history and failure. Visible summaries, unrelated items and tool pairs survive.
The exact legacy code-less `Encrypted content for item rs_...` rejection is
accepted only when it uniquely identifies an existing reasoning item; conflicting
codes or locators remain terminal.
The existing single-item fallback, one-repair bound and owner fences remain;
uncertain execution or already emitted output never authorizes a replay.

### Transport recovery

Open WebSocket connections apply the same Automatic owner-yield policy as HTTP.
Only validated materialized history can transfer; opaque state keeps its owner
and live connection. Completed native WebSocket turns bind tool-call IDs through
the shared bounded capture, independently of full-history replay retention.
Incomplete and failed turns do not establish durable tool ownership.
Native WebSocket sends carry tool and reasoning diagnostics with the prepared
payload after the final authorization and payload guards. Connection setup,
bridge installation, and subsequent turns reuse those diagnostics rather than
rebuilding the request for telemetry. They are not cached across routes or turns;
continuation validation still runs immediately before payload preparation.

Native account and SIWC sockets remember whether their opening request declared
hosted web search, even during prewarm. If search is first enabled later, Relay
reconnects before sending the request (`web_search_activated` in SIWC diagnostics).
A socket opened with search is reusable after a turn without it. Relay replaces
a connection-bound `previous_response_id` with retained native history from the
same owner; missing history returns a continuation error. An explicit current
tool catalog takes precedence over historical declarations.

While an HTTP/SSE fallback or connection setup owns a pending response, a valid
`response.interrupt` with `mode: discard_partial_items` receives
`response.interrupt.failed`, preserving its response ID and active stream lane.
This rejects the unavailable control operation while the original request keeps
delivering its actual output, terminal and usage. Client disconnect still cancels
the owned transport and releases capacity.

An optional native WebSocket handshake has a 2-second fast-path budget, shared
across authorization refreshes. Only new requests without continuation or
response-affinity ownership, outside half-open health probes, may fall back to
HTTP when that budget expires. No `response.create` has been sent: this is not
a failed generation, account penalty, or permanent HTTP-only route decision.
Required continuations and probes retain the existing connection budget.
Two optional-handshake timeouts within 30 seconds defer further optional
WebSocket attempts on that endpoint/model/authorization scope for 30 seconds.
Requests use the existing HTTP bridge during this interval; a successful native
handshake clears the observation. The bounded in-memory observation is separate
from confirmed HTTP-only capability, account health, and provider quotas.

Direct HTTPS generation requests with buffered bodies opportunistically use HTTP/3 after a successful
background HEAD probe of the same origin. The first request keeps HTTP/2 or
HTTP/1.1 without waiting for the probe. Probes have a 2-second deadline, carry no
credentials or request content, and are bounded to four concurrent probes and
256 candidate/origin pairs. Positive and negative observations expire after five
minutes. QUIC reuses each route's HTTP client and preserves account pool isolation.
Explicit and automatically selected proxies retain TCP; QUIC never bypasses
them. WebSocket upgrades and metadata requests keep their existing clients.
An HTTP/3 send failure or HTTP 421/505 disables it for later requests for five
minutes; the submitted generation is not replayed on TCP. Authorization, cookies, payload
compression, cache keys and dispatch budgets retain their existing owners.
TLS verification stays enabled, 0-RTT is disabled, and Relay adds no QUIC idle
deadline to quiet model generations. Because reqwest 0.13.5 does not apply its
TCP connect timeout to H3, Relay separately bounds H3 startup to 10 seconds until
the transport first polls the request body. The guard ends at that point; it is
not an upload-completion measurement or a response/generation deadline. A startup
timeout is terminal with unknown execution, never a replay or account penalty,
and disables H3 for later requests through the existing failure observation.
Diagnostics report the observed response
HTTP version. `ZENITH_RELAY_HTTP3=0` disables the experiment on the next start.
The current [reqwest HTTP/3 API](https://docs.rs/reqwest/0.13.5/reqwest/struct.ClientBuilder.html#method.http3_prior_knowledge)
requires `--cfg reqwest_unstable`; provider support is established per origin,
not inferred from a model or API name.

TCP generation transport recovery is scoped to the candidate and upstream origin.
A connection-level HTTP/2 error or interrupted TCP/TLS connection retires that pool
for future requests. Two failed pool generations within two minutes temporarily
select HTTP/1.1 for two minutes, then negotiate normally using a fresh pool.
Concurrent errors from one retired generation count once; late errors cannot
replace a newer pool. Recovery retains configured proxies and TLS validation,
does not restart active streams, and never replays the failed request. Stream-local
resets, client cancellation, provider HTTP errors, and response deadlines do not
trigger recovery. Observations are bounded to 256 routes and expire after ten idle
minutes once no request holds that pool generation. Quiet active requests retain
their recovery owner; HTTP/3 probing is deferred during HTTP/1.1 recovery.

WebSocket writes, including control frames and HTTP fallback output, have a
60-second per-message deadline. This local I/O limit does not time out model
generation. A stalled write ends the affected connection; uncertain upstream
execution is not replayed. Reused connections register the next attempt before
writing so send failures retain request diagnostics and release the lease.

Native ChatGPT turn state is scoped to the key, session, account, model, endpoint,
credential, and authorization incarnation. Client-supplied state cannot establish
that provenance. Observed state from HTTP errors and rejected WebSocket handshakes
retains the same scope as successful responses; observing it does not authorize
another dispatch or bypass a credential refresh. Soft root/thread and prompt-cache
hints are separately bounded and namespaced; they neither authorize state nor
transfer an opaque owner.

### Failure scope and cooldowns

A generic HTTP 400 is terminal, not evidence for rotation or history repair.
Buffered local errors derived from upstream adapter output carry
`x-should-retry: false` without changing their status or accounting, so clients
that honor this header do not regenerate automatically. This cannot prevent
an explicit resend or retries by clients that ignore the header.
Repair needs a specific validated response-reference/tool-link rejection.
`turn_rate_limit_exceeded` ends the current turn with the known retry delay,
without account-wide cooldown or automatic rotation.
An upstream `429 rate_limit_exceeded` about TPM remains a rate-limit refusal,
even when its message says `Request too large`; that text alone does not prove
a terminal 413 or context overflow. Existing retry and ownership guards still apply.

For ordinary API-key sources only, a relayed ChatGPT `usage_limit_reached` or
`subscription_sharing_usage_limit_exceeded` does not establish that key's own
subscription window. Its reset cannot impose an account-wide cooldown: apply
short model-scoped backoff, preserving explicit `Retry-After`/`retry_after` and
configured source recovery delays. Native account deadlines and other providers'
quota errors keep their existing scope and resets; no stored cooldown is cleared.
The official [rate-limit guide](https://developers.openai.com/api/docs/guides/rate-limits)
defines rate headers, while the [reasoning guide](https://developers.openai.com/api/docs/guides/reasoning)
requires preserving opaque reasoning history. Diagnostic-based cleanup is a
bounded Relay compatibility policy, not a provider promise of portable ciphertext.

Recognized Cloudflare 1010/browser-signature blocks do not mutate account
authorization state; ordinary route backoff remains. Structured recognition is
bounded to error wrappers, not echoed input. An exact compatible-relay report of
an internal WebSocket handshake rejected with 403 has its own terminal transport
category: no credential penalty, automatic replay or capability/HTTP downgrade.
For a validated simple JSON error followed by SSE, only the first error owns
classification. Duplicate/unknown error fields and malformed tails do not enter
that compatibility path; genuine account/workspace denials retain their policy.

An unclassified 403 (`upstream_forbidden`, `upstream_status` or an edge
challenge) cools the account for five minutes instead of the full mandatory
window; explicit account, verification, region and usage refusals keep the
longer window. A 403 `VALIDATION_REQUIRED` refusal, including one observed
during quota refresh, records the account checkpoint and retains a validated
https `validation_url` or `appeal_url` from the error envelope for account error
details. A successful read or a different error clears the saved link.

BPS generation rate limits cool only the rejected model unless the provider
explicitly reports an account-wide allowance or quota limit. Millisecond retry
hints retain a five-second minimum pause. Explicit organization/model TPM or
RPM errors establish an opaque quota-group identity, scoped to the upstream
endpoint. Only members that independently reported that group share its pause;
unknown accounts, other organizations, models and native connections remain
independent. Repeated rejection after a shared pause grows backoff from five to
sixty seconds without shortening provider deadlines. Successful recovery resets
backoff, not a newer active cooldown. Group observations are memory-only, bounded
to 4096 entries and ten minutes, and invalidated on removal or permission change.

After a repeat of the same organization/model TPM refusal before execution, the
logical request waits out the group's pause before retrying on any route. With
persistent waiting enabled, its owner preference survives the pause. Without
persistent waiting, a pause that cannot fit the remaining retry window returns
429 with the remaining `Retry-After`. Other requests and weekly quota are unaffected
by this request-local wait.

Automatic BPS rate-limit recovery uses the configured window, at most thirty
seconds from the first proven rejection. Persistent waiting suspends that time
cap, not the dispatch or wire budget. Turning waiting off restores the original
deadline. Expiry does not interrupt an accepted generation.
Within an HTTP success response, a 429 status or rate-limit message alone does
not authorize retry. A recognized transient error discriminator is required,
and generation evidence still prevents replay.

### Attempt telemetry and timeouts

HTTP conversation telemetry retains physical-send latency, TTFT and consumption
separately from logical execution timing (including preparation and recovery
waits). Request-loop exit finalizes a pending retry observation without adding a
send, charging usage twice, or repeating account/health observations. Streaming
completion and client disconnection retain their existing owners. Legacy rows
without request timing are not backfilled from inferred timestamps. BPS adapter
errors preserve allowlisted validation parameters and bounded JSON coordinates;
request bodies and tool argument values are never included.
Local adapter rejections retain the same safe error details in HTTP and WebSocket
history, with Relay origin and no invented provider attempt, usage or cooldown.
Shared and account-only preparation carry typed adapter failures to the execution
owner; an immediate rejection or exhaustion of incompatible candidates records
one local failure, while a successful compatible fallback records no local rejection.
Client cancellation has its own non-successful UI outcome. Historical synthetic
HTTP 502 cancellation rows receive the same label.
New client-cancellation telemetry uses HTTP 499 for both HTTP and WebSocket
requests, preserving reported consumption and the client-disconnected outcome.
The same normalization covers cancellation before stream ownership is handed off
and finalization during a recovery wait. Known partial consumption stays recorded;
missing consumption remains unknown. Cancellation neither invents a send nor
changes a preceding provider rejection into a client error on its physical attempt.
A logical cancellation does not inherit the previous attempt's provider error;
that rejection remains on its physical attempt, with consumption unchanged.
Account-only compact, search and wake execution share the same request lifetime
and dispatch budget. Cancelling while waiting for upstream headers or a buffered
body retains the pending physical send once, with unknown consumption left absent.
Completed buffered responses retire this owner before client body consumption;
dropping that completed body does not create another cancellation or usage vote.
Valid native SSE usage observations amend only the current pending physical attempt
while account, BPS and discovery responses are buffered, and while streaming
responses await bootstrap before client handoff. This accounting remains active
when request diagnostics are disabled. Reported counters survive cancellation
without another emission,
clock reset, dispatch or account-state vote. An observation for an older attempt,
an absent send or a retired request is ignored. Unreported fields remain unknown;
partial JSON text is not interpreted as reported usage. Native usage snapshots
retain cache-write input counts alongside cache reads, output and reasoning counts.
Admitted text-generation responses carry `x-zenith-relay-request-id` for exact
correlation with the logical history record in both buffered JSON and SSE. This
Relay-owned header does not replace the provider's own request-ID headers or alter
the response body. Account-only compact, search and wake responses use the same
correlation header and request identity.

Relay owns HTTP protocol retries, with reqwest's internal retries disabled.
HTTP/2 refusals follow the configured failure policy, candidate limit, provider
cooldowns and uncertain-execution rules.

The explicit `--diagnose-http2-retries` mode qualifies the compiled client and
normal gateway dispatch against bounded loopback HTTP/2 prior-knowledge peers.
A default-client positive control exposes protocol-level resends; gateway cases
compare physical streams with retained usage attempts and one logical request,
including uncertain resets and HTTP 429 candidate limits. It runs before Desktop
storage or single-instance initialization, uses only synthetic credentials and
exports aggregate observations. The [offline check](../CONTRIBUTING.md#offline-http2-transport-check)
owns invocation and exit codes. Source-level regressions additionally negotiate
certificate-verified TLS with `h2` ALPN, directly and through configured
source-specific HTTP CONNECT proxies. They compare physical streams with usage
attempts for refused and uncertain resets, HTTP 429 failover and candidate limits.
The positive control exposes default-client resends, while an unavailable proxy
cannot bypass to the direct TLS peer. Certificates, routes and keys are synthetic
and in-memory; the executable diagnostic retains its prior-knowledge scope.
Provider/proxy combinations and installed-copy acceptance retain their own
evidence requirements.

Native generation HTTP dispatches can opt into
`ZENITH_RELAY_HTTP_HEADERS_TIMEOUT_SECONDS` (1–1800; unset, zero or invalid disables
it). The request budget retains one monotonic deadline across authorization
repair, account changes and HTTP handoff; later attempts cannot extend it.
This covers connection, upload and waiting for response headers, not an isolated
upload-completion measurement. Receiving headers releases the guard; response
bodies and long SSE generation retain their existing behavior. Expiry returns
`http_headers_timeout` with HTTP 504 and Relay origin, does not cool the account,
and cannot authorize replay of possibly accepted work. Expired budgets do not
start another dispatch. BPS progress guards and native WebSocket are separate.

`ZENITH_RELAY_IMAGE_HEADERS_TIMEOUT_SECONDS` (1–1800) can extend an enabled
general header wait for image generation/edit endpoints and prepared Responses
requests that permit the native `image_generation` tool. Disabled or more
restrictive tool choices, historical tools, model names and prompt text cannot
enable this policy. An unset, invalid or shorter image value retains the general
limit; an image value alone does not enable a timeout. The selected request
budget keeps the original deadline across repair and handoff, even when a later
attempt requests a longer wait. Response-body and SSE progress limits are unchanged.

Routing JSON optionally retains the bounded model ID declared by the raw
upstream response before protocol or BPS translation. Request details distinguish
requested, routed and declared models. The declaration is not independent model
verification, never changes routing or pricing, and is absent in older records.
Frozen upstream sessions (`session_blocked_by_cyber_policy`) are terminal policy
refusals, not an account-wide credential failure or a reason to rotate.
Encrypted-history repair refuses ambiguous multiple reasoning ciphertexts and
encrypted compaction checkpoints without modifying history.

A structured validation refusal that the service does not retain past Responses
uses the existing missing-response recovery, including terminal SSE errors.
Only a complete local replay owned by the requesting key and original route may
repair that continuation before client output. Generic unsupported parameters
or ambiguous execution do not establish a safe replay.

Errors retain origin (`Relay`, `Account`, `Provider`), category, status, timings,
and safe provider IDs. Prompts, raw bodies, arguments, credentials, and
authorization headers do not enter diagnostics. Stable codes live in
`error_codes.rs` and both localized Help tables.
Desktop keeps the Relay request ID and category separate from the provider's
code and request ID. An internal HTTP-to-WebSocket error keeps the local
classification; a provider's JSON cannot supply the trusted marker.
Non-JSON rejection bodies are replaced by a protocol error, not forwarded
as HTML or binary. Native error messages use the diagnostic text redactor.
When redaction leaves only a placeholder or a generic input error, native
messages and stored diagnostics use fixed labels for known validation codes.
An explicit `invalid_prompt` on HTTP 400/422 or a statusless stream failure
is a request error. Its explanation cannot establish a quota or credential failure.
After streaming starts, a local interruption emits one client-protocol error
only at a complete frame boundary. It never appends a success marker.
WebSocket close, EOF, read and heartbeat observations explain the failure
without exposing transport traces to callers or changing retry eligibility.
Adapter diagnostics retain static field names, value types and object-field counts,
never arbitrary payload keys or values. Known output-limit/filter terminals remain
incomplete responses with their usage, even when no visible output was generated.
