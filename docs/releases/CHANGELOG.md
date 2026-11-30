# Changelog

[Russian translation](CHANGELOG.ru.md)

## [Unreleased]

Changes ready for review or merged but not yet released: [PR #102](https://github.com/F0RLE/zenith-relay/pull/102).

### Changed

- CLIProxyAPI account files can carry the proxy with explicit consent. Export
  uses the access token's issue time rather than the file creation time.

- Export all or selected saved proxies from Connections as a `.txt` list that
  can be imported again.

- Applications launched from Relay can use a saved proxy independently of pool
  routing and native sign-in. Authenticated proxies use a managed local bridge
  without exposing credentials to child processes. Connection status appears before account
  settings as a colored icon, with details on hover or keyboard focus. A proxy
  reachability check alone does not mark application routing as active.

- Sign-in opens inside Desktop on request; login notes retain their expanded
  state. Account exports let users choose sign-in methods and include a bound
  proxy explicitly; imports preview the proposed binding.

- Add the Hosted server and connected web interface: owner setup, passkey/OIDC
  access, device pairing, approved source transfers, customer keys and wallets,
  published pricing, bounded text execution, usage reports and operational
  diagnostics. Shared vault and device contracts also support Desktop pairing.

- Request details show the measured share of cached input; routing traces and stage
  timings stay in the diagnostic export. SIWC retains independent sockets when a
  chat switches models. Equally recent backup connections prefer the latest success.

- Update OpenAI migration guidance, localized Help and Desktop/Hosted acceptance
  requirements for model-specific request options, preserved reasoning and
  cache-write accounting.

- Manual account refresh keeps model discovery on the selected sign-in, including
  SIWC with linked Codex/BPS quota metadata. Rust resolves the quota source;
  refreshing from Connections or Pool does not change the selected route.

- Add per-application upstream protocol selection under Access → Applications.
  Auto retains native-first routing; manual choices use existing compatible pool
  routes. Dedicated application keys isolate settings, catalogs follow the choice,
  and retained continuations keep their route without restarting clients. New
  requests on open WebSockets pick up saved changes; in-flight retries keep their
  snapshot. Existing continuations survive protocol-filtered catalog changes
  with route recovery disabled, without bypassing scope or model revocations.

- Hide and block native Codex Images for known Free plans, with an OpenAI provider
  restriction explanation. Backend model availability controls pool admission;
  accounts with no available models have no Add to pool action. Text and removal
  of existing members remain available. Plan changes update routes in place
  without losing saved model IDs.

- Disable Excel/BPS Images by default because upstream availability is unreliable.
  Reject requests locally with a provider-unavailability explanation, preserve BPS
  text and Codex Images, and retain the adapter behind `experimental-bps-images`.

- Remove retired zbus 5 dependencies from Linux credential storage and instance
  IPC. Secret Service retains its existing account identifiers; Windows and macOS
  retain their native providers. Opening approved links and Relay folders uses
  the existing OS launcher directly instead of the broader opener plugin.

- Refresh Desktop, Hosted preview and shared-core dependencies, including the
  Rust toolchain, CI tooling and CodeQL library target. Remove the redundant
  Nano ID override. Keep `age` on its parallel security release while the newer
  stable branch pulls in RUSTSEC-2026-0387. WebSocket
  frame conversion preserves control payloads and close codes across the
  updated transport libraries; Codex authorization keeps its existing format.

- Route recovery continues waiting for a compatible quota-blocked owner even
  when other pool members cannot accept its conversation history. Switching
  recovery off releases the wait without another provider request.

- Hosted web-search streams accept optional final action metadata and additional
  sources while preserving earlier observations. Conflicting action data still
  fails with a specific nested field diagnostic.

- Claude Code tool catalogs no longer disappear on converted BPS requests when
  deferred tool search is enabled. File and shell tools remain callable, while
  unloaded tools, explicit catalog revocations and tool-choice limits stay enforced.

- Completed reasoning snapshots no longer fail BPS or converted streams solely
  because one snapshot omits the optional `completed` status. Explicit partial
  states are not promoted to completed; native reasoning and tool-result
  continuation stay intact.

- BPS terminal-validation errors retain the rejected field or stage in bounded
  diagnostics instead of collapsing into an unspecified upstream failure.
  Snapshot errors distinguish identity/index conflicts from field changes and
  preserve safe item-kind and value-shape details through JSON, SSE and history. Errors
  after streamed text no longer claim that no output was sent. Completion guards,
  reported usage and no-replay behavior remain intact.

- Overlapping SIWC turns briefly wait for their retained WebSocket instead of
  immediately opening a fresh connection. Conversation, memory and background
  work use separate session keys. Opt-in diagnostics distinguish a busy-session
  timeout from retained-slot exhaustion and report the local wait duration.

- Image usage no longer distorts aggregate text TTFT or token speed. Known
  per-image costs remain visible in charts, request details and pool payback
  even when the provider does not report image token counts.

- Overview cache-hit rates use paired input/cache measurements from physical
  sends, not logical request counts. Missing measurements are excluded;
  retries and failures without usage no longer hide
  measured rates or token traffic.

- Opt-in image diagnostics separate requested and sent options, provider-reported
  metadata and bounded output-header dimensions. Size mismatches remain
  observational: no resizing, extra generations or retry changes. Image data,
  prompts and URLs are excluded; detail uses existing diagnostic retention.

- Image API-equivalent costs now use parsed text/image/cache rates, including
  separate SVG authoring. Request details itemize the estimate; account totals
  retain repriceable image usage after history retention. Unknown components
  stay unpriced. Image timing shows total response duration.

- Image failures with generated output or SVG work are not replayed on another
  participant or after token renewal. Capability errors no longer match echoed
  request fields, and edit
  inputs cannot silently discard a conflicting file reference. SVG rendering
  cache remains recorded separately and does not infer unknown authoring cache.

- Image requests preserve multipart prompt whitespace, accept nullable defaults,
  and reject invalid model/response-format types without dispatch. Empty base64
  no longer hides or replaces a valid provider URL. The image SSE size limit
  applies per event, not to combined network chunks.

- Image telemetry separates text/image output and retains SVG authoring usage
  without double-counting repeated snapshots. Native Codex edits accept uploaded
  markup overlays and normalize generation-named SSE events to edit events.
  Requests combining a mask and markup fail before an upstream send.

- Native Codex image participants expose Sunburst and Flare 2.5/2.6 from one
  shared-core catalog. Requests without a model default to 2.6 Sunburst; explicit
  models are not substituted. URL-compatible image responses retain SVG/GIF
  media types, and multipart GIF frame settings reach the upstream as numbers.

- Provider sign-in, credential renewal/checkpoints, quota/model monitoring,
  account import/removal ordering, route/membership policies and optional reset
  redemption now run through shared-core services. Desktop supplies storage,
  locks, windows and event adapters. OAuth exchanges have a durable single-use
  claim, and canceled attempts cannot save a late token result. Shared-host tests
  do not imply Hosted server availability.

- Repository layout groups Desktop under `desktop/`, the Hosted preview under
  `hosted/web/`, and bundled model policies under `crates/relay-core/catalog/`.
  Build scripts, CI and contributor guides use these paths.

- SIWC socket continuation tolerates clients omitting output-only `created_by`
  provenance without resending unchanged history. Content, tool identity and
  unknown extensions remain exact. Socket reset diagnostics distinguish changed
  credentials from a new authorization incarnation using the same credential.
- Weekly-capacity charts show measurement points without calibration markers or
  range bands. Tooltips retain the estimate range and show the observation time.
- The source editor refreshes committed details when a later API-key replacement
  fails, while preserving the key draft and original error for retry.
- Setting switches wait for their own save before accepting another change.
  Failed saves restore the acknowledged value; unrelated controls remain usable.
- Retrying a ChatGPT memory-model read waits for the current saved value before
  allowing edits, preventing a delayed read from overwriting a newer selection.
- Account cards show combined retained usage and payback across linked Codex,
  Excel/BPS and SIWC connections in a single summary. Pool totals count each
  account's shared history and purchase cost once, including inactive connections.
- Automatic rotation preserves a warm chat's primary connection above 10% fresh
  remaining quota. At or below that threshold, quota-only switching requires a
  ten-percentage-point lead. Successful load spillovers follow the same ownership
  rule; new-chat expiry priorities, capacity and availability checks stay intact.
  When the primary hits a quota or rate limit, a text chat can reuse its warm
  SIWC backup instead of switching again for a higher linked quota estimate.
- Automatic rotation uses speed preferences after 20 measured successful requests
  per member and route within ten minutes, preserving normal rotation and warm
  chats while the latency history is insufficient.
- Pool rotation policy edits and card ordering are now owned by the backend.
  The interface displays acknowledged settings and backend priority, including
  fresh subscription-expiry groups, while preserving all rotation modes and
  chat affinity. Lightweight activity refreshes also update the displayed order.
  The rotation editor places strategies in a left sidebar, with an Expiring first
  option for exact subscription deadlines. Member icons show status in the row's
  leading segment; inputs and reorder buttons share the row surface. Preset
  shortcuts remain removed and saved member settings are preserved.
- Optional snapshot/command timings, route explanations and BPS catalog details
  now follow the existing Debug switch before collection or persistence. Disabling
  Debug cancels queued performance samples; recovery breadcrumbs and errors remain
  available. Client-auth observation backs off stable/idle checks, and unchanged
  usage storage waits for retention deadlines instead of running minute-by-minute
  maintenance transactions. Request accounting remains active outside Debug.
- Debug mode explains pool rotation in the existing Operations logs under
  `pool-rotation`: candidate eligibility, fixed-snapshot fallback order, expiry,
  resets, load and weights. Debug-off requests collect no rotation snapshots;
  bounded background logging redacts identities and preserves live scheduling.
- Automatic rotation prioritizes the nearest three-day subscription group for
  independent requests, including low-quota members with neutral spending
  pressure, and balances load within the group.
  Fresh reset inventory affects request shares only while its weekly automation
  is enabled. Generation-route degradation alone no longer hides reset budgets
  or blocks automatic quota reset checks; authentication and redemption guards
  remain enforced. Linked native readers supply verified deadlines and reset
  actions for the selected pool connection; cache ownership and availability
  gates stay intact.
- SIWC continuation diagnostics distinguish the completed item kind, known
  execution/action fields and bounded unknown-field changes without recording
  private names, content or hashes. JSON key order and truncated field proofs
  do not invent additions or removals. Strict replay validation is unchanged.
- SIWC automatically omits valid client output-token caps, including converted
  Chat Completions, Messages and Gemini caps. The compatibility switch is removed;
  actual omission remains visible in diagnostics. Null means no cap, malformed
  limits are rejected, and other routes retain their existing limit handling.
- Buffered account responses reconstruct sparse output in index order, without
  duplicating completed tool calls. Conflicting, gapped or malformed snapshots
  are rejected; replay checkpoints distinguish omitted terminal fields from
  invalid shapes and conflicting response identities. Full terminal snapshots
  cannot rewrite or drop completed output or hide conflicting duplicate items;
  completed reasoning ciphertext keeps its precedence.
- Repeated completed-output snapshots no longer consume replay capacity twice.
  Sparse output with missing or ambiguous indices cannot establish SIWC
  continuation; complete terminal snapshots remain authoritative.
- SIWC continuation recognizes omitted/null optional call fields without resending
  unchanged history; non-null execution and encrypted data stay strict. Idle
  sockets remain available for up to 30 minutes, with oldest-idle eviction at the
  32-lane bound and the existing connection-age limit. Diagnostics distinguish
  execution/encrypted-argument changes without recording values.
- SIWC sockets no longer retain continuation state from a response carrying a
  provider error or rejected serving model, even if its terminal says completed.
  Original failure handling and no-replay guarantees remain unchanged.
- A completed SIWC warmup can start generation without new history, sending an
  empty same-socket delta instead of resending the prefix. Explicit `prewarm: false`
  and delivery-only obfuscation settings no longer force full-history payloads;
  their wire controls and unknown or malformed settings remain unchanged.
- SIWC continuation tolerates known client-only metadata and request-tracing
  changes, plus omitted/null/empty reasoning content, while preserving strict
  nonempty content, identity, tool-result and unknown-extension checks. Optional
  diagnostics identify mismatched output fields without storing item values.
- SIWC request controls are checked before route selection. Output-token limits
  and sampling settings use a compatible pool route without being discarded;
  continuation ownership and replay remain validated. SIWC-only incompatibilities
  identify the unsupported parameter before dispatch.
- Background requests show a status-colored robot in the status column and retain
  the actual pool member. Their origin no longer overrides a failed execution result.
- SIWC cards use the existing status indicator to warn about exhausted or stale
  linked quota, with source details in its tooltip. SIWC's own availability and
  quota failures remain authoritative.
- SIWC text generation uses upstream WebSockets exclusively. Verified continuations
  send only new items; independent turns use isolated full-history sockets.
  Connection failures return errors instead of falling back to HTTP. Explicit
  warmup, account/grant isolation and actual transport diagnostics are preserved.
  Completed streamed items preserve continuation when the terminal output is sparse
  or its reasoning snapshot differs. JSON key order does not invalidate matching
  history or settings. Fresh sockets report a bounded reset reason.
  Idle sockets service peer heartbeats and send bounded control-only pings.
  Codex reasoning replay may omit a completed status without breaking continuation;
  full-history sends distinguish the specific failed continuation check.
  Absent and null reasoning content and documented nullable item defaults compare
  equally, preserving the same socket across tool results and subsequent turns
  without changing full-history payloads or relaxing content and identity checks.
  Image-generation routes keep their existing transport, and text requests retain
  image inputs.
- SIWC account and pool cards show reset credits from a usable linked Codex/BPS
  connection. Manual redemption uses that connection without switching the
  selected SIWC route; confirmation keeps SIWC app limits distinct.
- Terminal WebSocket connection failures finish a bounded close handshake,
  preserving their error response when control frames are still pending.
- Native WebSocket sessions and HTTP fallback no longer overflow worker stacks
  during generation, conversation continuation, or recovery.
- Updated the Desktop `rustix` dependency to its compatible memory-safety fix.
- Build diagnostics and Codex qualification read through stable file handles;
  selected profile/catalog reads enforce byte limits on the opened files.
- Request and send history share immutable diagnostic snapshots. Detailed
  route/cache/context observations expire after seven days while core history
  keeps its 30-day window and lifetime usage totals remain available.
  Existing records compact in bounded background batches.
- Build cleanup supports `--incremental` to reclaim Rust incremental caches
  without deleting compiled dependencies or release executables.
- Saved account methods remain selectable when a card has an older route snapshot.
  Switching back to a linked Excel/BPS connection reuses its saved grant instead
  of starting another sign-in or reporting a duplicate association.
- Switching from an older SIWC registration can reuse an Excel/BPS connection
  already associated with another registration of the same account. Protected
  identity checks cover every retained grant; the group keeps one pool member
  and prefers a usable grant when returning to SIWC.
- API-source refresh distinguishes incomplete discovery from successful updates.
  Pool refresh preserves manual model lists.
- Image requests can opt into a longer response-header wait with
  `ZENITH_RELAY_IMAGE_HEADERS_TIMEOUT_SECONDS` when the general HTTP header
  timeout is enabled. Text requests and already-started response streams keep
  their existing timing policy.
- ChatGPT snapshot capture detects connection-file edits made during native
  credential reads, returning a retryable conflict instead of saving mixed state.
  Current files remain untouched; unused fallback-file edits or non-UTF-8 content
  do not block capturing the selected keyring sign-in.
- Automated HTTP/2 transport checks cover certificate-verified TLS/ALPN and
  source-specific CONNECT proxies, including physical-send accounting, retry
  budgets, HTTP 429 failover and unavailable proxies without direct bypass.
- Streaming requests retain reported usage when cancelled before the first output
  and client-stream handoff, for both native and converted routes. Accounting
  remains active with debug diagnostics disabled, without inventing a first-token
  time, repeating a send, or keeping the cancelled route reserved.
- Cancellation of buffered account/BPS responses now retains usage already
  reported in complete SSE frames, including before first output and during
  discovery. Updates stay bound to the pending physical attempt and preserve its
  dispatch clock; missing counters remain unknown and no extra send is recorded.
  Native usage snapshots also retain reported cache-write input tokens.
  Buffered usage tracking keeps the native snapshot off nested request stacks,
  preventing stack overflow during WebSocket-to-HTTP fallback.
- Account-only compact, search and wake requests retain an already dispatched
  attempt when cancelled before upstream headers or while reading the buffered
  response. They share the ordinary request-lifetime owner and preserve unknown
  consumption, completed-response accounting and the original dispatch budget.
  Their responses also expose the Relay request-ID correlation header.
- Cancellation before stream handoff or during retry recovery now records the same
  HTTP 499 client-disconnected outcome as ordinary streaming cancellation, keeping
  reported partial usage and unknown consumption distinct. Preceding provider
  failures retain their own attempt status and usage.
- Buffered text-generation responses include the Relay request-ID header already
  available on streams, allowing exact correlation with request history while
  preserving provider IDs and native response bodies.
- Added opt-in installed Codex tool-cycle qualification through a generated
  catalog and the actual Relay gateway. It checks catalog adoption, exact effort,
  one audited MCP execution, two physical sends, complete multi-part tool output
  and terminal usage, using isolated temporary state and loopback-only fixtures.
  A separate explicit-consent mode qualifies one selected live profile/model/effort,
  retaining dynamic call identity and complete results. Its observer forwards SSE
  incrementally and reports stream, client-cycle and between-turn timing; the
  working profile and application remain unchanged.
  A parallel scenario validates two independently audited functions, their namespace
  identities and distinct grouped results. Duplicate audits block further generation;
  swapped results and unrelated executable output cannot produce a passing check.
- Claude Desktop catalog preparation on Windows resolves the registered package
  and reads its publisher version in one bounded helper instead of two. Exact
  package identity and selected-binary checks remain in place, with fresh metadata
  on each eligible refresh and no client launch.
- OpenCode recovery accepts connection edits made outside Relay, preserving newer
  providers, selections and preferences, including removed preferences. A missing
  config restores the saved selection. Successful recovery consumes its snapshot
  even after manual disconnection; invalid files keep the recovery record.
  JSONC comments no longer join tokens or conceal unfinished comments and empty
  comma entries. Unmergeable provider settings and inconsistent recovery records
  remain untouched. Observed concurrent config/snapshot edits return a conflict;
  failed writes preserve the recovery record for retry. Oversized files and
  symbolic links are rejected before recovery; new snapshots are written atomically.
- Client-catalog refreshes retain independent Claude Desktop, OpenCode and Codex
  outcomes. A failed client cannot hide Codex's restart requirement, and a Codex
  success leaves other client errors intact. Client/code/time warnings survive
  restart without storing private error messages. Late background results cannot
  restore errors after a successful reconnect or clear newer failures and restart
  requirements; unaffected clients still retain their own results.
- Concurrent client-catalog warning updates keep their in-memory and persisted
  order aligned, preserving unrelated settings and the warning state after
  restart instead of publishing it before its storage transaction.
- Source discovery recognizes published `endpoints` lists and `/api/v1` protocol
  paths. A declared native Responses route is selected before conversion, keeping
  native request fields intact; endpoint pins and explicit exclusions still apply.
- Malformed models.dev, OpenRouter or LiteLLM reference-catalog rows no longer
  replace valid cached models or reasoning efforts. The previous source remains
  available as stale across restart while independent metadata sources refresh.
  Individual and combined model limits reject replacements atomically, retaining
  the previous snapshot and disk cache. Oversized cached combinations refresh at
  startup without exposing a truncated catalog.
- WebSocket initial-rejection errors retain normalized retry deadlines through
  retry selection, preserving provider/account origins and subscription-reset
  ownership in the final error.
- Provider retry windows no longer restart when failures are settled later.
  HTTP, streaming and WebSocket paths retain the normalized deadline and its
  observation time; HTTP `Retry-After` reflects the remaining wait. Deferred
  discovery compares absolute deadlines instead of unrelated relative delays.
- Provider reset timestamps retain millisecond precision during cooldown
  normalization, including resets less than one second away. Local recovery
  floors remain separate from provider deadlines.
- Diagnostic error codes redact recognized token and API-key forms while keeping
  canonical error labels readable.
- A missing optional subscription expiry returned as JSON 404 is recorded as an
  informational observation. Authenticated metadata and the retry pause are
  preserved; primary-check failures and authorization/challenge refusals retain
  error diagnostics. The probe's fixed operation name remains readable in logs
  and interrupted-stage markers while identity details stay redacted.
- Localization build configuration uses the maintained TOML parser instead of
  `basic-toml`; dependency checks match immutable Git revisions to the lockfile.
- Desktop builds pin an upstream macro-compatibility fix, removing the Rust
  future-incompatibility warning while preserving Codex authorization encryption.
- Frequent snapshot measurements no longer evict startup, navigation and command
  timings from local performance history. Per-metric limits preserve those
  observations within the existing 30-day and 2,048-row bounds.
- Claude Desktop accepts profile edits made outside Relay. Reconnection preserves
  unrelated preferences, background refresh leaves external changes alone, and
  recovery retains edited profiles and renamed entries instead of blocking them.
- Added an offline HTTP/2 retry check that compares physical sends with recorded
  attempts and configured retry limits, without opening Desktop or loading saved
  connections. It also runs directly from the installed executable.
- Local performance diagnostics now distinguish saves, configuration/route
  switches and refresh commands, including failed operations, without recording
  their arguments, results or error text or waiting for the diagnostic write.
  Native snapshot diagnostics separately retain time spent waiting for the local
  store lock, including fast reads, without counting it twice in preparation time.
  Preparing snapshots no longer blocks asynchronous command processing while
  waiting for that lock; cancellation preserves the existing worker bound.
- Reduced writer-lock contention when loading quota cards and weekly-capacity
  charts, preserving committed-data snapshots and usage-report revision checks.
- Malformed Responses history statuses now report `input.status` before
  conversion instead of disappearing from the forwarded request.
- Gemini `includeThoughts` now converts through the shared thinking-display
  policy, preserving exact effort/budget, provider defaults and full tool-turn
  state in JSON/SSE. Unsupported summary generation reports the incoming Gemini
  parameter instead of producing an incomplete Messages thinking control.
- Removed the unused Responses-only pool-scope alias, retired protocol-suffixed
  candidate-ID remapping, and the obsolete local Free-plan error across model
  discovery, account/import UI, translations and Help. Current candidate IDs,
  stored account data and recovery migrations remain intact. Obsolete model
  reference caches are rebuilt from the current sources.
- Messages conversion accepts the exact keep-all thinking-context policy and
  honors `thinking.display` in JSON and SSE. Omitting visible thinking preserves
  effort/budget, usage, tool ordering, portable Chat reasoning and original
  upstream state in the scoped checkpoint;
  unsupported context edits and foreign signatures still fail explicitly.
- Removed old rotation-policy UI/IPC branches and the duplicate `in_order`
  runtime mode. Stored policies migrate to canonical `round_robin` without
  changing inventory or controls. Usage previews use only current exact-query
  keys; native history and account/profile recovery migrations are preserved.
- Claude catalog refresh skips external version checks when neither the current
  models nor the owned profile need model identity mapping. Existing identity
  profiles retain the same unknown-version protection.
- Removed unused image-routing runtime options and retired model-picker fallback
  fields from the backend, desktop snapshots and frontend. Codex key lookup no
  longer accepts the retired `zenith` provider ID. Claude profile ownership uses
  the current UUID and complete gateway settings; unmanaged profiles are preserved.
- Claude Desktop 4.29.0+ profiles use version-neutral routes and `behavesAs`
  for catalog-verified Claude identities with supported effort levels. Unknown
  client versions preserve existing identity profiles; recovery reclaim verifies
  the exact identity. Retired `claude-zenith-` and `claude-fable-5-zenith-` aliases
  no longer resolve pool models.
- Claude Desktop profiles use streaming-compatible Messages routes and scoped
  effort evidence, including source-only enums narrowed by captured pool policy.
  Reference exclusions remain binding. Successful empty catalog refreshes clear
  stale owned model entries while preserving credentials and recovery; initial
  connection still requires a usable model.
- Converted Messages history validates system-message placement and text content
  before lowering tool changes. Consecutive system messages keep their order
  and valid tool updates; malformed instructions no longer become accepted or
  disappear on another API. Native forwarding remains unchanged.
- OpenCode pool profiles honor endpoint-scoped context/input/output ceilings and
  preserve smaller custom windows. Sparse UI catalog merges retain route limits.
  Pool connections and refreshes derive features,
  efforts and limits from streaming-compatible members only. Direct connections
  choose a usable native SDK binding instead of an explicitly non-streaming
  preferred endpoint; unsupported protocols cannot reappear during refresh.
  Confirmed route controls fill unknown reference fields without overriding
  exclusions. Source-only effort lists honor the same captured pool policy;
  empty intersections cannot restore reference or SDK variants.
- Codex live catalogs use key-scoped Responses routes without an explicit streaming
  exclusion. Models that cannot stream stay in generic inventory but leave the
  Codex picker. Context bounds, efforts, speed modes and image/tool flags use the
  same eligible routes; endpoint declarations cannot override reference exclusions
  or invent parallel-call support. Managed reasoning placeholders also honor key
  prefixes and the request's streaming mode.
- Direct Codex profiles honor their exact Responses endpoint's tool/image
  exclusions, effort levels, speed modes and token ceilings. Desktop context
  policies preserve route-scoped input/output limits when generating profiles.
  Successful empty catalog refreshes remove stale managed entries without changing
  authentication or profile configuration; failed reads preserve the saved catalog,
  and initial connection still requires compatible models.
- Pool catalogs preserve endpoint feature exclusions and effort intersections
  instead of replacing them with model-wide flags. Alternatives combine only
  within their model/client/upstream scope; unavailable or excluded members cannot
  restore a capability. OpenCode profiles omit unsupported image input without
  discarding independently declared PDF or other media support.
- Direct OpenCode profiles honor endpoint tool/reasoning exclusions and advertise
  only the reference/route effort intersection. Runtime and client catalogs share
  the typed generation-control projection, so explicit route denials no longer
  leave optimistic feature flags behind. Unknown controls do not invent defaults,
  and source declarations cannot override reference exclusions.
  Explicitly disabled reasoning keeps standard SDK effort variants disabled too.
- OpenCode direct profiles respect the selected source endpoint's numeric token
  ceilings without changing model-wide metadata. Refresh preserves smaller custom
  windows while preventing older larger limits from overriding current bounds;
  generated input/output limits fit the configured context. Interactions-only
  sources no longer appear usable by an SDK that does not support that protocol.
- Repeated upstream `Retry-After` fields retain the longest valid recovery delay
  instead of depending on header order. Decimal overflow no longer discards a
  valid delay; signed and comma-combined values remain invalid. Token-count errors
  also exclude ambiguous and connection-local retry fields from client responses.
- Native HTTP forwarding preserves repeated permitted response headers in order.
  Request and response forwarding share credential and connection-option filters;
  opaque bytes cannot hide connection-local fields. Ambiguous singleton response
  headers are omitted while Relay-generated JSON/SSE content types remain intact.
- HTTP and WebSocket reject repeated JSON fields before routing instead of
  silently accepting the last value.
- Partial mixed-protocol catalog refreshes preserve the failed binding's previous
  models and evidence while accepting complete successful reads. Failed empty
  bindings remain retryable without exposing unrelated models; partial results
  retain an error status and clear it after recovery. Canonical-root resolution
  no longer mixes catalog evidence from different API paths.
- Messages and Gemini source catalogs collect all pages before accepting models,
  prices or endpoint evidence. A later-page failure discards that binding's partial
  result; cursor loops, oversized reads and unsupported pagination remain bounded
  errors rather than truncated catalogs.
- Malformed source catalog rows reject the affected catalog read instead of being
  silently discarded. Failed refreshes retain saved models, bindings, prices and
  capability evidence; genuinely empty catalogs still clear current discovery.
- Source catalog refresh and reload preserve explicit endpoint and feature
  exclusions. New discovery replaces its own evidence without overriding
  retained manual restrictions.
- Cancelling account or Usage export keeps the action available without reporting
  a saved file. Account export retains its description for retry and no longer
  reloads the runtime snapshot after copying or saving.
- Converted Messages requests preserve ordered system instructions on routes
  with explicit support, including JSON/SSE tool continuations. Unsupported roles
  and placement remain explicit errors instead of being moved into the root prompt.
- Request diagnostics distinguish provider retry/reset deadlines and their
  model or account scope from configured recovery delays. Usage history retains
  this evidence and its original observation time, when known, without restoring
  old health hints as restart admission rules. Support reports include both
  timestamps with anonymized model references.
- Native WebSocket-to-HTTP fallback retains repaired history, one-shot recovery
  state and the shared dispatch budget. Slow optional handshakes preserve their
  selected pool member and a single rotation step.
- Account-only attempts now record explicit outcomes for completion, errors,
  candidate failover and interrupted bodies. Exhausted repairs retain one logical
  request identity and the usage reported by each physical attempt.
  HTTP and account-only controllers share retry/continuation state, keeping
  prepared continuation facts, exclusions and one-shot repair guards together.
  HTTP selection, dispatch and JSON/SSE response stages borrow that state
  throughout repairs and candidate failover.
- Runtime provider state has separate owners for API sources, accounts and
  metadata, preserving existing locks and cache lifetimes. In-place model-policy
  updates retain provider evidence, callbacks and shared continuation stores.
  Policy-only edits preserve the listener and dispatched streams; quota reset
  evidence remains separate from volatile recovery hints during reconstruction.
- Concurrent API-source policy edits keep routing rules and configured recovery
  delays from the same update. An invalid source batch leaves both unchanged.
- Native WebSocket timing notifications no longer delay behind response setup,
  contaminate token usage, or prevent safe pre-output history repair. Available
  backend measurements stay bound to their active response, including concurrent
  lanes; late or unmatched measurements cannot be adopted by another turn.
- Late responses after a new OAuth login cannot change its health or quota,
  expire its access token, or complete its pending automatic wake. This also
  covers reused token generations and identical credentials. Request usage
  remains recorded; authorization ownership stays out of exports.
  Finishing or cancelling an old request releases its slot without applying
  cooldowns or recovery observations to the replacement login. Authorization
  retries remain bound to the credential used by their latest actual send.
- A delayed OAuth refresh cannot mark a removed-and-readded account unhealthy
  or require the new login to sign in again. Runtime preparation uses the
  replacement credential once before dispatch, while current invalid grants
  retain their sign-in requirement. Replacement expiry checks include time spent
  waiting for renewal, so an expired credential cannot appear fresh against an
  earlier preparation timestamp.
- Native WebSocket lanes can overlap on one upstream socket from the first
  dispatch, before any upstream output, with separate usage and capacity ownership.
  Same-lane requests remain FIFO; the default lane counts toward the 16 active-response limit. Retries and
  route changes drain sibling requests before replacing their shared socket.
  Connection loss settles every active request without replaying uncertain work.
  Pre-output repairs retain their one-shot state across reconnects; reported setup
  usage survives interruption. A sequential HTTP handoff preserves deferred retries
  and queued work. Failed requests and exhausted repairs leave the client connection
  usable on the default lane too; unrelated active lanes keep their own output
  and usage. Connection-wide errors still settle every active request.
  A queued fork replays its original parent after eviction, rather than adopting
  newer source-lane history.
  Credential renewal keeps active responses flowing; its failure stays scoped
  to the waiting request. Disconnect releases its reserved slot while rotated
  credentials finish saving. Reauthentication validates continuation history
  before opening a replacement socket.
- Pool cards place exhausted weekly quota after temporary five-hour waits.
  When both quota windows are empty, the runtime waits for the last required
  reset; a missing reset remains unknown instead of implying early recovery.
- Model catalog failures no longer mark an otherwise healthy account unavailable.
  Saved catalog-only failures recover on load while retaining model inventory,
  quota, credentials and pool settings. HTTP 404 now has a specific explanation;
  authentication failures and actual account or quota blocks remain enforced.
- Native WebSocket continuation tracks the latest response per lane. Sequential
  forks reuse the same upstream socket and preserve the source branch, including
  connection-local incomplete responses. Named terminal failures leave the
  socket usable; replacing it clears all lane-local state.
- WebSocket clients can run independent lanes concurrently through the HTTP
  bridge when upstream WebSockets are disabled. Same-lane requests remain FIFO;
  failed lanes leave other answers running, and disconnect cancels active work
  without starting queued requests.
- Native WebSocket events identifying another lane or response no longer replace
  the active answer, alter its recorded usage, or trigger a retry for that answer.
- Back-to-back WebSocket requests wait in a bounded FIFO queue instead of
  interrupting the active answer, including HTTP fallback. Queue overflow leaves
  the current answer running; disconnect discards unstarted requests.
- Invalid WebSocket requests and unavailable continuations leave the connection
  usable and preserve queued valid requests. Unsupported controls keep the active
  answer running; HTTP fallback advances after a pre-output rejection without
  resending the rejected request.
- Keyboard tooltips stay visible when focus scrolls their control into view;
  scrolling the control out of view dismisses the hint.
- Automatic sign-in checks submit-input values and accessible button labels
  before filling and again before submission, leaving account creation, recovery
  and authorization actions to the user.

- Connections and Pool show consistent account availability, including temporary
  cooldowns and retry countdowns, while retaining error details.
- Requests rejected because continuation state is unavailable, including
  compaction and WebSocket requests, appear once in request history as local
  failures, without provider usage or account penalties.
- Adapter preparation rejections on account routes, including unsupported
  compaction and incompatible SIWC context, retain their error details in request
  history without counting each skipped account as a failed provider request.
- With debug enabled, BPS attachment details separate authorization, validation
  and upload/cache waiting, with counts for uploads, reused images and existing
  file references.
- Automatic weekly resets preserve saved resets while compatible pool accounts
  have ordinary quota, account for reset expiration and imminent natural recovery,
  and verify restoration before another automatic redemption. Manual reset remains available.
- Provider `budget_reached` ends the request with a distinct session-budget
  error, preserving known usage without retries or account rotation.
- Debug WebSocket details identify connections reopened after authorization
  changes, including a new login with an unchanged bearer token.
- Streaming replies remain incremental when a compatible upstream omits or
  mislabels its SSE content type. JSON replies and structured-output validation
  retain their existing behavior.
- Debug request details show the start of upstream reasoning separately from
  first-output timing, without changing retries, routing or account availability.
- Native account requests retain scoped turn state returned with upstream errors.
- Enabling web search on a reused native account WebSocket opens a compatible
  connection with retained history instead of sending an unsupported continuation.
- Unsupported interruption controls leave an HTTP-bridged reply running and
  return `response.interrupt.failed`; real disconnects still release the request.
- Native account generation preserves the client's output-token limit over HTTP
  and WebSocket, including full/Lite continuations. Compaction keeps its separate
  request-field rules.

## [1.1.5] - 2026-11-03

This update adds Claude Desktop pool profiles, shared protocol conversion, and
recoverable account deletion. [Release changes: #84](https://github.com/F0RLE/zenith-relay/pull/84).

### Changed

- Automatic rotation considers availability, load, fresh quota and session
  affinity; manual rotation follows the saved eligible-member order. Request
  details explain cache-affinity decisions without exposing account IDs or keys.
- Login notes survive reauthentication. New OAuth accounts join the pool only
  when selected; failed profile switches restore the previous session.
- Request details identify Account, Provider or Relay errors, HTTP/WebSocket
  transport and API-equivalent costs. Missing prices remain unknown.
- Excel / Basis Points imports preserve allowlisted provider client headers
  across token refresh and reauthentication; attachment caches remain credential-scoped.
- BPS prioritizes core coding tools and bounded catalog lookups while preserving
  history, reasoning and current tool permissions.
- Encrypted-history errors explain profile/key recovery. Rebuilding or restarting
  Relay cannot recover a lost encryption key.
- Conversion preserves coding-tool text and supported developer/system instruction
  order, including JSON-looking file contents and command errors sent to Gemini.
- API sources support native Messages/Gemini token counting. Responses web search
  can use Claude Messages with citations, domain allowlists and approximate location;
  unsupported controls return explicit errors.
- Experimental HTTP/3 uses a background probe for direct HTTPS requests; cold
  or unsupported routes keep TCP. Proxies and native WebSockets are unchanged.
  `ZENITH_RELAY_HTTP3=0` disables it; submitted generations are not replayed.
- Repeated optional WebSocket handshake timeouts temporarily prefer HTTP on that
  route, avoiding repeated connection delays without changing retry eligibility.
- Weekly remaining estimates use workload-matched measurements, count linked
  connections once and show `—` without enough evidence. Overview adds history,
  spread and reset markers; Usage filters preserve lifetime account payback.
- Temporary BPS access failures preserve Codex catalog compatibility; a successful
  access refresh restores available models without restarting Relay.
- Account HTTP, compaction, WebSocket and managed Codex profiles default to full
  Responses. Explicit client Lite requests remain supported.
- Help and interface text are shorter; narrow cards, table headings and keyboard
  focus remain usable with wider system fonts.

#### Performance

- Reduced duplicate history, catalog and stream processing while retaining
  validation, continuation ownership and exact request contents.
- Pool and Connections avoid redundant work in hidden windows; countdowns catch
  up on return, and language, quota and routing changes still apply immediately.
- Usage loads reports and forecasts with less repeated database work. Startup
  and deferred pages share assets within the existing bundle-size limits.

#### Connections and account cards

- Request timezone now follows the assigned proxy automatically, without account
  pickers, global switches, manual bindings or a default New York fallback.
  Shared background jobs discover exits independently of the UI, refresh before
  the 15-minute expiry and pace failed lookups. Requests never wait for location;
  unknown/stale evidence leaves client fields intact. Legacy controls are removed
  on startup; newer observations update proxy cards through coalesced events.

- ChatGPT account settings briefly explain Codex sign-in for phone control and
  clarify that requests still use the pool.

- The Images only badge appears only in Pool and its member picker.

- Connection account cards now match Pool card typography, header spacing and
  quota-bar thickness.

- API-source and proxy bulk actions now replace search and sorting inline, like
  account selection, instead of adding a row that pushes cards down. Clearing
  selection restores the previous search and sorting controls.

- Proxy speed tests now queue in click order instead of rejecting concurrent
  requests. Cards distinguish waiting from measuring; waiting does not consume
  the measurement timeout or compete for download bandwidth.

- Local account cards can explicitly group Codex, SIWC and Excel/BPS authorizations
  and select one route from Accounts or Rotation. Credentials and quota remain
  independent; switching preserves pool weight/concurrency and waits for idle routes.
  Association checks the whole group; SIWC does not prove a shared workspace or allowance.
  Account-targeted automations follow route changes atomically with model validation.

- Codex, ChatGPT/SIWC and Excel / Basis Points remain separate
  sign-in methods. Zenith export/import preserves the issuing client and SIWC
  registration; imported SIWC requires a fresh sign-in before joining the pool.
  SIWC uses verified registrations, protected rotating tokens and public Responses
  HTTP/SSE. SIWC is experimental; unsupported capabilities return explicit errors.
- SIWC opens in Relay's Tauri sign-in window with an isolated profile and the
  existing proxy controls. OAuth callback checks and cancellation remain in Rust;
  copy-link browser recovery stays available.

#### Protocol adapters and Excel / Basis Points

- Responses, Chat Completions, Messages and Gemini Generate Content share one
  conversion pipeline. Supported tool identities, schemas, media, citations and
  parallel-call controls survive; unsupported semantics return explicit errors.
  Native forwarding retains provider extensions, precise numbers and permitted headers.
  ([1f64175](https://github.com/F0RLE/zenith-relay/commit/1f64175))
- API-key sources can explicitly use native Gemini Interactions JSON/SSE.
  Generate Content support does not grant Interactions access; agents, background
  jobs, retrieval, conversion and incompatible OpenCode SDKs remain excluded.
- Native Gemini continuations retain owner/key/model/history checks and late usage.
  Provider cache references and hosted tools remain native-only.
- Converted routes support client-executed Responses tool search and base64 PDF
  inputs. Responses/Messages also support PDF URLs and PDF tool results; provider
  file IDs and unrepresentable citation controls require native routes.
- Initial Claude system attachments retain supported instruction order. Reasoning
  menus/reports use actual effort or budget, including `xhigh`; available public
  summaries preserve native state without fabricating another provider's signature.
- Excel/BPS supports function/custom tools, tool-result images, search results and
  collaboration attribution. Text is streamed; tools are released only after
  terminal validation against current permissions and original schemas.
  ([#84](https://github.com/F0RLE/zenith-relay/pull/84))
- Large BPS catalogs load descriptions and schemas through bounded local lookups.
  Details show loaded schemas and lookup usage; this does not replace native tool search.
- Tool continuations survive equivalent client JSON reserialization without changing
  native arguments or reasoning. Codex new-chat handoffs retain labelled context,
  and anonymous/child sessions can reuse soft affinity without gaining continuation rights.
- Explicit non-strict BPS JSON-schema output is validated locally before release.
  Invalid or incomplete output fails without another generation; provider-native
  strict output still requires a compatible route.
- BPS accepts framed multiline function arguments and its validated single-call
  compatibility form. Supported literal newline/tab/backslash recovery preserves
  valid escapes; malformed syntax, Unicode and schema violations still fail.
- Tool errors retain safe parser causes in JSON and SSE without storing arguments.
  Local buffered adapter failures send `x-should-retry: false`; clients may still
  explicitly resend. Removed tools and contradictory tool-stop reasons cannot become success.
- BPS keeps turn-specific tool choices outside its stable catalog/history prefix.
  Account Responses derive a context-scoped cache key only when the client omitted
  one.
- Optional native HTTP response-header deadlines are disabled by default and shared
  across attempts. They do not limit response bodies, BPS or native WebSocket,
  and expiry does not repeat possibly accepted work or disable accounts.
- BPS remains pool-only, refreshes through its issuing OAuth client and supports
  Zenith/Sub2API export. Free-plan access requires fresh provider evidence; catalog
  publication and execution exclude disabled or restricted models.
  ([#84](https://github.com/F0RLE/zenith-relay/pull/84))

#### Pool, routing, and models

- Automatic rotation keeps a warm route eligible across a one-request normalized
  load difference instead of immediately sending the conversation to a cold member.
  Capacity, material quota/credit leads, health and opaque ownership remain enforced;
  unrelated work still spreads by load.
- Automatic rotation can move self-contained tool conversations to a better
  eligible member. Opaque continuations and unpaired results retain their owner
  unless validated local replay restores complete history. Both quota windows
  constrain selection; equal remaining percentages are not guaranteed.
  Same-model handoff restores saved tool/reasoning history behind
  `previous_response_id`, instead of using the plaintext model-switch repair.
  HTTP and WebSocket keep the cache key and current controls; missing history
  remains owner-bound. Original opaque reasoning is forwarded unchanged, not
  discarded or used as a blanket rotation ban.
- Credit refresh is independent of response headers. Busy traffic cannot keep
  stale credits fresh, postpone polling indefinitely, or replace newer limits;
  shared ChatGPT credit totals count the newest provider ledger once.
- API routes use each known model's native upstream independently of the client.
  OpenCode SDK selection follows the same reference policy; unsupported endpoints
  stay excluded. Model switches preserve completed history without transferring
  another model's active provider state.
- Context and compaction have independent controls. Published Short/Long windows
  and native account defaults are preserved; the 25% fallback applies only without
  a published default. API limits stay authoritative and long context is opt-in.
  Saves are serialized and show reload warnings without restarting applications.
  ([#84](https://github.com/F0RLE/zenith-relay/pull/84))
- Catalogs share a default developer/family/version order with manual overrides
  and a public policy export. Discovery retains provider priorities and valid
  cached data after failures. ChatGPT/Codex catalog reads accept up to 4 MiB
  and retry one transient transport failure with pacing.
  ([#86](https://github.com/F0RLE/zenith-relay/pull/86))
- Speed stays stable through retries. Prices retain separate Standard, Flex,
  Fast, Ultrafast, and published long-context bands, including explicit zero
  prices. Estimates use actual request input; missing prices remain unknown.
- API setup groups provider presets and console links, keeping Kimi Code separate
  from Moonshot's API wallet. Moonshot balances retain regional USD/CNY units;
  known services without balance readers no longer receive generic billing probes.

#### Claude Desktop and profiles

- Claude Desktop's fixed effort picker maps missing intermediate levels to
  the nearest supported, pool-allowed lower level, or the lowest allowed level
  when none is lower. Usage keeps requested and effective efforts separate;
  off, explicit budgets, direct API requests and other clients stay unchanged.

- Claude Desktop connects through a third-party inference profile. Relay validates
  before closing the client, saves recovery data, writes the catalog, and launches
  only when requested. Restore preserves foreign profiles and newer selections.
  Direct ChatGPT uses native discovery; pool profiles use Relay's catalog.
- Each Claude Desktop model appears once, with stable client-only route IDs and
  separate built-in Effort selection bounded by the route and pool policy. Real
  labels, upstream model identities, context, and prices stay unchanged;
  oversized catalogs are rejected before editing the profile.
- MCP tools load on demand. Messages bridges accept validated loaded definitions,
  discovery references, metadata, and advisory cache hints without emulating hosted
  search or Anthropic cache prices on other providers. Reconnect and start a new
  session to apply the profile setting.

#### Desktop UI and Access

- Language selection follows the system preference on first launch, with English
  fallback and a saved manual override. Startup, tray and sign-in pages use the
  selected language; new translations load as separate language packs.
- Help clarifies connection recovery and separates Desktop instructions from
  technical references and planned Hosted work.
- Usage loads the selected page and reuses unchanged reports. Period totals are
  automatic; filters and request-ID searches discard stale results and refresh
  when history or prices change.
- Request details load on demand, close with the first Escape and return focus
  to the opener without refreshing the entire Usage workspace.
- History, backup, network and diagnostic work runs off the window thread.
  Overview shows completed analytics without waiting for its cache to save.
- Existing setups show navigation before runtime data finishes loading. Settings
  and Help remain accessible; failed data loads offer retry rather than empty inventory.
- Removed the retired personal-server runtime and management client. Computer/LAN
  access remains; saved ownership evidence supports explicit local recovery.
  Hosted is separate planned work, not a replacement server available in this release.
- Startup follows the theme/language and offers reload after a slow or failed start.
  Secondary pages load as needed; hidden windows avoid redundant rendering.
- Rotation presets use a side panel and compact member cards, with all controls
  reachable in narrow windows.
- Access groups Local API, Applications and Accounts. Saving an executable path
  does not launch it; Claude restoration is under Recovery. Per-account overrides
  and launch opt-outs survive; request timezone follows the assigned proxy.
- Compact source/proxy cards show readiness, balance and connection-check results.
  macOS keeps native window controls.
  ([4cb1d2d](https://github.com/F0RLE/zenith-relay/commit/4cb1d2d),
  [#85](https://github.com/F0RLE/zenith-relay/pull/85))
- Successful sign-in closes after saving; failures stay visible. Import/export
  supports Cockpit Tools JSON. Pool membership remains an explicit choice.
- Deleted accounts enter persistent trash. Restoring leaves them disabled and
  outside the pool; permanent deletion requires confirmation.
- Usage groups timings, tokens/cache, attempts and errors. Optional context
  diagnostics compare byte sizes without storing conversations or inventing tokens;
  BPS cards and localized Help explain expiry and recovery.
- Passwords and 2FA secrets have separate reveal controls. Changing a secret clears
  its previously generated code.

### Fixed

#### Accounts and protected data

- Codex encrypted-auth recovery preserves compatibility with existing age/scrypt
  files while removing an unused vulnerable cryptography dependency.
- Subscription checks retain the selected account and previous metadata when its
  data is missing. Successful reads keep their polling interval; failures preserve
  HTTP status and Retry-After with redacted diagnostics.
- Vaults, snapshots, imports and history repair enforce size and path boundaries
  before replacing files. Failed writes and incomplete backups preserve the last
  valid recovery point; concurrent catalog saves do not collide.
- Subscription checks reject remote cleartext HTTP before sending credentials;
  authorization headers remain redacted in diagnostics.
- Late import, token, proxy and timezone work preserves newer settings and logins.
  Clearing the common proxy keeps stored proxies and explicit account bindings.
- Codex/BPS route sign-in can use saved Notes; SIWC stays manual. Adding a sign-in
  method retains Notes, keeps grants separate and offers copy-link browser recovery.

#### Continuations, tools and transport

- Responses continuations disambiguate reused tool-call IDs by predecessor and
  owner. Long native/BPS histories use the existing 16 MiB replay budget; missing
  state reports recovery guidance instead of changing the owner or dropping history.
- BPS restores owned history before route selection and reuses completed catalog
  lookups on explicit retries. Saved schemas avoid redundant discovery; exhausted
  budgets no longer duplicate a usage event. Current permissions and validation still apply.
- BPS script/patch guidance uses separate native calls, while simple batches and
  parallel calls remain available. Up to four image uploads run concurrently within
  the same credential scope; invalid executable payloads are still rejected.
- SIWC tools include the required developer role. Its HTTP and WebSocket bridge
  preserve explicit cache settings and derive a scoped key only when absent.
  Linked Codex/BPS plan/quota displays retain provenance and separate access rules.
- Conversion retains supported refusals, instruction order, token limits, image
  detail and empty tool results. Conflicting schemas, roles and tool controls fail
  explicitly; native BPS supports named standalone function outputs without invented calls.
- Structured-output requests exclude incompatible BPS routes before reservation.
  WebSocket discovery revalidates BPS access without contacting excluded native accounts.
- HTTP clients do not hide extra resends inside a Relay attempt. Cloudflare 1010
  no longer damages credential health; internal WebSocket 403 is a terminal transport
  failure. Interrupted SSE is never reported as successful completion.
- BPS 401 renews access before the next request; 429 respects Retry-After and
  model refusals stay model-scoped. Generic rejection, turn limits and invalid
  converted output do not trigger account-wide rotation or repeat accepted generation.
- Excel's default upstream-progress timeout is 120 seconds; heartbeats do not
  extend it. Valid terminal events finish promptly, retaining partial usage and
  actual timing when available.
  ([#84](https://github.com/F0RLE/zenith-relay/pull/84))

#### Usage, quota and monitoring

- Quota automations verify saved/enabled rules, recognize resets at rounded 100%,
  and avoid repeating completed cycles. Countdown work can run with the API stopped;
  unavailable saved models require selection rather than silent substitution.
- Account cards distinguish refresh failures, temporary waits and execution blocks.
  Out-of-order pool events no longer leave completed requests marked active.
- Usage preserves the latest filter, updates without unrelated runtime reloads and
  measures the last 24 hours from now. Tooltips, keyboard focus and temporary
  browser-storage failures preserve access to controls and saved preferences.
- Price editors use the selected source's evidence. Unknown tiers/prices stay
  unknown, explicit zeroes survive, and generic cache-write rates do not invent
  retention windows or borrow another provider's schedule.
- Cache reads/writes remain per-request observations, separate from retention
  estimates. DeepSeek cache-hit usage and Gemini trailing usage survive conversion;
  Chat streaming honors `include_usage` while retaining internal accounting.
- Pre-send ownership failures are recorded as local errors without invented
  provider attempts or tokens. Diagnostics retain safe provider IDs and parser causes,
  not credentials, account identity or tool arguments.

#### Client profiles and Desktop

- **Launch application** opens the existing client without attaching Relay or
  restarting a running app, including with the API stopped or the pool empty.
  External account changes and manual context settings remain intact.
- Launch validation distinguishes desktop apps from CLI/helper processes and checks
  explicit paths before stopping a client. OpenCode/Claude confirm a running desktop;
  Windows retains usable OS errors, and OpenCode restarts stay off the UI thread.
- Switching from the pool to native Codex repairs chat-provider metadata across
  supported history databases without changing unrelated rows or conversations.
- Claude Desktop retains supported High/Max choices; its fixed picker uses the
  documented effort mapping. OpenCode hides unsupported variants, and Claude-to-Gemini
  requests preserve opaque user attribution.
- Workspace updates wait for the exact Relay process to exit and keep the installed
  executable on timeout; forced termination requires `-ForceStop`. Stopped listeners
  release idle state while dispatched requests retain their own state.
- Desktop windows can be moved by dragging the title bar.
  ([#88](https://github.com/F0RLE/zenith-relay/pull/88))

## [1.1.4] - 2026-10-03

Zenith Relay 1.1.4 improves quota-based rotation, checks the model reported by ChatGPT account routes, adds images to Basis Points, and makes launcher controls more responsive.

### Changed

- Automatic rotation picks the member with the largest fresh quota remainder. One point is enough to switch. Load is compared only when the remainder is equal. A chat stays on its member when the saved history cannot be resent to a member with more quota left.
- OpenAI models stay in the order Astra, Sol, Terra, then Luna. Anthropic models stay in the order Fable, Opus, Sonnet, then Haiku. A newer version of the same family keeps that place.
- An API price uses the provider price first. If the provider does not send one, Relay uses the official family price: GPT, ChatGPT, and Codex use OpenAI; Claude uses Anthropic; Gemini uses Google; Grok uses xAI. A manual price is used only when neither exists.
- The API tab can block a ChatGPT account route when it reports an internal degrade id or a different model. Relay checks response.created, subsequent SSE events, buffered responses, and WebSocket turns, including reused connections. A rejection before generation can select another member; a mismatch after generation stops the response without replaying it. This checks reported identity, not the model's intelligence.
- The tool-optimization switch is removed. Tool lists leave Relay exactly as the client sent them. A previously saved optimized mode no longer changes new requests.
- Switching an account keeps the official ChatGPT catalog and its official models. A direct API connection uses the models reported by that provider. Known reasoning levels come from the catalog parser and are connected directly, without the pool rewriting them.
- The pool picker filters working, cooldown, unavailable, disabled, and server connections. The status color matches the account card. The automatic queue is the left-to-right order of the cards, not a text list.
- Model speed is shown as icons. A reasoning control appears only for a text model that has reasoning levels, and it sits after the speed icons.
- On macOS, close, minimize, and full screen are on the left and do what those buttons normally do. The name and logo stay on the right.
- A model switch saves without waiting for a full snapshot. Other switches keep their new value while a background refresh runs, so the rest of the window stays usable.
- ChatGPT account requests use current Chrome headers. Quota rejection keeps the account recoverable and applies to the open primary window instead of marking the account broken.
- Excel / Basis Points accepts an image inside a user message. A data URL is uploaded with the account and replaced by file_id. A remote image URL is rejected, and detail is not forwarded. One encrypted-content failure drops the foreign ciphertext and retries the same account.
- Excel / Basis Points keeps long history identifiers within the upstream limit, so a tool call still matches its output. A visible reasoning summary stays even without ciphertext. Maximum reasoning is sent as the extra-high level this route supports.
- A blank ChatGPT model-catalog response no longer removes models the account already reported. A failed model-list refresh says that the list could not be refreshed, and a later local failure does not hide the provider error already recorded for that account.
- Basis Points model-access and usage-policy refusals keep their original 403 status. A model-access refusal pauses that model on the affected member; it does not ban the whole account. A usage-policy refusal ends the request without marking quota exhausted or trying other accounts to bypass it.
- Identity checks run before protocol conversion, so an adapter cannot hide a different upstream model by writing the requested name into its response. Error codes and safe explanations survive conversion to the client's protocol.
- Buffered account streams finish as soon as the terminal response arrives, even when the provider keeps the connection open. Split SSE events are inspected together, and oversized uninspectable events stop the stream.
- A failed terminal response that already contains generated output cannot trigger history repair or another model execution. Unknown disconnects also stay failures instead of being silently replayed.
- The SSE text-delta path recognizes ordinary deltas without building full JSON trees. Terminal usage, reasoning tokens, cache counters, and provider-reported service tier still pass through the normal accounting path.
- Pool card order reflects eligibility for the selected model before quota ranking. An account that cannot serve that model does not appear ahead of a usable API source just because its general account status is healthy.
- Failed setting changes roll the switch back and release its busy state, including when saving throws before returning a promise. Tabs and other controls remain usable during independent background operations.
- Launcher keyboard focus no longer adds the unwanted outlines or inset shadows. Change notifications keep their compact box without an extra border or shadow.
- Runtime snapshots reuse account facts and shared projections instead of repeatedly copying credentials and rebuilding the same state. Desktop and Relay Server use the same core definitions for account status and source summaries.
- Both Help languages explain route mismatch, model-access refusals, usage-policy blocks, continuation failures, and the corresponding recovery steps. These release notes are included in the in-app updater in English or Russian according to the selected language.

## [1.1.3] - 2026-09-30

Zenith Relay 1.1.3 keeps a ChatGPT account available after a generic provider
403, restores Excel tool history, shows an approximate cache lifetime beside usage tokens, and
uses the same compact controls across the launcher.

### Changed

- ChatGPT sign-in opens in a Relay window instead of the system browser. The
  account proxy is used for that window and for the token exchange. A live
  ChatGPT session finishes sign-in by itself; otherwise it is finished in the
  window. Saved login notes are not filled in. The lock inside the new-sign-in
  button chooses a saved HTTP proxy for that first login; it does not pick one
  at random.

- Excel / Basis Points tool instructions follow adapter v0.2.8. Examples use
  only tools allowed in the current request and match their declared type and
  schema, including the two JSON layers for function arguments. A separate
  developer reminder repeats the transport rule and keeps custom-tool input
  raw. The one-shot retry hint is appended after the prepared input, before a
  compaction trigger. Structured `text.format` is rejected instead of being
  dropped. Ordinary `service_tier` values `auto`, `default`, and `standard`
  stay on this route; Fast still does not. Image upload from the upstream
  plugin is not copied.

- An image stream that ends incomplete, failed, or without a real completion
  is reported as a failure instead of a finished image.

- A failed provider-balance refresh keeps the last amount. The selected API
  overview marks it **Not refreshed**. A pool card keeps the amount without
  that label; the reason stays in diagnostics.

- The API tool optimization switch now says that schemas open on demand for a
  normal Responses route, while Excel and other routes still send the full list.

- The API switch for ChatGPT accounts in the pool is now **Use Basis Points**.
  It sends those accounts through Excel instead of Responses and may help a
  degraded account generate, without guaranteeing the result.

- Closing the main window now releases its WebView and leaves the pool running
  in the tray. Opening Relay creates the window again instead of reusing the
  hidden page.

- A generic provider 403 no longer marks a ChatGPT account as permanently
  blocked. The account stays available, the dialog uses the upstream access
  error, and a previously stored false block is cleared when desktop storage
  opens or a quota refresh succeeds without a new denial. An explicit disabled
  workspace still stays blocked.

- Anthropic models now follow the provider's family order: Fable, Opus, Sonnet,
  then Haiku. Newest releases remain first within each family, and unknown
  families remain visible after the known lineup.

- Pool and Connections now share a compact header with clear primary actions
  and wrapping tabs. Pool presets live in the overflow menu; participant
  status, account filters and routing controls use one consistent panel,
  with current activity alongside the pool controls.

- Named Responses WebSocket requests now validate the documented `stream_id`
  characters and length, and HTTP/SSE fallback events and Relay-generated
  request errors include their named stream ID. Invalid IDs return
  `invalid_stream_id`. A bare native Responses SSE `[DONE]` without a
  `response.completed` is now an incomplete stream rather than a successful
  WebSocket turn with no terminal event. SSE terminal markers from another
  protocol no longer report a completed request for Responses, Chat
  Completions, Messages or Gemini; a claimed Responses completion with an
  explicitly failed or incomplete status is no longer recorded as success.
  Full parallel WebSocket multiplexing remains open work.

- Accounts with both a remaining provider quota window and credits now retain
  the reported window for pool admission, including the protected Codex
  account reserve. A temporarily unavailable route without an account error
  no longer appears as an invented account failure.

- Usage request and error lists now accept a page number for direct navigation;
  previous and next controls remain available.

- Route recovery now lives under **API → API** and applies to text requests in
  Responses, Chat Completions, Messages and Gemini, including clients other
  than ChatGPT. Existing saved switches are preserved; the wait is live and
  still shares the request's send and queue budgets. Empty Gemini prompt blocks
  converted to Chat Completions now keep a null assistant content field.

- Source pricing and pool member rules show models directly under their provider,
  without extra family headings. The model list keeps the catalog order and the
  dialogs use tighter, consistent rows. Source pricing also shows explicit
  five-minute and one-hour cache-write rates even when the model catalog was
  discovered through another endpoint; prices without a stated TTL remain
  unknown. An unknown cache-read price no longer appears as the input price.

- Quick Setup now starts with a shared local or server pool. The local
  connection step accepts both ChatGPT accounts and API sources, including
  multiple connections before choosing a client. A new API source joins the
  pool when saved; importing the current ChatGPT profile stays on the same
  step so another source can be added. Existing direct **Choose API** mode
  remains available from the application mode menu.

- Light and dark themes now use the warm neutral surfaces and deep green accents
  from the Zenith website, while keeping warning, error and information colors
  distinct.

- Model Rules now use consistent compact controls for reasoning, request speed
  and model visibility. Selected reasoning levels have check marks, and narrow
  windows keep speed labels visible without horizontal scrolling.

- Usage now has separate summary cards, compact filters and clearer request
  details. Narrow windows show labeled report cards, while summary settings
  use the same switches as the rest of Relay.

- Relay dialogs now share one compact visual style and close when the free
  space outside the window is clicked. Action menus, option lists, the mode
  picker, context menus and the mobile Help contents use the same compact
  surface and close on an outside click as well. Escape and the close button
  keep the same behavior. Long forms now use consistent field widths, action
  areas, selected states and scroll boundaries across connection, proxy,
  automation and export windows.

- Pool now separates participant counts, routing controls and current activity
  in an open layout. Connections and Pool share a compact summary with inline
  counts. Account controls have a full-width search field in narrow windows.
  Request details still identify the transport used.

- Excel / Basis Points tool failures now identify the invalid envelope field
  without revealing tool arguments. An ambiguous unqualified namespace tool or
  a non-object function argument is rejected instead of dispatching the wrong
  tool. Responses output is unwrapped before conversion to Chat Completions,
  Messages or Gemini, including their SSE event formats. Malformed completed
  output gets one bounded regeneration before Relay returns a terminal 502; it
  does not cool down the account or retry again after that regeneration.

- Account routes using Excel / Basis Points now use the v0.1.14 tool envelope:
  the client tool name is carried in `references`, while `code` contains the
  function arguments or custom-tool input directly. Historical client calls,
  including calls whose catalog is no longer in the request, are restored to
  that envelope. A declared tool excluded by `tool_choice` is rejected as a
  choice error. Namespaced tools retain their fully qualified name.
  Requests also carry stable turn metadata and the exact Excel client headers,
  including the corrected Office header names, so the upstream endpoint does
  not reject an otherwise valid request with a generic 422.
  The strict Basis Points body now matches the upstream adapter: client tool
  definitions stay in developer instructions, `tools`/`tool_choice` are not
  forwarded, and the original stream flag is preserved.
  A malformed client-tool relay now gets the same single bounded regeneration
  used by the official adapter before Relay records a terminal 502.

- Disconnecting a managed ChatGPT profile now restores only Relay-owned
  settings and login fields. External `config.toml` edits and newer manual
  OAuth sign-ins are kept instead of blocking the disconnect; reconnecting
  still cannot silently replace that new sign-in.

- A changed ChatGPT model catalog file no longer makes its profile backup look
  corrupt. Disconnect restores the previous settings and sign-in without
  deleting the externally edited catalog; newer sign-ins remain protected.

- Converted tool turns keep parallel Responses function calls together for
  Chat Completions providers. Messages and Chat Completions refusals reach
  clients with the proper terminal reason, including empty refusals in Codex;
  an incomplete Messages answer no longer appears as a successful completion.
  Request details distinguish the model requested by the client from the ID
  sent to the selected source when they differ.

- macOS builds now use ad-hoc signing without an Apple certificate. The DMG
  and updater archive are checked before publication, and release files include
  checksums. First launch still needs one-time approval in macOS settings.

- Codex catalogs now retain Ultra for exact models supported by the installed
  Codex or a matching native account card when the pool can route Max and the
  subagent effort. Generic API/adapter Max no longer creates a misleading
  Ultra option. This Codex orchestration mode is separate from request speed.

- API-source model and balance refreshes now share bounded work between manual
  and background requests. Changing an API address, key or catalog discards
  late results. Reopening a page uses the current session's cached statistics;
  an explicit refresh fetches again. If that fetch fails, the last successful
  amount is shown as stale with the failure reason, without disabling routing.
  Background observations appear in Pool and Choose API without extra provider
  reads. Protocol aliases now activate the cadence of their physical API source
  instead of being mistaken for accounts.

- Pool and API cards keep model, quota and balance refresh evidence out of the
  normal presentation. Values, actionable failures and stale-reading warnings
  remain visible where they help the user; detailed refresh state and check
  times stay in diagnostics and do not affect routing.

- Desktop and Relay Server share account quota/model refresh work between
  background jobs and manual requests. Quota and model lists update independently,
  repeated refreshes respect provider pauses, and closing a waiting request does
  not cancel shared work. Initial quota/model and reset-credit authorization
  preparation joins a
  separate on-demand job with reserved capacity; credentials never enter the
  observation cache. Late results and errors cannot overwrite a newer
  sign-in, proxy setting or replaced account; newer quota data from model
  requests takes precedence over an older read. Fresh quota headers from an
  inference request can postpone the next automatic quota poll when subscription
  metadata is current; manual refresh and reset verification remain scheduled.
  Relay Server also checks quota again shortly after a reported future reset.
  A delayed server 401 from an old bearer cannot invalidate a newer token or
  replaced login during quota or model recovery. Late OAuth and Agent-task
  writes cannot replace credentials installed by a subsequent import; an old
  runtime build cannot publish after that import or account deletion. Server
  re-import and deletion now close the old account route before changing its
  saved credential; a failed vault deletion restores the record without
  reopening pending work on the old runtime. Provider
  management requests also have a shared bounded HTTP queue with reserved
  login/recovery capacity; a changed account or source cannot send an outdated
  queued read. An older desktop refresh or pending token write cannot recreate
  credentials after an account is deleted and added again.

- The 1.1.3 update converts existing pool profiles to the current rotation automatically
  at startup, preserving saved member settings and gateway enabled state. No
  migration confirmation, notification, manual stop/start or rollback UI is
  required. Obsolete failure thresholds and ranking options are discarded;
  older saved profiles and presets still open. Old servers cannot receive
  unsupported rotation settings.

- Moving accounts to a user-managed server now closes pending local dispatch
  through import and verified cleanup. An interrupted move or a server-owned
  account cannot reappear in local routing after a restart; failed local
  activation keeps ownership in recovery rather than enabling two copies.

- If deleting a local account fails and its credentials or profile cannot be
  restored, the local gateway now stops instead of serving a stale route.

- Capacity and recovery waits now share runtime/per-key count and retained-byte
  limits, event-driven wakeups and one accumulated wait budget across retries
  and transport handoffs. Busy capacity is assigned fairly between keys;
  cancellation releases queue accounting without penalizing a provider. When
  every physical slot is busy, new requests no longer rescan the entire wait
  queue; unsupported routes still fail without joining it.

- Pool selection now uses normalized local load in automatic mode, with
  physical members sharing capacity across protocol aliases. Retries share one
  request budget through transports and repairs; an uncertain provider outcome
  is not silently replayed. Mandatory provider pauses are installed before a
  slot becomes available to another request. Server API sources no longer have
  a second, independently timed storm block outside pool rotation. Pending sends
  cannot use an old desktop account/source route while its membership, endpoint,
  proxy, login or permissions are being replaced; already started work may finish.

- Usage details put an approximate cache lifetime in parentheses beside the
  cache-read count, or beside the cache-write count when there is no read.
  A window reported by the provider is used as given. GPT-5.6 and later fall
  back to OpenAI's documented 30-minute minimum when the response omits one.
  Other missing windows stay marked unreported. The note is estimated from that
  request's latest cache write or read; it is not a live provider expiry.

- Catalog ordering now keeps model families from the same numbered generation
  together and uses stable family IDs for their order. A later release date
  alone no longer moves GPT-6 Sol above GPT-6 Astra.

- Background refresh can no longer replace saved settings with an older
  snapshot. Switching away from a connection and back also clears pending
  refresh work, so a slow earlier request cannot stall the current view.
  Visible remote pool pages now pick up server changes periodically and when
  returning to the window without requiring a local state-change event.

- API settings now offer a small standard/automatic tool optimization switch
  for local and compatible server pools. Standard mode forwards the complete
  catalog; automatic mode applies native Responses deferred tool search to
  every eligible request, with a compatibility retry when the selected
  endpoint does not support the standard fields. Relay no longer exposes
  thresholds or name-based allow/deny lists. The switch saves immediately; the
  full behavior is in Help.

- Pool catalog refresh now resolves each member's routes once for all its models,
  avoiding repeated discovery-policy work as model inventories grow. Offline
  models retain their editable metadata and cache-price fields. (`3e6e174`)
- Codex tool schemas preserve reference scope, validation constraints and literal
  data while limiting reference expansion, preventing excessive memory growth
  from deeply nested or branching definitions. (`3e6e174`)
- Converted Chat Completions responses retain reasoning text alongside tool
  calls in JSON, streams and follow-up history. Opaque reasoning state continues
  to require its native owner. (`e211560`)
- Retrying source setup after a failed snapshot or pool-membership update reuses
  the saved source instead of creating a duplicate. Removed unused controls and
  frontend helpers for the retired API-role ordering and manual route editor.
  (`54b0c75`)

- Long generations no longer end because Relay's HTTP, SSE or WebSocket timers
  expire. Relay waits for the provider, keeps streaming connections alive and
  preserves client cancellation and retries for real failures before output.
  (`3e6e174`)

- Reduced memory retained by reference catalogs between updates. Source data
  stays compact, cached derived data is skipped when loading, and saving a
  catalog no longer reads another full copy of the previous file into memory.
- Reduced startup and catalog refresh work by indexing model matches once and
  sharing immutable reference data. Refresh no longer merges the same catalog
  twice or duplicates its JSON tree in memory.
- Fixed a Windows crash when refreshing pool members. Bulk quota refresh keeps
  bounded concurrency and returns each account's result without overflowing
  the desktop command stack.
- Codex launch now applies pending model catalog updates before opening the
  client. Connecting a local pool checks its catalog before closing Codex, and
  starting the client no longer waits for an intermediate interface refresh.
  Profile preparation failures reliably reopen a previously running client.
  Account catalog requests run concurrently within a shared time limit, and
  history synchronization avoids rereading every file just to fingerprint it.
  A successful connection reuses its catalog when launching, and an OpenCode
  configuration error no longer prevents Codex catalog updates.
- Reconnecting Codex no longer fails because already-matching chat history
  exceeds the history-repair size limit. Only files requiring a provider change
  count toward the rewrite budget, so model and speed updates can complete
  without backing up unchanged conversations.

- Model details now come from a shared reference catalog for accounts and API
  providers, with consistent defaults when metadata is missing. Participant
  capability fields no longer hide reasoning or tools, and redundant metadata
  polling has been removed. Provider prices still take precedence when supplied.
- OpenAI models offer Standard, Fast and Ultrafast by Relay policy, including
  models whose account or provider returns no speed fields. Explicit speed
  choices survive rotation and override the pool default.
  Speed catalog entries include descriptions so Codex's Ultrafast option no
  longer has an empty explanation.

- API sources, stored proxies and quota automations share a more readable layout
  and compact editors. Proxy import can check new addresses immediately and show
  the actual exit IP, country and response time. Failed checks keep saved proxies
  and assignments; declared location is shown separately from observed results.
  Quota rules run automatically without a separate start button or mode selector.
  Existing manual rules are upgraded while disabled rules remain disabled.
  Default rule names now distinguish starting a quota countdown from resetting
  the weekly limit, including existing rules. Custom names remain unchanged.
  The editor starts with the automation type and its relevant fields; a custom
  rule name is optional. General automation labels no longer refer only to quotas.
  The Automations tab omits the shared search and refresh toolbar; rule changes
  update the list automatically.
  Frequent row actions use icons with tooltips. API source rows place launch
  before edit, with additional actions last. (`0b65f07`, `54b0c75`)

- Source creation keeps provider choices visible above a single column of key,
  address and name fields. Quick setup now groups progress, choices and navigation
  in a compact workspace without repeating the window's logo. Custom API setup
  exposes all required fields and can continue after they are filled; reselecting
  the active provider preserves edits. (`54b0c75`)

- The API tab brings status, pool counts, address and key into one connection
  panel with labelled copy actions. Port settings have their own row, and key
  reissue is available from the key's action menu.

- Adding connections to a pool now uses one searchable list, account/API sections,
  a selected-connections view and fixed add actions. Selection stays intact
  while filtering.

- Native requests no longer fail adapter compatibility checks because a source
  catalog omits a reasoning level or incorrectly marks a feature unsupported.
  Converted routes retain their feature and reasoning checks.

- Settings no longer repeat the enabled debug-mode notice and operations-folder
  button below the toggle; the folder action remains in Diagnostics.

- Streaming keep-alives wait for complete event boundaries, preventing a pause
  in a fragmented response from inserting a heartbeat into its JSON content.

- Invalid stream events now retain safe parser diagnostics in request details:
  JSON error category, position and frame sizes, without recording response
  content. These diagnostics identify Relay's parser separately from an
  upstream error message.

- Streams with mixed LF/CRLF/CR line endings no longer merge separate events and
  fail with `stream_invalid`. The shared parser preserves event order for
  native streams, protocol adapters and context compaction.

- Converted Codex requests accept client tracing, cache-affinity keys and the
  optional encrypted-reasoning output selector. Plain text and empty reasoning
  controls no longer exclude otherwise compatible routes. Unsupported options
  identify the offending field; encrypted input still requires a native route.

- Codex context compaction accepts completed output items delivered before the
  final stream event. Account routing retains only ChatGPT's infrastructure
  cookie in memory, isolated by account and authorization. WebSocket continuations
  reconnect after credential changes only with portable history, and delayed
  catalog refreshes cannot overwrite a different Codex profile binding.

- Relay accepts gzip and zstd JSON requests from current clients. Account
  compaction falls back to the Responses compaction trigger when the old
  compact endpoint is explicitly unavailable, preserving context and usage.
  Turn-state hints stay with the exact session, model and account credentials,
  including authentication refresh and concurrent responses.

- Model visibility, member model permissions, draining, launch preferences and automation enablement
  now use the same switch styling as application settings.

- Pool model rules can reset model and group order to the catalog default.
  Default order places OpenAI, Anthropic, Google and xAI first, then other
  companies alphabetically, and keeps each catalog family together,
  with newer versions first inside the family, consistently across providers.
  New families are grouped automatically from metadata. Failed reorder operations restore the displayed saved order,
  and another reorder cannot overlap a pending save.

- Catalog refresh retains prices and reference reasoning levels even when legacy
  route lists or endpoint declarations are incomplete. Pool client projections
  follow automatic routing, and converted requests retain their source prices
  across all four protocols. Server background refresh also updates protocol
  metadata without overwriting concurrent edits or restoring removed sources.
  Codex receives shared reference reasoning levels through eligible Responses
  routes, including converted models, with key scopes and adapter limits applied.

- Pool model rules now retain names, groups, prices, reasoning modes and saved
  order for all pooled account and API models, even while a member is disabled
  or unavailable. Shared model IDs appear once and count only pool members.

- Codex model labels use shared reference names, then compact labels from the
  model ID, consistently across pools and direct API
  connections. Shared reference names remain intact when participant metadata
  is malformed, and a valid owning-account card takes precedence over an
  incompatible one. Model IDs and pool order are preserved.

- Removed the technical force-refresh sign-in action from account cards and
  menus. Sign-in recovery now stays in the normal sign-in flow, while quota
  refresh remains the only visible refresh action.

- Pool recovery is automatic: all compatible members are considered, temporary
  failures pause for at least five seconds, and repeated failures increase the
  cooldown. Unavailable models, rejected credentials, and opaque gateway
  rejections no longer prevent fallback to another eligible API or account.
  Removed the manual retry-count and last-candidate cooldown controls.

- Rewrote English and Russian Help around the current connection workflow,
  operating modes, pool rotation, quotas, balances, and recovery. Added a linked
  contents list and corrected obsolete settings paths and behavior descriptions.
  Help now has a reading column, a sticky section index with the current section,
  numbered setup steps, and error rows that fit narrow windows. The index becomes
  a compact menu on small screens.
  The error reference now groups exact codes with causes and concrete recovery
  steps, with expandable categories and search by code or symptom.

- Weekly quota reset uses a compact action row with a separate credit count
  in account and pool cards.

- Pool member rules open with a compact model list and one switch per model.
  Expandable provider groups retain disabled models; long lists support search.
  API prices share aligned columns beside each model, including 5-minute and
  1-hour cache writes; narrow windows use labeled price rows. Secondary settings use aligned rows
  on their own tab. Account and API model order now follows metadata and saved manual order
  without moving disabled models or prioritizing price overrides.

- Accounts and API providers now share three pool rotation modes: Automatic,
  In order, and Round robin. Existing Smart profiles become Automatic on update.
  One reorderable list replaces separate API roles, with member weights and shared
  request limits. Settings apply without interrupting active requests; unavailable
  members do not block the rest. Concurrent edits are detected before saving, and
  presets retain the mixed order. The editor uses one scrollbar, short status
  labels and mode-specific controls; centered fields use Request share and
  Concurrent requests, with Unlimited shown for an unset concurrency cap.
  Detailed explanations are in Help. Automatic chooses the least occupied
  eligible members and uses request share only to break ties. It does not rank
  by manual order, balance, or quota percentage. In order preserves the manual
  queue. Modes support keyboard selection.
  Recent failures lose their scheduling penalty within a minute, so recovered
  members can return automatically. Finishing an older request cannot release
  another recovery probe; occupied probes allow a bounded wait. Server pool
  membership changes immediately apply saved order and request limits.
  The next-candidate hint follows the scheduler and is omitted when the choice
  depends on the model or format. Stale activity events cannot overwrite a
  newer runtime's state.

- Pool controls now use a compact toolbar, a separate current/next route line,
  and a framed panel with a shaded status strip and dividers between counters.
  Connections uses the same panel styling for search, filters, and account actions.
  Both summaries keep the total provider credits when available. Full route
  and model names wrap on narrow screens; icon actions retain their tooltips.
- Pool request speed is now a single draggable, three-position control for
  Standard, Fast, and Ultrafast instead of a menu and a separate switch.
  Its compact label shows only the selected mode, with smooth transitions
  that respect reduced-motion preferences. Keyboard and touch selection are
  supported; dragging saves on release.

### Added

- Pools serve Responses, Chat Completions, Messages and Gemini concurrently,
  with native paths and supported conversions for JSON and streaming requests.
- API source routing is now fully automatic. Relay keeps adapter routing
  internal, prefers each model's declared native endpoint and converts requests
  from Responses, Chat Completions, Messages or Gemini when needed.
  Chat Completions supports function tools and their result history.
- New API sources determine formats automatically from provider declarations
  and endpoint settings. Every catalog model remains routable through the
  source fallback when declarations are absent. Legacy manual-mode fields are
  accepted during import and ignored; old physical endpoint assignments remain
  fallback hints so mixed-protocol sources keep working after an upgrade.
- OpenCode uses protocol-specific SDK groups and retains working model IDs and
  user options during catalog refresh. Codex uses HTTP streaming when a model
  needs conversion, while native WebSocket connections remain supported.

- API cards recognize Sub2API, New API, compatible One API billing, DeepSeek
  and SiliconFlow balances. OpenRouter statistics work with ordinary inference keys. Cards
  distinguish wallets, key allowances, subscriptions, currencies and Relay's
  own usage estimate, omit internal adapter labels and missing request counts, and mark failed refreshes
  without discarding the last known balance. Refresh progress uses the button
  animation without adding a duplicate status line below the counters.

- Failed request details now show the provider's original error code, type,
  message, and HTTP status separately from Relay's category. Messages can be
  copied; sensitive content is hidden and long messages are bounded. Older
  records explicitly show when no provider message was saved.
- **Diagnostics** in Settings. Relay keeps separate, size-limited and
  redacted logs for errors, crashes, and important operation stages; each
  folder can be opened directly from the app. Detailed operation logging is
  off by default and can be enabled there when troubleshooting.
- Portable account imports preserve a safe account name and bounded,
  de-duplicated tags without exposing credentials; existing Relay tags remain
  authoritative on reimport.

### Fixed

- Gemini prompt blocks and empty filtered or token-limited candidates now
  reach clients as incomplete responses in JSON and streaming conversions,
  rather than appearing as malformed upstream output or successful completion.
- Account-card actions now use separate, consistent controls without the
  nested header frame; sign-in-required quota states have a clearer
  keyboard and pointer target.
- Pool rotation modes now save on first use and after members join or leave,
  without reverting to Smart because of an outdated stored member list.
  Concurrent edits still refresh and retry safely. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- ChatGPT account selection and quota reserve share a compact panel; feature
  switches use flat rows with concise descriptions. Pool member settings no
  longer add a second frame inside the dialog. The OpenCode tab subtitle now
  says "Use the pool in OpenCode". ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- GPT model names in ChatGPT and Codex keep their original IDs even when the
  selected account has no matching catalog card. Explicit key prefixes and
  existing aliases remain supported; capabilities come from the matching model.
  ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Responses tool-history recovery preserves call/result links when a client
  references an item ID or omits a call ID. Results are matched by kind and
  namespace without deleting history or guessing between parallel calls.
  HTTP, streaming and WebSocket use the same bounded recovery. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Pool rotation now saves mode, order and member settings immediately. Dragging
  works consistently, concurrent membership updates refresh the editor, and
  conflicting saves retry without restoring removed members. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Model rule actions share one aligned group with consistently sized format,
  reasoning, speed and enable controls. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Provider price fields use one rounded outline, a separated currency marker
  and numbers aligned to the right. Focus and invalid values highlight the
  whole field consistently in both themes. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Pool speed labels and connection summaries fit wider system fonts without
  clipping or unnecessary line breaks on desktop screens. ([#74](https://github.com/F0RLE/zenith-relay/pull/74))
- Multiple routes for one member share rotation weight and request capacity.
  An unsupported endpoint does not disable the member's other formats; quota
  and authentication failures remain shared. Continuation retries preserve
  complete history, tool results and opaque ownership.
- Converted requests reject unsupported parameters instead of dropping them.
  Schemas keep their constraints, per-turn instructions do not persist into
  later turns, and reasoning levels are offered only where they can be mapped.
  Streamed tools retain their IDs and order, and usage reflects the actual
  upstream format without inventing missing counters.

- Smart cache affinity no longer selects a member outside the best available
  group or bypasses its rotation accounting.
- Provider retry delays are respected for overloaded and unavailable models
  and other service errors, including when a shorter recovery delay is configured.

- Updated TLS handling to rustls 0.23.45 to address RUSTSEC-2026-0285.

- Pool no longer reports that every member is unavailable when routing telemetry
  is missing or stale but ready members remain. When none are ready, the warning
  separates quota waits, unavailable members, and disabled members, with readable
  error reasons. Pool and Connections group accounts by availability while
  preserving routing order within each group.
- Provider failures inside HTTP 200 JSON or streaming responses remain failures
  in usage history. Rate limiting and spend-limit errors stay distinct, and
  explicit request-validation errors do not put an account into cooldown.
- A provider's generic request rejection or disabled model no longer blocks
  fallback to another compatible member. Service errors on account routes keep
  their account attribution without marking the account unhealthy.
- Tool continuations validate the whole history, including calls beyond the
  first sixteen. Completed historic calls no longer select the owner of a new
  tool result, and outputs from different owners cannot be mixed implicitly.
  Examples in tool schemas and nested result data no longer affect routing.
- Account model refreshes no longer erase an independent block, sign-in, or
  verification failure, or downgrade a terminal catalog error after a temporary
  network failure. Quota-monitoring errors no longer hide the reason an account
  is unavailable in Connections and Pool.
- Pool activity matches the last-used account or API source by identity, so
  requests with identical timestamps cannot highlight the wrong member.
- Recovery preserves the original response binding for other chat branches
  and retries, and uses the current request options without reviving old
  instructions or transport settings. Provider-side
  conversation and item references, or tool results without their calls, no
  longer count as a complete local replay.
- Chats with a supplied compacted context can continue without a stale response
  reference over HTTP or WebSocket. The compacted window and retained tool
  results stay intact; unreadable compaction is no longer silently discarded.
- Chat recovery now requires a saved conversation chain before removing an
  earlier response reference unless a complete compacted window is supplied,
  preventing silent loss of prior context.
- Manual credential refresh and observed client logins restore account routing
  health. Remote account cards now reflect runtime cooldowns and unavailable routes.
- Recovered pool accounts remain available without removing another member.
  Delayed authentication updates no longer undo a newer account disable, and
  account cards reflect temporary runtime unavailability during cooldowns.
- Importing an account or API source without adding it to the pool no longer
  restarts the live local gateway. This prevents an unrelated listener restart
  from interrupting Relay during inventory-only imports.
- After an interrupted launch or import, Diagnostics now records the last
  redacted operation stage on the next start, even when detailed debug logging
  was disabled.
- A chat whose original account has run out of quota can now continue through
  the next compatible healthy account or API source. This works for both
  ordinary and WebSocket Responses requests.
- Chats can recover from an expired response reference using Relay's locally
  retained history, including on an already-open WebSocket. Complete tool
  history can rotate with the pool; incomplete tool state is no longer silently
  removed during recovery.
- Unknown response references are rejected before reaching an unrelated
  account. Clients can resend complete history without the old reference;
  otherwise Relay reports that the continuation context is unavailable.
- An account that needs sign-in, is cooling down, or has an error now disables
  only that candidate, including when its status changes while the local gateway
  is already running. The rest of the pool and its available models keep
  rotating normally.
- Account import and OAuth cleanup no longer leave stale temporary state that
  can close Relay or block the next import. A JSON account can be added to
  Relay without adding it to the pool.
- Refreshed account credits and quota limits are applied to the running pool,
  including when Relay is open only in the tray. Only real provider credits
  are shown as available balance.
- Background ChatGPT wake checks now use the live gateway runtime, including
  its token refresh, cooldown, usage, and diagnostics paths, while staying
  pinned to the account that the scheduler selected.
- A model can be returned to Standard speed while its route is temporarily
  unavailable. Fast and Ultrafast are recalculated for every retry candidate,
  so an unsupported speed is not carried to the next account or API source.
- Model Rules keeps every model from pooled members, including members that are
  disabled or temporarily unavailable. Request availability is checked when
  Relay selects a member, so a missing route does not delete the model row.
- Saving a partial Model Rules reorder now preserves unavailable and
  binding-only pool models instead of treating them as removed.
- Pool and Connections cards use consistent account information and
  reauthentication controls. Unavailable accounts remain visible with their
  status instead of making the whole pool look unavailable.
- The OAuth completion page no longer shows a close button that cannot work.

## [1.1.2] - 2026-09-03

Zenith Relay 1.1.2 improves provider failover, usage visibility, application
integration, recovery, and the local-first desktop workflow.

### Security

- Local and user-managed server API keys are fetched only after an explicit
  **Copy API key** action. Relay does not render or retain them in the desktop
  interface.
- API keys can be reissued from the API page. The replacement is copied
  directly, and the previous key is invalidated only after the new one is ready.

### Routing, availability, and usage

- Relay preserves a ChatGPT session's preferred healthy route to retain upstream
  prompt-cache affinity, while still allowing bounded fallback when capacity,
  quota, or health requires it.
- Pool activity now follows the runtime's reported candidate, including a
  lower-priority stabilizer, and remains visible across concurrent state
  refreshes instead of predicting a "next choice" from the card order.
- A confirmed quota exhaustion cools down only the affected account/source and
  model route instead of taking the whole provider out of rotation.
- Namespaced API models stay on their declared API source; Relay no longer
  silently falls back to a ChatGPT subscription route for those requests.
- Unclassified provider rejections before response data reaches the client now
  cool only the affected source/model route and continue with the next eligible
  source. Known request, tool-call, context, and continuation errors remain
  terminal, and an active response is never switched mid-stream.
- Source capability refreshes use the live upstream catalog. OAuth refresh-token
  reuse is treated as a temporary recovery state rather than forcing an
  unnecessary sign-in.
- Adding an account or refreshing quotas now updates its available models in
  the same operation. API-source refresh updates balance, models, prices, and
  reasoning capabilities together, including an authoritative empty catalog.
- Temporary network and provider failures no longer label an account as
  blocked. Usage history keeps a stable, redacted label for removed accounts
  and reports the service tier observed from the upstream response.
- The pool now exposes two request-speed states: Standard and Fast. Pool-managed
  OpenAI requests follow the selected state, while external API clients retain
  their explicit tier; the upstream-reported tier remains a diagnostic value.
  The speed control and persisted per-model policy are limited to OpenAI-family
  models; legacy Fast overrides for other families are ignored safely.

### Pricing

- Replaced the hand-maintained OpenAI price file with one validated LiteLLM
  catalog shared by desktop and Relay Server. Account estimates use only an
  exact record in the account's declared official family; API sources resolve
  provider evidence, LiteLLM exact, declared-family canonical, then a manual
  source value.
- Kept input, cache-read, cache-write (5m/1h), output, and image/request
  tariffs independent. Missing components remain unpriced instead of falling
  back to another tariff or displaying `$0`.
- Usage now normalizes OpenAI-style inclusive cached input and
  Anthropic-style separate cache reads/writes into one breakdown. Cached and
  reasoning tokens are shown as subsets where required, zero-only rows are
  omitted, and totals no longer double-count those components.
- Added immutable catalog snapshots, local ETag/Last-Modified cache metadata,
  stale/offline fallback, atomic replacement, and revision-aware invalidation
  for usage and API-equivalent totals. Pricing remains informational and never
  changes routing or quota decisions.

### Model catalog

- Added a separate `models.dev` metadata catalog for provider, family, display
  name, release dates, and safe descriptive capabilities. LiteLLM remains the
  only source of pricing; metadata never adds models, enables routing, or
  changes reasoning and availability decisions.
- Model metadata is loaded from the local cache at startup and refreshed in the
  background with conditional HTTP validation. Stale or unavailable metadata
  remains usable, and backend-owned family/order data is shared by all model
  pickers without frontend name heuristics.

### Desktop UI

- Account cards show a **Credits** row and the pool shows **Total credits**
  when the connected provider explicitly reports a positive or unlimited
  ledger. Values use at most one decimal place; zero or missing ledgers stay
  hidden and do not affect billing or Relay's API-equivalent calculation. When
  quota headroom is otherwise tied, the pool prefers the larger fresh ledger
  before continuing its normal fair rotation.
- The Overview application launcher now only starts an already connected
  application; the connect-time launch preference is shown only during setup.
- ChatGPT recovery provides named, protected snapshots of `config.toml` and
  sign-in state with confirmed restore and deletion. Managed profile switching
  still preserves unrelated settings, rejects a newer manual sign-in, and uses
  reversible history repair in both directions.
- Pool connections now include OpenCode. Connecting writes a managed
  `zenith-relay` OpenCode provider with the currently enabled pool models and
  preserves the previous OpenCode configuration for one-click recovery. An
  authoritative empty pool now replaces stale OpenCode models with a zero-model
  catalog instead of leaving an obsolete selection behind.
- Relay-managed OpenCode models now advertise image attachments, so image
  inputs can be selected and forwarded through the pool.
- OpenCode reasoning variants follow the model's explicit Relay reasoning
  policy, so unsupported effort choices are not advertised to the client.
- The application picker remembers whether a connected application should be
  launched immediately, and its compact layout remains consistent across
  desktop window sizes.
- API setup separates the local endpoint, ChatGPT, and OpenCode responsibilities
  while keeping address, port, and copy-only key actions together. ChatGPT and
  OpenCode launch only when the user enables the remembered launch option.
- Tooltips now wait briefly for pointer hover, appear immediately for keyboard
  focus, and remain available for disabled actions without browser-native
  `title` popups.
- The startup screen and application chrome no longer allow accidental text
  selection, while editable fields remain selectable.
- Usage refreshes no longer wait on an extra UI delay, while sign-in, setup,
  and snapshot countdowns share one deadline-based clock instead of separate
  polling intervals.
- The Usage view warms its default report after the runtime is ready and keeps
  a small per-query result cache, so returning to the page renders immediately
  while the latest aggregates refresh in the background.
- Update discovery starts with the application instead of an arbitrary startup
  delay, and compact icon-only controls keep their accessible action names.
- Runtime and usage refreshes are limited to the pages that consume them;
  revision checks, coalesced events, cached aggregates, and bounded clocks avoid
  rebuilding long request tables or blanking Overview during background work.
- OpenCode recovery now mirrors the ChatGPT recovery view with an explicit
  original-config snapshot, creation date, path, and confirmed restore action.
- Relay-owned recovery files now use an application-first layout under
  `recovery/applications`, while legacy recovery directories migrate safely on
  startup without overwriting conflicts.
- Pool configuration can be exported without credentials, previewed as a diff,
  and applied only to unambiguous existing accounts and sources. Desktop and
  user-managed server imports share the same validation and legacy-field merge
  behavior.
- Help, planning, and release documentation now describe the current ChatGPT
  and OpenCode integrations and the actual local storage boundaries.

## [1.1.1] - 2026-08-28

Zenith Relay 1.1.1 is the maintenance release after 1.1.0. It improves
multi-protocol reliability, account discovery, cache-aware routing, quota
visibility, and the everyday desktop workflow without changing the product's
local-first security boundary.

### 1.1.0 -> 1.1.1 at a glance

| Area | Changes in 1.1.1 |
| --- | --- |
| Account access | More reliable ChatGPT subscription discovery, exact-account reauthentication, and preserved catalogs during temporary checks |
| Routing | Stable source ownership for continuations, safer WebSocket recovery, and cache affinity that survives restarts |
| Providers | More complete Responses bridges for Anthropic Messages and Gemini, including tools, streaming, images, thinking, and usage |
| Quotas | Weekly reset-credit automation and clearer separation between provider quota and Standard/Fast request speed |
| Usage | API-equivalent remaining estimate, request-count and E2E-speed analytics, and safer route diagnostics |
| Desktop UI | Clearer source tabs, reliable drag-and-drop policy editing, compact model rules, responsive dialogs, and refreshed help/screenshots |

### Account discovery and recovery

- Newly added ChatGPT subscriptions discover their model catalog with the same
  registered Codex authorization used by the runtime. Accounts that require
  Agent Identity now show quota and models together, with OAuth Bearer kept as
  a safe fallback when no Agent Identity is available.
- A temporary quota or model-discovery failure keeps the last usable catalog
  instead of making an account appear empty.
- Reauthentication can target the exact expired ChatGPT account. A fresh OAuth
  login keeps local routing and settings, and does not invent an expired
  subscription date without new provider metadata.

### Routing and provider compatibility

- Tool-call continuations from Messages and Gemini sources stay on the exact
  source route that created the response, preventing rotation from breaking an
  active task.
- Native Responses WebSocket requests recover strict provider-owned message
  identifiers in the same bounded way as HTTP. Parallel account-backed
  sessions keep their leases and response affinity independent.
- Relay-owned WebSocket timeouts and stream-size failures are reported as Relay
  errors instead of being attributed to a provider.
- Responses Lite follows the provider tool contract with explicit serial tool
  execution and rejects malformed values before forwarding them.
- Responses bridges now cover function, namespace, and direct custom tools
  across Anthropic Messages and Gemini, including tool-choice filtering,
  JSON/SSE continuations, multimodal input, thinking metadata, and normalized
  usage.

### Cache, quota, and usage

- Prompt-cache affinity keeps the original account preferred until a real
  failure, while source priority, exhaustion, health, and bounded spillover
  still apply. Opaque prompt/session bindings persist across Relay restarts,
  and rotating headers no longer split one session into separate cache keys.
- Server pools can automatically redeem an available reset credit when a
  configured weekly quota reaches zero, with per-account locking and cycle
  deduplication.
- The lifetime-based monetary "Potential" estimate is replaced by **API equiv.
  left**, shown only when Relay has complete priced usage for the current
  provider quota window. Activity outside Relay is excluded.
- Overview adds request-count and end-to-end output-speed charts for every
  selected period.
- Usage diagnostics show the attempt number, safe route kind, and endpoint
  route for each request, including failed attempts, without recording hosts,
  credentials, prompts, cookies, headers, or provider response bodies.
- Official OpenAI reference prices for GPT-5.6 Sol, Terra, and Luna now include
  cached-input and cache-write rates.
- Standard/Fast request speed is no longer presented as a second user-facing
  quota. Provider priority metadata does not create another quota meter.

### Desktop workflow

- Reopening ChatGPT and switching within the same adapter no longer rescans the
  full history. History repair now runs only when a profile crosses between
  OAuth, Relay, and API sources.
- API-source editing separates connection settings, model and format routing,
  and per-source pricing into focused tabs. Refresh checks only the saved
  source and stays beside its connection summary.
- Source policies support pointer-based reordering within roles and direct
  drops onto API-first, stabilizer, or last-resort roles. Saving closes the
  editor immediately while Relay persists the policy in the background.
- Pool model rules support pointer dragging with wheel scrolling, visible drop
  targets, and collapsible provider groups. Reasoning dialogs remain readable
  in compact and full-size windows with all backend-provided modes visible.
- README, localized Help, and Overview, Connections, Pool, and Usage screenshots
  were refreshed to match the current three-mode product.

## [1.1.0] - 2026-08-23

Zenith Relay 1.1.0 is the first complete Relay release after Zenith Codex
1.0.5. It changes the product from a small desktop API client into a
local-first personal relay for a user's own ChatGPT accounts and compatible API
sources. Relay is separate from the production Zenith Gateway, Control API, and
account pool.

### 1.0.5 -> 1.1.0 at a glance

| Area | 1.0.5 | 1.1.0 |
| --- | --- | --- |
| Product | Desktop client focused on a single API-key workflow | Local-first desktop relay with a private OpenAI-compatible endpoint |
| Operating modes | One desktop experience | This computer, Choose API, and My server |
| Accounts | Profile recovery and basic local state | ChatGPT OAuth, profile import, account health, quotas, pool membership, and routing |
| API sources | Limited source configuration | Responses, Messages, Chat Completions, and explicitly assigned Gemini routes |
| Models | Basic model presentation | Discovery, semantic ordering, capability-aware reasoning, and price provenance |
| Quotas | Status display | Provider windows, weekly reset credits, scheduled refresh, and confirmation-safe reset actions |
| Usage | Basic timing history | Token/cache/reasoning details, generation speed, E2E speed, and incremental totals |
| Recovery | Configuration repair | Snapshots, verified full restore, OAuth rotation recovery, and portable history repair |
| Deployment | Desktop release only | Cross-platform installers, signed updates, portable Windows replacement, and an optional user-managed server |

### Product and account management

- Added the three explicit Relay modes with local-first state, a generated
  loopback key, and capability-gated management of a server owned by the same
  user.
- Added ChatGPT OAuth sign-in, existing-profile import, account identity and
  availability state, pool membership, configured routing order, proxies, and
  reliable response continuity.
- Added provider quota windows in Connections and Pool. Provider quota,
  direct API-equivalent usage, and optional purchase-cost payback remain
  separate values; a quota percentage is never treated as money.
- Added explicit account export in several transfer formats. Account exports
  contain the OAuth credentials required for the selected import and must be
  handled as secrets. Diagnostics, snapshots, support bundles, telemetry, and
  usage history remain redacted: prompts, response bodies, cookies,
  authorization headers, and raw keys are not recorded there.

### Sources, models, and routing

- Added support for Responses, Messages, Chat Completions, and validated
  Responses-to-Gemini compatibility, including tool-call continuations.
- Added source model discovery, clear price provenance, image generation/edit
  prices, semantic model ordering, and declared reasoning catalog modes.
- Catalog refresh runs as an asynchronous conditional check at startup and
  approximately every 24 hours during an active app session. A deterministic
  spread prevents synchronized daily checks, while 5/30/120-minute retry
  deadlines remain exact after failures. Catalog failures stay visible after
  restart; reasoning modes remain catalog metadata and changing a reasoning
  setting does not probe a provider.
- Reasoning policies apply only to pooled API sources. Native OAuth models keep
  their provider capabilities unchanged.
- Added native WebSocket support and an HTTP/SSE compatibility path for
  providers that do not expose WebSockets.
- Routing follows the configured source order while keeping protocol
  continuations on the correct account.

### Quotas, resets, and usage

- Added explicit weekly reset-credit status and a simple Yes/No confirmation
  flow for an available reset. The automation path is weekly-limit aware; it
  does not confuse a five-hour window with the weekly reset.
- Background quota, model, and wake workers run only while an active Relay
  session is open. Tray-only startup does not perform provider checks.
- Added cache and reasoning token details, requested versus applied reasoning
  effort, provider generation speed, and full-request response speed.
- Usage totals remain available even after detailed request history is cleaned
  up according to its retention policy.
- Pool service tiers now use Standard/Fast terminology and synchronize Codex's
  official priority setting with the selected tier.

### Profile recovery and persistence

- Added reversible Codex profile attachment with one first-launch original
  snapshot, named snapshots, full restore verification, and a visible Yes/No
  confirmation. Hidden pre-restore copies are not created.
- OAuth rotation recovery adopts a newer token for the same account before
  restoring the profile, avoiding false restore failures.
- History repair updates only affected conversations and keeps recovery paths
  portable on Windows.
- Snapshot deletion and history-repair backups use bounded cleanup and explicit
  confirmation safeguards.

### Interface and desktop experience

- Added responsive English and Russian UI coverage for compact and desktop
  windows, a static startup screen, compact tables/cards, and shared dialogs for
  confirmations and errors.
- Model-availability and catalog errors remain visible instead of disappearing
  after a failed check. Global errors open in a centered details dialog and can
  be copied in a redacted form.
- Improved OAuth completion layout, source-route editing, usage request details,
  model price editing, pool card sizing, and semantic model-family ordering.
- Added signed in-app updates, in-place replacement and rollback for the
  portable Windows executable, and release artifacts for Windows, Linux, and
  macOS on x64 and ARM64.

### Optional Relay Server

- Added a standalone user-managed server with encrypted vault storage, durable
  state, management API, protocol negotiation, backup/restore, and strict
  redaction.
- The server is an optional personal deployment. It is not a connection to
  Zenith production systems, and live server acceptance remains a separate
  deferred gate.

### Security boundary

- Relay never receives Zenith production credentials, customer API keys,
  backend tokens, account-pool inventory, provider cabinet credentials, or
  internal Gateway/Control API business or routing logic.
- User-owned credentials can move only after an explicit confirmed transfer to
  that user's own server. Desktop secrets stay in the operating-system
  credential store; server secrets stay in the encrypted user-managed vault.

## [1.1.0-beta.1] - 2026-07-29

- First Zenith Relay product release, rebuilt from Zenith Codex 1.0.5.
- Added the local personal pool, compatible API sources, the three operating
  modes, reversible profile management, usage diagnostics, and the user-owned
  Relay Server.
- Added cross-platform desktop and server release artifacts, updater support,
  localized Help, and the initial production-readiness roadmap.
- This remains a beta: the real-account P0 acceptance path is not complete.

## [1.0.5] - 2026-07-07

- Added response timing to usage history.
- Fixed recovery from broken Codex configuration.
- Improved release version synchronization, updater-manifest publication, and
  release documentation.

## [1.0.4] - 2026-06-16

- Added API display balances.
- Standardized the main-branch and contribution flow for releases.

## [1.0.3] - 2026-06-09

- Published the third Zenith Codex release and fixed release-asset upload
  automation.

## [1.0.2] - 2026-06-07

- Published the second Zenith Codex release with the established desktop
  release artifacts.

## [1.0.1] - 2026-06-07

- Published the first maintenance release of Zenith Codex.

## [1.0.0] - 2026-06-06

- Initial Zenith Codex desktop release.

[Unreleased]: https://github.com/F0RLE/zenith-relay/compare/v1.1.5...HEAD
[1.1.5]: https://github.com/F0RLE/zenith-relay/compare/v1.1.4...v1.1.5
[1.1.4]: https://github.com/F0RLE/zenith-relay/compare/v1.1.3...v1.1.4
[1.1.3]: https://github.com/F0RLE/zenith-relay/compare/v1.1.2...v1.1.3
[1.1.2]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.1.2
[1.1.1]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.1.1
[1.1.0]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.1.0
[1.1.0-beta.1]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.1.0-beta.1
[1.0.5]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.5
[1.0.4]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.4
[1.0.3]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.3
[1.0.2]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.2
[1.0.1]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.1
[1.0.0]: https://github.com/F0RLE/zenith-relay/releases/tag/v1.0.0
