# Desktop roadmap and acceptance

Start with [one route](#qualify-one-route). For work spanning both products,
use the [roadmap index](README.md). For implemented behavior, see
[Core and Desktop](../architecture/CORE_AND_DESKTOP.md#contract-map); for
files and tests, use the [code map](../architecture/README.md#find-the-owning-code).

## Delivery focus

**Next: reproduce one complete conversation.** Keep native Responses/SSE,
one synthetic source and one client tool as the control for each change.

| Order | Starting point | Next action | Move on when |
| --- | --- | --- | --- |
| P0 · Local | [Synthetic tool cycles](#first-local-checks) | [D1–D3](#qualify-one-route): run the control, then change one variable. | A successful turn, a denied send and an interrupted turn have distinct, correct outcomes. Check [Interactions → Chat replay](#interactions-to-chat-completions) separately. |
| P0 · Client | [What local checks cover](#current-confirmation-scope) | [D4–D5](#qualify-one-route): check the actual client, installed build and permitted provider separately. | The exact route has evidence, or is explicitly excluded. Check [Claude proxy settings](#claude-desktop-connection) separately from model calls. |
| P0 · Wider use | One qualified conversation, not a capacity test | Repeat for [other clients and providers](#client-and-provider-acceptance) and [Excel](#excel--basis-points-acceptance) where offered. Then check [concurrency](#concurrency-and-load). | Parallel work preserves ownership, bounded waits, usage and recovery. |
| P1 · Performance | A reproducible bottleneck | [Compare matched runs](#p1--measured-routing-and-performance-work). | The chosen metric improves without losing correctness or recovery. |
| After first Hosted release | Existing backend work can be tested now. | Expand [released connectors](#future-connectors) and [applications](#future-application-integrations). | Each addition passes its own applicable checks. |

Hosted has [separate priorities](HOSTED.md#engineering-priorities). An
unrelated Desktop client need not block it. A personal login, a conversion
test or a successful local generation never enables a Hosted offer.

## Local runtime P0 — finish and accept the current runtime

### Qualify one route

1. **D1 · Fix the inputs.** Name the source revision, client/version, sign-in
   method, model, effort, client → upstream protocol, transport and required
   features. Check [catalog and route evidence](../architecture/CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence).
   A missing grant, unsupported feature or explicit exclusion needs a negative
   test, not a different model silently substituted for this one.
2. **D2 · Exercise Core without provider traffic.** Run the
   [protocol matrix](../CONTRIBUTING.md#protocol-compatibility-matrix) for the
   control. Use the [two-turn examples](#first-local-checks) to exercise
   the exact pair with the [conversation cases](../../.agents/skills/relay-protocol-adapters/references/acceptance.md).
   Count generation requests at the loopback provider. For the single-tool
   control expect one call, a synthetic result under the original ID, a
   second generation and two terminal usage records. Next return two results
   in reverse order. Compare [native requests](../../crates/relay-core/src/providers/keys/dispatch/desktop.rs)
   with [converted history](../../crates/relay-core/src/protocol/adapter/translation/tests/chains.rs):
   each value must follow its call ID, not its position or the function name.
   Verify actual client execution at D4. Check JSON separately if offered.
   If the pair fails, keep the control and add the failing example
   to the [owning codec or gateway suite](../architecture/README.md#routing-and-execution).
3. **D3 · Break the same route.** Deny before dispatch (zero sends), then drop
   the response after the first send (no blind replay). Cancel while queued,
   refresh or replace the credential, and restart with an outstanding turn.
   Check [lease and retry cases](../../crates/relay-core/tests/scheduler/physical_attempt_safety.rs)
   and [recovery](../architecture/README.md#data-money-and-recovery): no leaked
   slot, no stale credential write, no foreign continuation. Preserve unknown
   usage. Between a tool call and its result, take the original member
   offline. Only a new turn with [portable history](../architecture/README.md#one-conversation-several-operations)
   may move to another eligible member for the same model. Never forward
   an owner-bound reference to a substitute, repeat the tool or regenerate
   the previous turn. Fix the first failing boundary and repeat D2–D3 before widening.
4. **D4 · Add the client, then the installed app.** For Codex use the
   [isolated tool-cycle command](../CONTRIBUTING.md#installed-codex-tool-cycle)
   with its synthetic upstream. Separately verify the running Desktop executable
   and [profile attachment](../architecture/APPLICATIONS.md#connection-and-recovery)
   on a disposable profile. Change the profile externally, trigger rollback,
   then explicitly restore. Only the explicit restore may replace the newer
   connection. Both must preserve chats and unrelated settings.
5. **D5 · Check the permitted provider.** Only with explicit authorization,
   run the same task on the named route. Correlate client results with retained
   request, attempt and usage records. Repeat with two independent tools if
   parallel calls are advertised; compare both IDs and results, not their
   arrival order. If access is missing, keep this step open and continue
   independent local checks. Never probe a whole catalog.

### First local checks

From the repository root, run the [matrix command](../CONTRIBUTING.md#protocol-compatibility-matrix)
first. It verifies wire pairs, including [parallel JSON calls with reversed
results](../../crates/relay-core/src/providers/keys/dispatch/desktop/tool_matrix.rs).
Then run these focused checks without a real account:

```sh
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib siwc_tool_first_
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib siwc_reasoning_http_
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib named_sources_roundtrip_native_calls_and_results_through_the_desktop_pool
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --test gateway protocol_bridges::responses_bridge_
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --test scheduler physical_attempt_safety::
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --test accounts route_capacity::
```

| Check | What to verify |
| --- | --- |
| [Tool-first SSE](../../crates/relay-core/src/runtime/tests/basis_points/siwc/streaming/tool_first.rs) | Two turns over one upstream socket. The second carries only the first call's result and previous response ID. Check one usage event per send, no occupied slot after settlement, and distinguish a client disconnect from a broken upstream. |
| [Native SIWC Responses](../../crates/relay-core/src/runtime/tests/basis_points/siwc/reasoning.rs) | Previous ID and full history, JSON and SSE: the intended peer gets two generations, the alternative none. The second request retains the result and opaque state. |
| [Native API sources](../../crates/relay-core/src/providers/keys/dispatch/desktop.rs) | Compare the two POSTs and two successful usage records with distinct request IDs. This JSON case does not prove SIWC stream accounting. |
| [Responses → Messages](../../crates/relay-core/tests/gateway/protocol_bridges.rs) | Replace the runtime between call and result. With retained state the original tool ID reaches the provider. Without the checkpoint, even visible history does not authorize a second send. |
| [Physical attempts](../../crates/relay-core/tests/scheduler/physical_attempt_safety.rs) | Contrast a proven rejection with interrupted `429` replies that may contain generation. A timeout or lost body alone never authorizes replay. |
| [Account capacity](../../crates/relay-core/tests/accounts/route_capacity.rs) | After a scope change only the remaining member may serve. Cancelling SSE frees its slot. A cut after the first event records failure and must not trigger API fallback. |
| [Minute limits](../../crates/relay-core/tests/accounts/route_capacity.rs) | Two healthy synthetic accounts, 200 new chats. Without a minute limit all 200 reach the test suppliers. Set 30 starts per minute on each account and disable recovery waits: expect 30 sends each, 140 temporary refusals with `Retry-After` and no occupied slots. These are fixture inputs, not product defaults. |

Check the filters matched actual tests. These are separate fixtures: do not
combine a usage assertion from one with a stream from another to sign off a
route. They do not execute a client tool or demonstrate recovery after an
OS process restart. For another pair, adapt
the nearest case to its own state contract; do not assume the same error or
require an opaque checkpoint for a portable conversation.

### Partner regression cases

Run the relevant row **after the native control**. These are extensions of
D2–D3 for existing adapters, not a request to enable more sign-in methods.
For D4–D5 follow [live acceptance](../architecture/CONNECTION_METHODS.md#live-acceptance)
on the exact authorized client and route. Keep [Hosted checks](HOSTED.md#partner-route-checks)
separate even when both paths call the same Rust code.

| Change one input | Observe at the synthetic peer and in protected state |
| --- | --- |
| [Ultra](../../crates/relay-core/src/providers/keys/dispatch/desktop/ultra.rs): renew, then sign in again or replace the source | A refresh of the same grant preserves its [authorization revision](../../crates/relay-core/src/providers/partner/google.rs). A new login, even with the same bearer, cannot restore its predecessor. Repeat with two keys, sibling threads, a different model or endpoint and missing identity or revision. A window, parent, installation or identical cache key never grants access. |
| [Antigravity](../../crates/relay-core/src/providers/keys/dispatch/desktop/antigravity.rs): keep the session and branch, then change each independently | Check cascade, trajectory and session across turns, including two conversations with the same cache key. A continuation needs the original input, model, issuing source and valid token. Reject an expired, foreign or altered continuation before sending. A truncated stream cannot bind a token. Count each RPC separately for JSON and SSE, with and without gzip. |
| [Claude](../../crates/relay-core/src/providers/claude/cloak.rs): vary cache markers, injected blocks and TTLs | Inspect the final request after breakpoint limits and TTL normalization. Only an uninterrupted global prefix survives. Check generation, streaming and token counting; tool arguments and schemas stay intact. This does not establish a cache hit. |
| [Muse](../../desktop/src-tauri/src/local_pool/commands/connections/partner/lifecycle/muse.rs): reject the child key, fail the save or interrupt before scheduled renewal | Require durable rejection before claiming recovery. Run the online and interrupt/resume cases. Reject the same child with a longer expiry, retain a valid replacement after a late rejection, and observe a **new** turn through the republished runtime. No manual refresh or replay of the rejected generation. |
| [Copilot](../../crates/relay-core/src/providers/partner/tests/reissue.rs): change the approved origin | Ordinary renewal cannot redirect requests. Require a fresh, same-principal rebind, discard the old catalog and requalify the model and wire before sending. Do not substitute personal GitHub inventory. |

#### Interactions to Chat Completions

These [Core regressions](../../crates/relay-core/src/protocol/adapter/translation/tests/interactions.rs)
check the converted conversation independently of native Responses. Run:

```sh
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib protocol::adapter::translation::tests::interactions::
```

1. After two tool calls and a plain answer, insert a client `thought` before
   that answer. The outgoing Chat body must stay identical: no extra
   `reasoning_content` on the plain answer, and both issued tool turns intact.
2. Answer a stored call with `store:false`, then continue with the full
   history. The adapter must still restore the matching native call after
   the plain answer, without retaining the transcript or binding a new
   reusable interaction ID.
3. Repeat the transition with streamed parallel calls. End the Chat stream
   before `[DONE]`: no completed turn may be available. With the terminator,
   keep both calls in one assistant turn. Reject a changed result.

These are adapter checks, not evidence of installed-client or provider
support. [Hosted has a narrower contract](HOSTED.md#continuation-profiles-to-distinguish).

### If a conversation fails

For example, suppose the first answer displays a tool call, but the model
rejects its result. Work backwards from the second request:

1. Reduce the failure to a synthetic call and result with one distinct ID.
   Check what the client returned and what reached the loopback provider.
   No second POST? Inspect [continuation ownership](../../crates/relay-core/tests/continuation_identity.rs)
   and the local error before changing a codec.
2. If the ID changed, compare the native control with the affected pair.
   Trace the [shared conversion](../architecture/PROTOCOLS.md#shared-conversion-architecture)
   in both directions. Add the failing assertion where identity is first
   lost. Fix that mapping once, not separately in Desktop, Hosted and the UI.
3. Repeat with two calls and reversed results, then interrupt the stream.
   Reject an ambiguous association rather than guessing by position. Rerun
   the control, the affected pair and D3. If the destination cannot represent
   a required feature, reject it before sending and narrow the advertised route.

### Current confirmation scope

The [matrix fixture](../../crates/relay-core/tests/gateway/protocol_matrix.rs)
exercises JSON and SSE on synthetic sources. The
[installed Codex fixture](../../desktop/src-tauri/src/local_pool/profiles/codex/tests/installed_wire.rs)
drives a real executable against an **in-process** gateway. It is opt-in,
not a check of the installed Relay UI, persistent writer or a live provider.

For each [route](#qualify-one-route), record the D1 inputs, running executable,
send counts and exclusions in the [verification handoff](../CONTRIBUTING.md#hand-off-a-result).
A result for one build, model or effort level does not qualify another.

### Model, provider, and harness compatibility

The [Desktop source pipeline](../architecture/PROTOCOLS.md#shared-conversion-architecture)
has five native paths and twenty conversion directions. These are wire pairs,
not twenty-five guarantees for every feature, account, client or Hosted route.
Use the following cases to select what changes between D2 and D5.

| Work | Acceptance |
| --- | --- |
| Catalog provenance and refresh | Source failures preserve valid data; changed identity/price/capability is traceable; generated exports update atomically without private inventory or manual model rows. |
| Endpoint feature evidence | Advertised protocol does not grant unsupported continuation, tools, reasoning, cache, media, or usage semantics. Pins and explicit exclusions survive reload. |
| Conversation compatibility | Each advertised source/client/version passes text → call → result → next answer in JSON and SSE, including its supported reasoning/media/schema features. |
| OpenAI model migrations | Qualify the [current migration contract](../../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations): GPT-6.2 Responses-only upstream tool calling, model-specific options, ordered configuration/tool updates, encrypted reasoning and native versus summary compaction. Keep exact model/grant/endpoint evidence; do not infer parity from native passthrough. |
| OpenAI cache and reasoning evidence | Qualify implicit/explicit breakpoints, mixed-TTL reads/writes and missing usage, plus opt-in provider comparisons and `input_transformations` where supported. Measure total cost and latency, not only cache-hit ratio; local fingerprints do not prove reasoning reuse. |
| Client startup context | Establish a lossless foreign representation for standalone Responses results without `call_id` and interleaved system/developer instructions, including Messages-to-Gemini history, before claiming full client parity; do not invent calls, erase context, or hoist instructions. |
| Native fidelity | Ordered schemas, precise numbers, repeated permitted headers, opaque state, and native extensions survive without lossy conversion. |
| Accounting and errors | One logical outcome plus retained attempts; partial/unknown usage remains explicit; the failing stage and origin are safe and understandable. |
| Client profiles | ChatGPT, Claude Desktop, and OpenCode expose only usable models/efforts/context for that route; attachment and recovery preserve user settings. |
| Claude Desktop effort menus | Qualify the actual Desktop picker/settings → embedded Code handoff and real-provider acceptance of Max/XHigh on catalog-derived opaque IDs. Find a supported metadata path for exact per-model lists. `maxEffort` is only a cap; `modelCatalogUrl` requires Anthropic-signed content. Do not hide higher choices, infer Max from received High, or patch client signature checks. |

Use the [official contracts](../../.agents/skills/relay-protocol-adapters/references/contracts.md)
and [conversation matrix](../../.agents/skills/relay-protocol-adapters/references/acceptance.md).
Synthetic coverage, a working endpoint, and live client acceptance are different
evidence. Discovery must not generate paid probes across a catalog.

### Client and provider acceptance

Gemini Interactions needs permitted live qualification of the exact native or
converted source, model, and key scope for JSON/SSE text → calls → results →
next answer, terminal usage and interruption. For other sign-in methods
choose the [actual backend path](#future-connectors) first. Do not run the
account workflow against a personal inventory reader or a source credential.

BPS multi-tool batching has a bounded [Relay-local contract](../architecture/BASIS_POINTS.md) and
synthetic roundtrip coverage for JSON/SSE, discovery, tool restrictions,
disabled parallel policy, typed results, and opaque reasoning. Remaining live
qualification covers larger batches, custom tools, discovery, media, explicit
disabled-parallel policy, interruption and malformed-batch outcomes on intended
harnesses. Qualify other declared model/effort/client pairs individually, including
multi-call envelope adoption, reversible IDs and grouped-result continuations.
Measure matched cold/warm cache reuse, TTFT and end-to-end latency separately,
across the complete client execution cycle.

Request-stage diagnostics distinguish selected-attempt preparation, upstream
headers/collection, normalized first stream output, and response/tool readiness.
Qualify their coverage on the intended HTTP/SSE/discovery paths after installation;
client receipt and between-request harness delays require client-side evidence.
Cold-preparation qualification should compare request building, its initial
schema-validation subset, catalog preparation, and attachment work. Use the
attachment breakdown to distinguish authorization, staging, upload/shared-wait
time and physical upload/reuse counts on the installed build. Locate live
bottlenecks with request-stage timings alongside synthetic validator benchmarks.
Use context-size and cache-prefix diagnostics to verify the cause of TTFT and
the safety of any history reduction before removing work.

| Area | Cases still requiring permitted live qualification |
| --- | --- |
| Provider presets | Exact endpoint/region/key scope, Moonshot USD/CNY statistics, Kimi Code discovery/tools; quota readers only after their units/reset contract is verified. |
| Lifecycle | Add, refresh, disable, trash/restore, removal, credential replacement, failed save/rollback, and restart on Desktop. |
| Outcomes | Completed, incomplete, refusal, malformed terminal, interruption, late usage, cancellation, and safe pre-output retries. Distinguish local pre-dispatch rejections from dispatched attempts across HTTP, account-only and WebSocket paths. Check state, not only displayed text. |
| Tools/state | Parallel calls, fragmented arguments, namespace/custom identity, Gemini optional IDs, signed reasoning, full-history and ID-based continuations, missing state after restart. |
| Native extensions | Gemini continuation-token resumes with unchanged contents and owner; provider cache references/hosted tools; client-executed Responses discovery and PDF inputs/results on supported pairs. |
| Authentication | OAuth renewal, same-token reauthentication, delayed 401/invalid grant, routing-cookie expiry; old turn/WS state must not cross authorization incarnations. |
| Transport | Compressed input, compaction, HTTP SSE versus reusable WS, socket loss, and unchanged owner/budget rules. Measure first output and usage without claiming quality from transport choice. |
| Limits | `turn_rate_limit_exceeded` keeps its delay without account-wide rotation; provider quota/access/model blocks keep their own scope. |
| Inventory | Endpoint failure does not erase source inventory or grant a different route. |

### Excel / Basis Points acceptance

Use the [BPS probes](../CONTRIBUTING.md#bps-stream-and-batch-probes) for
synthetic checks first. Repeat the applicable steps on authorized accounts
and the actual client separately. Stop at the first lost result or wrong tool;
a smaller catalog is not a substitute for a correct conversation.

1. **Verify identity and access.** Exercise PKCE callback, cancellation,
   proxy, contextual Help and concurrent login replacement. Keep Codex and
   Excel grants distinct. Check access after import, plan changes, restart
   and a supported move. The `Free` plan label alone neither grants nor
   denies BPS text; [Codex Images has a separate restriction](../architecture/ROUTING.md#native-image-operations).
2. **Complete a plain conversation.** Pin the model and effort. Check
   early text, first/last output timing and terminal usage. Verify local
   structured-output validation with valid and invalid schemas, refusals,
   invalid output and tool turns. Never regenerate a completed answer to
   fix formatting. Timezone handling must not rewrite ordinary text or API
   source bodies.
3. **Add tools, then discovery.** Run the D2 tool cycle, then
   [parallel batches](../architecture/BASIS_POINTS.md#parallel-tool-calls-and-batch-replay).
   Check terminal-only release, collaboration attribution and schema
   validation. Repeat overlapping lookups with references to earlier results.
   Continue without tools; history must not grant current execution rights.
4. **Add attachments.** Test inline and file-ID tool images. Upload identical
   images concurrently. Compare physical uploads and reuse within and across
   credential scopes. Exercise failure, cancellation and cache capacity.
   This does not qualify standalone image generation.
5. **Interrupt and recover.** Drop or corrupt completion, time out a heartbeat
   and cancel. After a completed lookup and failed answer or exhausted budget,
   retry explicitly. Check history-scoped preload in JSON/SSE and one usage
   event per physical attempt. Then test next-request 401 recovery, model
   blocks, shared aliases, two-account rotation, quota refresh, removal and
   operator disable/drain.
6. **Compare matched runs.** Hold account, task, model and effort fixed.
   Compare full, compact and local-discovery catalogs, cold and warm, including
   client compaction through ordinary Responses. Change instructions, expire
   state and restart separately. Check retained history, client-added context,
   tool accuracy, total sends, lookup plus answer usage, cached input and
   end-to-end latency. Synthetic bytes and prefix matches do not establish a
   live cost, quality or latency improvement. Report inconclusive results.

### Concurrency and load

Start Desktop without Hosted or PostgreSQL. Fill one key's queue first by
count, then by retained bytes. A second key must still reach an independent
eligible source. Check cancellation during preparation, queuing, dispatch
and delivery: release local permits once without declaring an uncertain send
unexecuted. Compare queue wait, wake-to-claim delay and useful completions.

Next, run [one mixed loopback wave and the scheduler checks](../CONTRIBUTING.md#pool-rotation-acceptance).
Race two aliases for one physical slot. While the second request waits,
revoke its authorization and release the slot. Expect one send, not two.
Repeat with independent members, then with credential churn.
Compare admitted, waiting, cancelled and physically sent counts after each
wave drains. If a slot leaks or a send repeats, reduce to the first failing
wave before a longer soak. Only then repeat on authorized installed routes.

- Qualify HTTP/2 refusal behavior on installed TLS/proxy/provider paths: no hidden
  reqwest resend inside a recorded dispatch, with Relay's retry eligibility
  preserved. Local prior-knowledge and certificate-verified TLS/ALPN/CONNECT
  fixtures cover physical-send accounting, reset/failover budgets and fail-closed
  proxy errors; installed binaries and actual provider/proxy combinations still
  require their own evidence.
- Qualify native Responses WS retry exhaustion, route/authorization changes,
  queued-parent eviction and installed-provider behavior across native reuse
  and automatic HTTP fallback.
- Qualify mixed HTTP/SSE/WS/image admission on an authorized live pool. Local
  fixtures cover repeated mixed waves, lifecycle churn, bounded queue retention,
  and scheduler lock/reservation timings; they do not establish process-memory
  stability, provider latency, or long-running live fairness.
- Start a slow renewal and replace the grant before releasing the reply.
  Repeat with concurrent readers, a failed storage write and a removed then
  re-added account. Check [account ownership](../architecture/README.md#connections-and-models)
  before and after restart. No stale reply may update the new generation or
  restore membership. A failed save must not expose an unsaved grant.

## P1 — measured routing and performance work

1. Pick one symptom and replay the P0 control with fixed model, effort,
   transport, context size and concurrency. Separate cold, warm and restarted
   processes. Compare the same percentiles and count errors and physical sends.
2. Use [attempt timings](../architecture/CONTINUATIONS.md#attempt-telemetry-and-timeouts)
   to isolate queue, preparation, provider and client time. Change one owner
   only; a large total does not identify a slow selector.
3. Repeat the matched runs and the affected D2–D4 failures. Keep a change
   only if the improvement survives repetition without more sends, lost
   usage or worse recovery. Report inconclusive comparisons as such.

Questions to measure:

- Compare [rotation policies](../architecture/ROUTING.md#rotation-and-member-selection)
  on the same eligible members. Measure waits, distribution and time to first
  useful output for independent and warm turns. Separately remove a required
  quota reading or part of the conversation. A faster choice that bypasses a
  cap, changes the purchase policy or loses the original owner is a failure.
- Measure startup, page reads, saves, pool switches, history sizes, first-output
  latency, refresh work, and lock waits. Optimize the measured path, not a
  guessed protocol or assumed cache-hit benefit. Qualify the existing native,
  renderer, snapshot store-lock and command-roundtrip samples on the installed
  build; distinguish refresh acknowledgement from completed work and isolate
  lock waits separately.
- Measure restart persistence needs for explicit provider backoff deadlines
  beyond durable quota-reset snapshots, using recorded provider clocks and scope.
  Analyze durations from the original normalization time when available, not
  storage/finalization timestamps; unknown observation times remain unknown.
  Keep credential ownership separate from disposable health and circuit hints.
  Any restore must preserve policy-only edits while rejecting expired evidence,
  replacement credentials and deleted/re-added members.

### Measure a conversation

Use the same model, tools and input for each policy. Compare the first and
tenth turns, then change worker or process and, separately, remove the source.
Test a portable turn and an owner-required turn separately. A refusal on
the latter is not a performance loss to optimize away. For each route record:

| Question | Evidence |
| --- | --- |
| What did the client supply? | `client_reference`: transcript, ID, or token plus required input. |
| Who holds usable state? | `upstream_state`: verify the provider reference separately from [local ownership](../../crates/relay-core/src/conversation.rs). A logical series may span members; replay authority cannot. |
| What went over the wire? | `history_delivery`: compare the decoded and encoded body at the peer for each physical send. Neither gzip nor a warm socket is a history delta. |
| Did the provider report reuse? | `cache_evidence`: compare [read and write counters](../architecture/USAGE.md#reported-usage-and-cache-evidence) independently. Missing is unknown; an explicit zero is measured. |

For example, [Grok Build OAuth through the CLI proxy](../../crates/relay-core/src/providers/partner/contract.rs)
uses `LocalReplay` on Desktop. The client can send `previous_response_id`,
but the [second upstream request](../../crates/relay-core/src/providers/keys/dispatch/desktop/continuation.rs)
is `Full`, not a provider-side delta. [Hosted](../architecture/CONNECTION_METHODS.md#partner-grant-policy)
does not expose that reference for Grok Build.

Report time to first useful output, completion rate, physical sends and
coverage together. Among replies with measured reads, distinguish the share
with a positive read from **total read tokens / total input tokens** for the
same sample. Report missing counts and undefined ratios, not a mean of
per-request percentages. Compare supplier cost per successful operation
including charged failures; mark it incomplete for missing prices or pending
settlement. Keep customer price and subscription estimates separate.

For local overhead, separate SQLite writer wait, execution and acknowledgement.
Compare the [same payload profiles as Hosted](HOSTED.md#isolate-a-bottleneck)
without its database or billing steps. Separate DNS, connect, proxy, TLS,
first byte and first useful output. Test cold and reused connections, idle
and absolute deadlines just before, at and after the boundary, slow readers
and concurrent WebSocket chains. Use controlled time for exact boundaries.
Changing proxy or credentials must not reuse another owner's transport.

## Maintenance

Change one dependency family at a time. Record the current lockfile and
platform, reproduce the affected check with a disposable profile, then repeat
after the upgrade and after a supported rollback. If storage cannot be read
or an old profile is rewritten unexpectedly, stop distribution and isolate
the migration before changing another platform.

- Qualify dependency health separately from audit exit status. Apply compatible
  fixes, verify affected paths and keep justified upstream constraints explicit.
- Upgrade Tauri/GTK and Linux keyring dependencies as tested platform changes
  that preserve credential-store compatibility.
- Keep profile/history recovery, Windows paths, partial cleanup, transactional
  bulk mutations, and concurrent policy edits covered by their owning checks.
- Keep current contracts, future work, user Help, and release history in their
  existing documents. Do not append investigation transcripts or completed
  implementation steps to this roadmap.

## Future connectors

Compare the [registered target](../../crates/relay-core/src/providers/connectors.rs)
with the [client's trusted sign-in methods](../../shared/frontend/accounts/sign-in/accountSignInMethods.ts)
and the host's current policy. A backend adapter alone cannot add a trusted
issuer, callback or menu entry. Test unavailable actions as well as successful ones.

| Existing path | First check | Next boundary |
| --- | --- | --- |
| [Codex, SIWC and Excel/BPS accounts](../architecture/CONNECTION_LIFECYCLE.md#desktop-account-sign-in) | Verify the selected grant, linked identity, expiry and permitted models. | Explicit pool admission, refresh and D2–D5 for each offered operation. Linked logins do not combine permissions. |
| [Partner OAuth](../architecture/CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth) | Exercise [registration and exchange](../../crates/relay-core/src/providers/partner/tests.rs) with synthetic inputs. Off must deny; verification-only must not save a serving credential. | Test [Desktop renewal, restart and revocation](../../desktop/src-tauri/src/local_pool/commands/connections/partner/lifecycle.rs). Count physical sends on Muse rejection. Compare [outgoing history](../../crates/relay-core/src/providers/keys/dispatch/desktop/continuation.rs) for a bound delta versus Grok replay, and encoded versus JSON bytes before assuming a cache hit. |
| [Subscription keys](../architecture/CONNECTION_LIFECYCLE.md#subscription-keys) and [metered sources](../architecture/CONNECTION_LIFECYCLE.md#api-keys-and-metered-grants) | Check exact endpoint, billing class and key replacement. Keep stale, absent and exhausted limits distinct. | With a counting paid alternative, verify [supply policy](../architecture/ROUTING.md#account-and-api-supply) before and after restart. Missing quota alone must never trigger a purchase. |
| [Personal GitHub and Copilot inventory](../architecture/CONNECTION_LIFECYCLE.md#personal-github-and-copilot-inventory) | Verify consent, expiry, read scope and disconnect. | Stop at inventory. A separate partner application is not this personal grant. |

For a missing implementation, follow [add a provider](../architecture/README.md#add-a-provider-or-sign-in-method).
Complete the existing path before adding another: test wrong identity and
cancelled login → protect and renew the grant → discover and explicitly
admit one model → run D2–D5 → revoke and prove zero new sends. If the grant
does not permit execution, stop before admission. [Hosted](HOSTED.md#qualify-one-additional-route)
requires a separate decision, not a copied Desktop switch.

- Qualify supported SIWC plan/quota telemetry before adding a quota reader;
  opaque token metadata and native Codex endpoints are not a compatible API.
  Unknown standalone quota stays `—`; a linked Excel/Codex reader supplies quota
  and available reset credits only, without moving generation to that method.
- SIWC local acceptance: authorize a real grant with user consent, verify catalog,
  text → tool call → result → next answer, refresh/restart/revocation and denied
  plan permission. Qualify Desktop WebView sign-in on supported platforms, including
  MFA/social-login restrictions, required proxy without hidden direct fallback,
  cancel/reopen and copy-link browser recovery;
  the provider documents system-browser sign-in, not embedded compatibility.
  Check the card's stable device profile across methods and restarts, separate
  per-method cookies/site data, draft cleanup on cancel, and trash retention versus
  permanent-delete profile cleanup.
  Test [WebSocket reuse and summary compaction](../architecture/CONNECTION_LIFECYCLE.md#siwc-transport-and-socket-reuse)
  on the intended installation. Both have implementations; neither implies
  native Codex compaction or Hosted qualification.
- Test [SIWC file import](../architecture/CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations)
  on a second host: before fresh sign-in, expect no refresh, discovery or
  pool admission. Separately exercise the [local account move](../../desktop/src-tauri/src/local_pool/account_move/tests.rs)
  with a lost acknowledgement. Require one active owner after recovery, no cookie
  export, and source profile cleanup only after confirmed commit.
  Moving ownership is not activating a copied grant on a second host.

Add subscription providers individually, with permission and evidence for
authentication, renewal/revocation, protected storage, entitlements, quota units,
usage, models, execution, and recovery. A generic API codec is not a subscription
connector. Kimi Code and MiniMax Plan already have quota readers; verify
their units, resets and plan-specific windows on the intended deployment
before claiming live parity.

## Claude Desktop connection

The [Windows proxy adapter](../architecture/APPLICATIONS.md#claude-desktop-proxy-settings)
already saves and conditionally restores native fields. Its
[status](../../desktop/src-tauri/src/launcher/connection.rs) describes
configuration, not observed traffic.

1. Recheck [write, conflict and reset](../../desktop/src-tauri/src/launcher/connection/tests.rs)
   against an existing supported profile. Refuse credentials before writing.
2. With a controlled proxy, observe sign-in, app and backend traffic separately.
   Launch normally with Relay closed; repeat after app restart and Windows
   reboot, then change the proxy and restore. Check unrelated apps and settings.
3. Distinguish saved from restart-required or confirmed only where the client
   supplies reliable evidence. A proxy probe cannot confirm the application route.
4. Verify the [launch bridge](../architecture/APPLICATIONS.md#application-proxies)
   separately on Windows, macOS and Linux with supported clients. Check authenticated
   proxies, VPN coexistence, external launch prompts, shutdown and unrelated apps.
   Validate ChatGPT, Codex streaming and Skydive separately; an accepted CONNECT
   is not client acceptance.

## Future application integrations

After the first Hosted release passes acceptance, expand application support
alongside the subscription-connector track. Reuse the shared execution core and
existing profile/recovery owners; qualify each application's supported versions
and direct-launch or pooled-API modes separately.

- Verify installation detection, connection/launch, authentication and the full
  text → tool call → result → next answer cycle on the supported transport.
- After an external switch, verify that automatic rollback keeps the newer
  sign-in and explicit restore returns the saved connection. Check that both
  preserve chats and unrelated settings.
- Establish supported models, reasoning controls, context limits, streaming,
  cancellation and restart behavior from that client's actual contract.

Publish only accepted modes. Keep new clients and subscription families
independent so an unqualified integration does not delay another qualified one.

### Evaluate a client improvement

These are candidates, not release requirements. First reproduce a gap in
an existing workflow. If the current behavior meets the check, keep it.

| Candidate | What would justify the change |
| --- | --- |
| Explain a route or switch | An operator cannot tell which constraint decided a specific attempt. Reuse [request records](../architecture/USAGE.md#request-records-and-retention) and distinguish a recorded reason from an aggregate. Do not reconstruct rejected candidates from the current pool or expose another user's traffic. |
| Quota pacing or notifications | [Remaining-value estimates](../architecture/USAGE.md#cost-estimates-and-remaining-quota) do not answer whether measured use will last until reset. Check evidence freshness, missing windows, external use and changed plans. A forecast cannot change admission or trigger a purchase. |
| Preview a client configuration change | Compare a redacted proposed change with the actual write and [recovery](../architecture/APPLICATIONS.md#connection-and-recovery). Handle a concurrent edit without overwriting it. Keep project defaults distinct from the selected account. |
| Derive a compatibility view from tests | Show the tested client, grant, wire, operation and build, including exclusions. A [matrix pass](../CONTRIBUTING.md#protocol-compatibility-matrix) cannot imply installed or live support. |
