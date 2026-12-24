# Relay Core and Desktop: current architecture

This is the current Desktop and shared runtime reference. Follow a request
from [client profile](APPLICATIONS.md#application-profiles) to [model discovery](CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence),
[selection](ROUTING.md#rotation-and-member-selection), [execution](ROUTING.md#admission-and-retry-limits)
and [usage](USAGE.md#request-records-and-retention).

[Architecture and code map](README.md) · [Target architecture](README.md#target-architecture) ·
[User instructions](../help/en/README.md) ·
[Development and checks](../CONTRIBUTING.md) · [Desktop roadmap](../roadmaps/DESKTOP.md) ·
[Hosted today](../../hosted/server/README.md) · [Hosted target](HOSTED_TARGET.md)

## Contract map

| Question | Current contract |
| --- | --- |
| Which component owns the behavior? | [Scope and ownership](#scope-and-ownership), [core layout](#core-layout) |
| What runs locally, and how does the UI observe it? | [Desktop workspace](#desktop-workspace), [statistics and refresh](#statistics-and-refresh) |
| Where are credentials and private data kept? | [State and secret boundaries](#state-and-secret-boundaries) |
| How do sign-in and imports work? | [Connection checks](CONNECTION_LIFECYCLE.md#connection-checks-and-sign-in), [connector types](CONNECTION_LIFECYCLE.md#connector-registry-and-grant-types), [linked authorizations](CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations), [account move vs. copy](CONNECTION_TRANSFERS.md), [Codex access](CONNECTION_LIFECYCLE.md#native-codex-access) |
| Where do I configure a provider? | [Desktop OAuth switches](CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth), [API sources](CONNECTION_LIFECYCLE.md#api-keys-and-metered-grants), [subscription keys](CONNECTION_LIFECYCLE.md#subscription-keys), [Hosted switches](../../hosted/server/SUPPLY.md#partner-oauth-switches) |
| Why can a model appear but not run? | [Route evidence](CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence), [client catalogs](CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits), [quota](#quota-and-balance-observations) |
| Which member can execute a request? | [Rotation](ROUTING.md#rotation-and-member-selection), [account or paid API](ROUTING.md#account-and-api-supply), [reset rules](ROUTING.md#weekly-resets-and-automations), [admission and retries](ROUTING.md#admission-and-retry-limits) |
| Who owns a continuation or failed request? | [Continuation state](CONTINUATIONS.md#continuations-errors-and-redaction), [transport recovery](CONTINUATIONS.md#transport-recovery), [failure scope](CONTINUATIONS.md#failure-scope-and-cooldowns) |
| Where are image requests handled? | [Native images](ROUTING.md#native-image-operations), [cost estimates](USAGE.md#cost-estimates-and-remaining-quota) |
| What survives protocol conversion? | [Protocol adapters](PROTOCOLS.md#protocol-adapters), [tool catalog](PROTOCOLS.md#tool-catalog), [BPS](BASIS_POINTS.md) |
| How does a proxy affect request context? | [Request timezone](PROTOCOLS.md#request-timezone) |
| What do usage, cache and cost values mean? | [Records and retention](USAGE.md#request-records-and-retention), [exports](USAGE.md#diagnostic-exports), [cache evidence](USAGE.md#reported-usage-and-cache-evidence), [prices](USAGE.md#price-provenance-and-service-tiers) |
| What does connecting or restoring a client change? | [Profile lifecycle](APPLICATIONS.md#application-profiles), [ChatGPT](APPLICATIONS.md#chatgpt-and-codex-settings), [Claude Desktop](APPLICATIONS.md#claude-desktop-profiles), [OpenCode](APPLICATIONS.md#opencode-profiles), [recovery](APPLICATIONS.md#connection-and-recovery) |
| What remains outside the current product? | [Implementation boundaries](#not-provided-by-the-current-implementation), [open Desktop work](../roadmaps/DESKTOP.md) |

## Scope and ownership

Relay is a local-first desktop application, independent of production Zenith
Gateway and Control. Production credentials, customer data, inventory, billing
and routing stay in those systems. [Hosted Relay](../../hosted/server/README.md)
is a separate, restricted server. The two products share execution code, not
account storage or authority.

Core's default `desktop-transport` feature includes the Desktop HTTP client
backed by BoringSSL. Hosted builds Core without default features, including
in local workspace tests. This keeps BoringSSL out of the server's WebAuthn
OpenSSL build. Hosted text dispatch uses its [approved outbound route](../../hosted/server/EXECUTION.md#direct-https-outbound-approval)
even when tested from a Desktop-enabled Core build. Tool response decoding
is independent of the HTTP client.

| Area | Owns |
| --- | --- |
| [`desktop/frontend/src`](../../desktop/frontend/src) | React UI, i18n, snapshots, typed Tauri calls |
| [`desktop/src-tauri/src`](../../desktop/src-tauri/src) | Desktop I/O, credentials, OAuth, profiles, process lifecycle |
| [`crates/relay-core`](../../crates/relay-core/src/lib.rs) | Shared discovery, routing, protocols, quota, scheduling, usage |
| [`hosted/server`](../../hosted/server/src/lib.rs) | [Restricted PostgreSQL installation](../../hosted/server/README.md), access control, vault, admission, execution and settlement |
| [`hosted/worker`](../../hosted/worker/src/main.rs) | Auxiliary worker and [link protocol](../../hosted/worker/src/lib.rs), not an independent scheduler |
| [`hosted/web`](../../hosted/web/src) | [Public site, customer and owner workspaces](../../hosted/web/README.md) backed by the Hosted server |
| [`shared/frontend`](../../shared/frontend) | Base styles, presentation components and helpers, control-local feedback, and read-only data shapes; no application state, IPC or HTTP |
| [`crates/relay-core/catalog`](../../crates/relay-core/catalog/README.md) | Versioned model policies and export schemas bundled with the shared core |
| [`scripts`](../../scripts) | Build, setup, verification, release and maintenance commands; shared helpers in `lib` |
| [`docs`](../README.md) | [Architecture](README.md), [roadmaps](../roadmaps), localized Help and release history |

Desktop Rust owns secrets, provider calls and routing, using `relay-core`
in-process. Closing the desktop window leaves the local process
running; explicitly quitting stops it. LAN access shares that same local runtime.

### File organization

Rust uses `module.rs` with child files in `module/`; for example,
`desktop/src-tauri/src/codex_config.rs` owns `codex_config/auth.rs`,
`codex_config/provider.rs`, and `codex_config/tests.rs`. Keep module declarations,
imports, and tests aligned when moving a file. Put large unit suites in
`module/tests.rs`. In `relay-core/tests/`, group integration scenarios under
their test target (`accounts/`, `gateway/`, `scheduler/`); reserve `support/`
for reusable helpers. Compatibility readers and recovery backups remain with
their owners for supported saved data.

Desktop runtime assembly, live-policy synchronization and rollback live in
`desktop/src-tauri/src/local_pool/runtime.rs` and `runtime/`, shared by commands,
refresh readers and account operations. Gateway-key persistence lives in
`store/gateway_keys.rs`, with secret cleanup in `store/secret_store.rs`.
Call these owners directly outside `commands/`; runtime tests stay beside
their implementation rather than under the IPC command tree.

Client integrations live together under `local_pool/profiles/`: `codex/`,
`opencode/`, and `claude_desktop/` own their configuration, recovery and tests;
`profiles/catalog.rs` prepares Codex catalogs for attachment and refresh.
Runtime calls the profile refresh coordinator directly. Desktop command
registration references the owning integration modules without changing IPC names.

Desktop UI lives in `desktop/frontend/src/features/relay`: `pages/` owns page-specific
views and models, `components/` groups cross-page views by domain, `state/` owns
shared state, `api/` owns typed IPC, and `shell/` owns navigation. Cross-page
domain helpers stay at the feature root. Keep Hosted-only features and API
clients in [Hosted web](../../hosted/web/README.md#structure).

In both frontends `@/` resolves to that client's `src/` and `@shared/` to
`shared/frontend/`. Keep nearby imports relative. Group shared controls,
their logic and component styles by domain; `styles/` holds shared tokens,
shell and page styles. Neither client imports the other's source. Keep unit
and browser tests under the owning client's `tests/unit/` and `tests/e2e/`;
only shared scenarios belong in `shared/frontend/test-fixtures/`.

`scripts/{build,setup,check,release,maintenance}/` groups
commands by purpose; helpers used only by one group stay in that group.

Browser tests keep the public mock helpers in `desktop/frontend/tests/e2e/tauri-mock.ts`,
scenario option domains in `tauri-mock/options.ts`, and the self-contained
WebView initializer in `tauri-mock/runtime.ts`. The initializer must remain
serializable without module closures; its imports are type-only.

## Core layout

Paths in this table are under [relay-core/src](../../crates/relay-core/src).

| Module | Responsibility |
| --- | --- |
| [gateway](../../crates/relay-core/src/gateway.rs) | Local HTTP/WebSocket ingress, body limits, execution, streaming, public errors. [Hosted execution](../../crates/relay-core/src/gateway/hosted.rs) is called in process, not mounted on that router. |
| [transport](../../crates/relay-core/src/transport.rs), [diagnostics](../../crates/relay-core/src/diagnostics.rs), [failure policy](../../crates/relay-core/src/failure_policy.rs) | Shared HTTP exchange contract, cache memory measurements and failure effects. Gateway execution decides whether an attempt can be retried. |
| [runtime](../../crates/relay-core/src/runtime.rs) | Configured sources and keys, authorization, candidate leases, model projection, session state |
| [scheduler](../../crates/relay-core/src/scheduler.rs) | Capacity, selection, affinity, cooldowns, refresh and rotation policy |
| [protocol](../../crates/relay-core/src/protocol.rs) | Wire contracts, native forwarding, typed codecs, terminal validation, replay |
| [accounts](../../crates/relay-core/src/accounts.rs), [providers](../../crates/relay-core/src/providers.rs) | Token authority, account-route group policies, connector registration and provider-specific transport |
| [sources](../../crates/relay-core/src/sources.rs) | API-source endpoint configuration, discovery, service profiles, statistics |
| [model metadata](../../crates/relay-core/src/model_metadata.rs), [catalog reader](../../crates/relay-core/src/catalog.rs), [bundled data](../../crates/relay-core/catalog/README.md) | Reference identity, capabilities, native-protocol and display policies |
| [quota](../../crates/relay-core/src/quota.rs) | Provider quota observations and their freshness |
| [usage](../../crates/relay-core/src/usage.rs), [pricing](../../crates/relay-core/src/pricing.rs) | Request/attempt telemetry and API-equivalent estimates |
| [automations](../../crates/relay-core/src/automations.rs), [request timezone](../../crates/relay-core/src/request_timezone.rs), [tool policy](../../crates/relay-core/src/tool_policy.rs) | Shared explicit background and request policies |

Desktop IPC DTOs, including `DesktopCapabilities`, live in `protocol/management/`.
They are separate from model and provider capabilities in `model_metadata/` and `sources/`.

Usage query normalization lives beside its DTO and takes an explicit observation
time. Desktop supplies protected route-identity facts to core policies and owns
credential access, dispatch fences, atomic persistence and rollback; automation
route remapping lives in `automations/`.

A pooled request follows this lifecycle:

1. Decode the client's contract; authenticate its request key and scope.
2. Resolve the real model, continuation owner, eligible routes, and admission.
3. Lease one physical member; prepare credentials, policy, and wire request.
4. Execute through the selected transport within the logical request's budget.
5. Validate the terminal outcome and retain known usage, including failures.
6. Release capacity; publish usage and only valid reusable continuation state.

The owning execution paths are [client requests](../../crates/relay-core/src/gateway/execution/request.rs),
[account requests](../../crates/relay-core/src/gateway/execution/account.rs)
and [WebSockets](../../crates/relay-core/src/gateway/websocket.rs). They share runtime,
protocol, authorization, and scheduler policy; transport-specific orchestration
does not grant a different retry or ownership contract.
Account-only attempts retain explicit outcomes for completion, returned failure,
repair and candidate-selection retries, and unknown execution. A collected invalid
or incomplete result stays a failure; an unreadable body stays execution-uncertain.
Repair exhaustion retains the logical request identity and each physical attempt's
own reported usage, without another dispatch after an uncertain result.

[Execution state](../../crates/relay-core/src/gateway/execution/state.rs) owns request-local retry history and continuation/repair
state shared by HTTP and account-only controllers. HTTP selection, preparation,
dispatch, rejection, buffered completion and stream bootstrap borrow that typed
owner or its retry component. Rejection collection, repair and settlement carry
the same owner through their stages. Account-only stages retain prepared
continuation facts instead of deriving them again from a rewritten body.
Identity, budget, leases and recorded outcomes keep their owners.
The shared budget records a physical dispatch and its visited member together.
Admission checks that member against current routes; local preparation failures
exclude only the exact incompatible route.
With route recovery enabled, proven pre-execution throttling or model-capacity
rejections first retain the selected candidate in that shared request budget.
The existing admission queue waits without holding a lease, respecting provider
cooldowns and exponential request-local pacing with jitter. This preference lasts
at most 30 seconds, retains its original deadline through retries and transport
handoffs, and revalidates scope, route permissions and credential incarnation.
It neither refunds physical dispatches nor materializes opaque history merely
to escape a temporary rejection. On expiry or invalidation, portable routes
resume ordinary selection; SIWC requires an explicit structured transient code
and cannot gain a cross-account fallback from this temporary-error policy.
If the next owner-only backoff reaches or exceeds that deadline, Relay returns
the provider refusal immediately.
Quota, authentication, partial output and uncertain
execution keep their separate recovery contracts.
A structured SIWC subscription-quota 429 before execution permits an eligible
handoff under the [dispatch rules](ROUTING.md#admission-and-retry-limits).
For a WebSocket client, waiting after that refusal is bounded by the configured
window (at most 30 seconds) from receipt of the current `response.create`,
even with persistent waiting enabled. A late refusal can still use an immediately
available eligible route without queuing. The separate dispatch window starts
at the first refusal. Neither limit interrupts a running generation.
For HTTP clients the window starts at the refusal; persistent waiting suspends
it until disabled. A reset at or beyond an active deadline skips the wait, not
the provider cooldown. Neither another rejection nor a transport handoff extends
the deadline.
If the final account refusal is this SIWC quota error, an unrelated pause
on another route does not replace its `429 insufficient_quota` with a pool
`503`. Mixed pauses alone still do not establish a quota refusal.
The support summary's `reportedTiming.waiting` uses the final request snapshot:
`skippedQuotaDelayMs` is a rejected scheduler proposal, not time spent, an
upstream header or a queue timeout.
An incompatible alternative route does not disable persistent recovery while
at least one configured route still accepts the request. The compatibility set
excludes permanent preparation failures, not temporarily exhausted or already-tried
members. Opaque continuation stays with its valid owner; turning recovery off
wakes the waiter and returns the original refusal without another dispatch.
An internal HTTP materialization retry moves its existing state, retaining
consumed repairs and request-local preparation exclusions.
`runtime/models.rs` owns model registry and editable model policy while retaining
separate locks and the shared visibility handle observed by candidate leases.
`runtime/provider_state.rs` groups the remaining graph-local provider state:
`RuntimeSourceState` owns connectors, discovery/proxy clients, bindings and
recovery delays; `RuntimeAccountState` owns account executors, principal groups,
passive quota and breaker state; `RuntimeProviderMetadata` owns reference-catalog
handles and existing native-model, transport and refresh-hint observations.
Each existing lock, cache limit and invalidation retains its boundary. Policy
edits preserve these owners and shared catalog handles; model policy stays with
`RuntimeModelState`, and conversation stores remain with their existing owners.
Source-policy batches validate every participant before publishing scheduler
rules and recovery delays together. The commit holds the scheduler lock, then
the recovery-delay map lock, and notifies waiters after releasing both. Recovery
readers copy their delay and release that map before settling scheduler state.
Policy-only source/account, visibility and key-scope edits retain the listener
and runtime graph. Dispatched streams keep their leases and saved continuations;
pending sends revalidate the current policy. The dispatch's credential revision
survives policy edits, while a replacement login invalidates it even when token
generation numbers match.
Desktop uses the same managed key scope at startup and on live updates:
saved local membership, with an installed route required for API sources.
Runtime credential checks can block a saved account without rewriting the key
scope; restoring permission does not require a scope edit.
Runtime reconstruction derives quota exhaustion and limiting reset timestamps
from durable quota snapshots. Legacy cooldown maps and failure counts do not
become hard admission evidence when rebuilding account executors.
Request routing diagnostics retain an optional `providerBackoff` with the
normalized provider deadline and its candidate-wide (`*`) or model scope.
When known, `observedAtMs` retains the local clock used to normalize that exact
deadline. Equal deadlines retain the earliest known observation. Storage times,
reads, membership refreshes and shorter hints never replace it; older records
without an observation time remain unknown.
HTTP, SSE, WebSocket terminals and deferred discovery retain the paired deadline
and observation from hint normalization through settlement. Re-reading an already
normalized `Retry-After` does not renew it; combined observations compare absolute
deadlines rather than relative durations from different clocks. HTTP error replies
derive `Retry-After` from the remaining interval. WebSocket body reset hints stay
with the shared parser instead of becoming synthetic provider headers.
WebSocket initial-rejection errors carry that normalized `retry_at_ms` through
retry selection and client error serialization. Subscription reset evidence stays
bound to account origins; API-source errors use only their explicit retry hints.
Existing hint parsing and bounds apply; local recovery floors and circuit
delays remain separate in the effective `retryAtMs`. Absolute `resets_at` values
retain millisecond precision in both Unix-second and Unix-millisecond forms,
including resets within the current second. Expired values may fall back to
explicit relative hints, without reviving an expired deadline. Missing or
expired provider evidence stays absent. The scheduler settles and reads this evidence under its
existing lock and credential-revision guards. Confirmed shared-rate buckets
retain their paired deadline and observation time, without borrowing other limits on the same
model or extending the clock with inferred group backoff. Desktop usage storage
preserves it for measurement, without credential provenance. Support exports
classify the scope and replace model IDs with report-local references; these
records are not an authority for restoring admission deadlines after restart.
Policy-only visibility, key-scope and source-model edits leave dispatched native
WebSocket responses and their leases intact; queued requests check current
permissions before dispatch, and restored access retains valid connection history.

## Desktop workspace

The desktop entrypoint is `desktop/src-tauri/src/desktop.rs`. Explicit source launches
retain read-only access to saved legacy keys. Profile backups and history
recovery belong to the pool integration.

Data pages adapt to the width left by the sidebar. Connections and Pool share
compact card typography and quota alignment. Keep pool value labels visible
and filter current errors independently of subscription plans. Use the Desktop
tokens in `desktop/frontend/src/styles/tokens.css`; reserve the primary action
for the next step. Settings, dialogs and reading content have bounded widths.

Overview distinguishes missing connections from a period with no requests.
Its account filter lists each card once and scopes usage and weekly capacity
to its current connection IDs, including inactive methods. Switching methods
keeps the card selected. Matching display names never combine cards.
Keep recorded usage and weekly measurements visible independently of current
inventory. Loading and failed reads are not evidence of zero usage.

Live activity keeps each candidate's newest event within its runtime generation.
Events from different candidates may arrive out of order; a late release still
updates that candidate without moving the latest global activity marker backwards.

The mode picker offers Computer and Relay Hosted. Switching does not stop
the local API or upload inventory. There are two independent access paths:

- The [owner controller](../../desktop/frontend/src/features/relay/shell/useHostedAdmin.ts)
  can contact a saved server to restore its embedded session without prompting.
  An explicit sign-in uses the server origin. The embedded panel uses Hosted
  authorization, not a device grant or direct access to Desktop commands.
- The [device view](../../desktop/frontend/src/features/relay/pages/hosted/HostedServerPage.tsx)
  reads an existing pairing locally. **Check access** contacts the reviewed
  server. The OS credential store holds the device secret separately from
  accounts and pool keys. The [connection form](../../desktop/frontend/src/features/relay/pages/hosted/HostedConnection.tsx)
  can check or forget a pairing, not create one from an invitation. The
  [native preparation command](../../desktop/src-tauri/src/launcher/hosted_device.rs)
  is not a button in that form. See [device permissions](../../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices).

The retired personal-server desktop mode migrates to Computer. Its transport,
IPC commands, background reconciliation, transfer state machine and UI are removed.
Saved server metadata and incomplete operations are archived without deleting
credentials. Affected local accounts remain disabled and outside the pool.
Explicit local recovery requires confirmation that the external owner is stopped;
it releases the saved ownership tag but does not enable the account or contact the
old server. No retired server runtime is shipped; the new Hosted process does not read that state.

Computer API binds loopback by default. Explicit LAN sharing binds IPv4 and
admits only private IPv4 peers with a literal private Host and no browser Origin.
A separate credential-store request key gates network inference; local profiles
keep their loopback URL and key. Both keys use the same runtime and scheduler.
Scope changes persist and restart a running listener with rollback on failure;
they never start a stopped API. No management API, firewall rule, port forwarding,
or public-internet exposure is provisioned. LAN HTTP requires a trusted network.
Automatic startup shares the settings transaction lock with stop and configuration
changes, then reads the committed enabled state, port and bind scope.
Manual and automatic starts use the same [launch path](../../desktop/src-tauri/src/local_pool/commands/gateway/lifecycle.rs).
The [host](../../desktop/src-tauri/src/local_pool/host.rs) snapshots `gateway.lifecycle`
and the runtime together. `starting`, `stopped` and `failed` have no listener;
`running` and `degraded` keep `gateway.running` true. A failed account sync
after bind leaves the API available. A failed bind or unexpected exit does not.
The UI uses a reason code, not native error text. Past failures to save usage
or response ownership are separate warnings, not listener health.
Stopping or pruning a finished listener withdraws its published runtime before
draining connections. Idle route receivers retain no runtime/storage state;
already-dispatched work keeps its own state while finishing or being cancelled.
The connection panel lists private IPv4 addresses by operational interface rather
than guessing from the default route (which may use a VPN). While visible, it
refreshes on focus, reconnection and every 15 seconds without changing the listener.

Startup paints a themed, localized HTML loader before importing the React UI.
It reports interface/data loading, not invented progress percentages. For an
existing setup, the shell is revealed after its first paint without waiting for
the runtime snapshot. Navigation, Settings and Help remain usable while data
loads. Pages restore their last successful data, without skeletons, dimming or
loading copy, and refresh quietly. With no previous data, unknown content stays
absent until a successful read or a retryable failure, never a false empty
inventory. First-run setup retains the HTML loading/reload fallback.
Bundle failures can reload without clearing settings, and render failures reveal
the existing error boundary. Secondary page code loads on navigation intent
(hover, focus or click), not automatically after runtime readiness. Unvisited
pages do not mount, fetch reports or restore their saved Usage previews.
Navigation keeps the actual current screen until the target JavaScript and CSS
are ready, then renders the prepared component directly without a first-use
Suspense frame. On a cold Usage visit, the current page also stays visible for
up to 250 ms while the first report loads. A slower read leaves the filters usable.
The latest click/mode wins; failed imports retain the current
screen with a retry action. The interactive metric still waits for a successful initial snapshot
and paint; revealing navigation does not record backend readiness or health.
Opening folders, exporting accounts or Usage, and copying an API key do not
reload the full runtime. Rotating a key and other runtime mutations retain
their refresh. Settings reuse immutable native storage roots only within the
current renderer; mutable diagnostic settings still revalidate.
Network observation does not restart for unrelated busy/feedback
changes, and an older network read cannot undo a completed sharing change.
Cancelling an account or Usage save dialog settles silently. The account export
editor keeps its description and selection for retry; success feedback follows
an actual file save or completed clipboard write.

### Desktop storage

Settings shows the resolved locations, not paths reconstructed by the renderer.
Release defaults (`root` below means the Relay directory in the second column):

| OS | Root | Preferences | Catalog cache | Logs |
| --- | --- | --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Zenith Relay` | `root\config` | `root\cache` | `root\logs` |
| macOS | `~/Library/Application Support/Zenith Relay` | `root/config` | `~/Library/Caches/Zenith Relay` | `~/Library/Logs/Zenith Relay` |
| Linux | `~/.local/share/zenith-relay` | `~/.config/zenith-relay` | `~/.cache/zenith-relay` | `~/.local/state/zenith-relay` |

Linux respects absolute `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`
and `XDG_STATE_HOME`. Shared bases get distinct subdirectories. See the
[development overrides](../CONTRIBUTING.md#prepare-or-run-desktop).

Under the root, `data` holds `database/relay.sqlite` and its sidecars, the
encrypted `vault` and migration markers. `recovery` holds application and
repair backups. `profiles` is for Relay-managed WebView state, including
per-origin embedded Hosted profiles on Windows. macOS keeps the system
WKWebView store in release and uses an ephemeral dev window. `temp` holds
pending work, locks and temporary sign-ins; it is not the catalog cache.
External client profiles and user-selected exports stay at their own paths.

Startup relocates known files before loading preferences or opening a window.
Linux adopts the old `Zenith Relay` data directory as a unit. Conflicting
working profiles are never merged; differing preferences stop the migration
with both copies intact. Old private sign-in directories are not reused.
`appearance.json` imports missing display choices from WebView storage and
mirrors changes there for early paint. Account selections, server addresses
and cached reports are not part of this file.

### Diagnostics and native work

The existing Debug mode also enables `pool-rotation` records (`kind: rotation`)
in Operations. Capture uses the actual pre-reservation request and its affinity,
including failed admission. A blocking worker explains every candidate's eligibility,
expiry/reset evidence, load, effective weight and first eliminating stage. Its
fallback ranking excludes earlier physical members against the same fixed snapshot;
it is not a prediction of future requests. The walk stops after 256 ranks and
reports whether it is complete. Two pending snapshots bound the queue; dropped
snapshots are counted in the next summary. IDs and model names are hashed.
`trace` groups the rows of one decision; `rotationRequestTag` links decisions
for the same logical request without reusing request counters across restarts.
Disabling Debug stops capture and invalidates pending records, including across
off/on toggles. This uses the existing operation-log retention without a separate
setting, renderer panel, polling or provider calls.

Memory monitoring is log-only and debug-gated. Startup, enabling debug and opening
Logs/Operations collect a native snapshot on a blocking worker; there is no polling
or renderer heap/DOM walk. `logs/operations/operations-*.jsonl` records only Relay
and descendant WebView process measurements, build type and fixed-name native
cache accounting, correlated by `sampled_at_ms`. It excludes command lines and
cached payloads and does not replace operation breadcrumbs.

OS memory, serialized bytes, allocation estimates and configured SQLite budgets
are separate measurements, not additive process totals or a complete heap profile.
Immutable payload accounting can be reused without retaining old catalogs;
mutable caches and OS memory are sampled fresh. Missing or busy measurements
remain unavailable, not zero.

Diagnostic JSONL appends synchronously, resumes the newest daily part and retains
1 MiB parts with 14-part error/operation retention. Interrupted-stage recovery
alternates two sequenced files: a torn newer slot falls back to the previous
complete slot after restart. Legacy stage files remain readable; clean exit clears
stage state. Writes validate their directory boundary. History uses SQLite WAL/FULL
durability independently of diagnostic files.

Routine operation records check Debug before constructing or persisting a stage.
Explicit recovery breadcrumbs, errors and crash reports remain active independently.
Optional performance jobs share the Debug-session fence with rotation traces;
disabling Debug invalidates queued samples, including across off/on toggles.

The fixed `account-subscription-probe` operation remains readable in JSONL and
interrupted-stage markers. This exception applies only to the operation field;
detail values, extended account-like tokens, credentials and free-form text keep
their existing redaction.
Recognized credential patterns are redacted from error-code fields as well as
diagnostic text; canonical error labels remain readable.

Native snapshots, renderer timing writes and blocking configuration, filesystem
and network-interface reads run off the window thread. Results include completed
validation and storage errors. Debug-only snapshot timing separates native preparation,
queue/worker waits, IPC, paint and interactive readiness; preparations of at least
250 ms also record fixed-name stages. Every successful debug-enabled native snapshot separately
records `snapshot_lock_wait` with the fixed context `store`, including zero and
sub-millisecond waits. It measures acquisition of the local store mutex, excluding
work performed while holding it, SQLite locks and asynchronous worker queues.
Slow snapshots also retain `inputs_*` components taking at least 50 ms: gateway
lookup, store wait and read, warnings, source checks and account facts. These
and the lock measurement are subsets of `inputs`, not additive stages. A timing
batch commits atomically, including retention, and contains no account, source,
model or credential values.

Without Debug, native snapshot stage buffers and performance storage jobs are
skipped. Renderer timing commands retain their existing input validation and IPC
shape but do not enqueue storage work. Existing samples keep their retention.

The Codex client-auth observer confirms transitions five seconds apart, then
backs off repeated stable observations to 30 seconds and unavailable clients
to 60 seconds. Profile changes and unconfirmed observations reset the delay.
Filesystem/process discovery runs on a blocking worker and reuses process storage;
each probe rechecks all process identities and ambiguous CDP ports stay unobserved.
This observer remains independent of Debug and does not authorize pool requests.

Usage maintenance keeps its bounded transactions and one-minute backlog retries.
An unchanged database sleeps until its next retention deadline, capped at one hour;
new usage/capacity revisions are checked within one minute. Expired in-memory
tool caches still receive their nonblocking one-minute cleanup independently.

Performance history retains the latest 128 samples per metric, or 256 for the
multi-stage `snapshot_stage` metric, for up to 30 days and 2,048 rows overall.
Frequent snapshots cannot evict rare startup, navigation or command timings
merely by advancing SQLite row IDs. Retention counts actual rows after pruning,
uses a metric/ID index, and remains atomic with each timing batch. Schema 45
applies these bounds to existing diagnostic samples without changing request
history or application settings.

Each Desktop state admits one full runtime snapshot before reading its inputs;
clones share that bound separately from the setup mutation lock. Cancellation
retains the slot until blocking work finishes. Input capture, including store
and credential-cache lock waits, runs in the same blocking worker as projection;
it does not stall the asynchronous command executor. Inputs are read before the
runtime handle, after admission and worker dispatch. Routing previews use the
current inventory/catalog, reuse admission only within that snapshot and never advance
live rotation; ambiguous ranks stop the preview. Presentation indexes and saved
model ordering provide no route, quota or authorization evidence. Preview eligibility
intersects global hidden-model visibility with key model rules; hiding a model
cannot open a key's closed allow list.

### Metadata and query caches

Metadata caches persist validated source envelopes rather than the merged JSON
tree in the current version-2 bundle. Retired single-source caches and auxiliary
sidecar files are not restored; normal reference refresh rebuilds the cache.
An invalid cache does not prevent startup. Immutable catalogs, pricing and
indexes can be shared across unchanged
revisions; refresh failure retains prior data and updates status. Freshness changes
recompute metadata winners even after HTTP 304. Within the exact provider/model
scope, fresh sources win and stale sources only fill missing fields.
Conditional catalog requests prefer gzip and also accept uncompressed JSON.
Each source's byte limit applies to both the received and decoded body; a
decoding failure retains the last valid catalog.
Reference refreshes validate every record's structure and nonempty bounded string
identity before replacing its source envelope. A mixed valid/malformed response
retains the previous source revision, models and efforts as stale, including
after cache reload; other reference sources can still refresh independently.
Unique scoped identities share the merged catalog's total model limit across
providers and fresh/stale sources. Overflow rejects the replacement before writing
the cache or publishing a snapshot; updating an existing identity at the limit
remains valid. An oversized cached combination retains its source envelopes,
records an invalid-cache state and schedules startup refresh without exposing a
partial catalog. Supported primary map/array forms, provider model-key defaults,
LiteLLM specification/alias records and unknown extension fields remain accepted.
Source contracts:
[models.dev](https://models.dev/#api), [experimental v2](https://github.com/anomalyco/models.dev),
[OpenRouter](https://openrouter.ai/docs/guides/overview/models),
[LiteLLM](https://docs.litellm.ai/docs/proxy/model_cost_map),
[Vercel AI Gateway](https://vercel.com/docs/ai-gateway/models-and-providers)
and [Cerebras](https://inference-docs.cerebras.ai/api-reference/models/public-models).

Each source tracks record and populated limit, tool and reasoning field counts.
A drop of at least half from a count of 20 or more holds that source's
replacement until the same revision is downloaded again. The last accepted
envelope stays stale; a 304 confirms it, not the candidate. The cache binds a
pending hash to the accepted revision, not the candidate body or validators.
The accepted baseline is rebuilt from validated source data. The last merged
change is process-local. The [public export](../../crates/relay-core/catalog/README.md#export-for-consumers)
describes coverage and field evidence separately from account capabilities.

Provider-specific models.dev, OpenRouter and LiteLLM records retain their hosting
namespace, including qualified IDs. Canonical presentation links do not import
another host's limits or enums. Provenance/conflicts retain source revision,
provider and scoped record ID, including legacy compatibility. Invalid limits
remain unknown. Independent reasoning evidence is preserved before merging;
price aliases and conflicts retain their established resolution rules.

Vercel and Cerebras public metadata precede supplemental aggregators only in
their exact host scope and freshness partition. No endpoint configuration,
prices or quotas are imported from those feeds. Unknown qualified IDs cannot
borrow a reference just by matching the final name. Registered punctuation
spellings preserve the full path. Decimal/dashed reasoning hints require the
same host, subpath and variant and cannot override explicit controls.

An independent conditional v2 download includes the `openai-codex`,
`openai-chatgpt` and `google-ai-plan` namespaces. Fresh v2 provider details
precede v1 provider details; a failed source retains its validated envelope.
The v2 API map describes a provider's reference protocols, not usable routes.
Relay imports neither transport configuration nor request presets from that map.
Reference-only cache policies, media formats, tool flags and retirement hints
are separate from route capabilities. Effort, toggle and token budget controls
can coexist. Mandatory reasoning is distinct from a default-on preference;
neither introduces an effort level or a Codex client mode.

The minute maintenance worker releases expired tool presentations and validators
without changing TTLs or limits; busy locks are skipped and request-owned handles
remain valid. Quota-equivalent caches are account/window scoped. Corrections
invalidate both old and new owners; price/window changes, retention, clearing and
purges invalidate reuse. Revision checks fence late reads. History clearing deletes
logs, attempts, rollups and weekly-capacity state in one transaction, then
invalidates caches only after commit.

### Usage loading and display recovery

Usage loads the selected sends page (50 by default) and period summary on demand.
Model/member tabs request their own aggregates; filter choices cover the whole
retained period and load when a filter opens. Neighboring pages and diagnostic
payloads are not prefetched. The renderer keeps the last selected live report.
One loader serializes native reads and collapses queued revisions/filter changes
to the latest active intent. Leaving cancels queued work; late results cannot
satisfy a newer revision or reopen a dismissed detail dialog.

History, retention and pricing events invalidate both Usage and Overview, even
when closed. Each mounted report coalesces writes independently, including writes
during its first read before navigation finishes. A hidden window defers the
refresh until visible; returning without a write does not trigger a read.
General runtime events invalidate cached Usage pages for the next visit. Rolling
periods retain their freshness bound. Same-query refreshes retain the completed report,
including on failure; a new query shows absent content or a read error until its
own result arrives. Unknown counters never become zero or a false empty report.
Request-ID search commits after a 250 ms pause; clearing or leaving cancels it.

Desktop export streams one redacted diagnostic per retained request matching
the active send filters, independent of pagination. `matchedAttempts` identifies
the matching sends (0 means a local rejection); other retained attempts provide context.
Usage export schema 2 stores bounded schema-4 diagnostic bodies under `requests`.
`diagnosticSchemaVersion`, `semantics`, `privacy`, `appVersion`, and `exportedAt`
are written once at the root. References match by identifier kind within one
file and are regenerated for every export. Single-request diagnostics keep a
self-contained schema-4 document.
The usage export's `cacheBreakdown` counts only matching SIWC sends from each
bounded summary, before byte trimming. It separates missing evidence, local
rejections, other endpoints and omitted matches. Workloads use recorded task
markers, with unmarked successes under `conversation`, verified intermediate
lookups under `tool_discovery` (not failed sends), and failures under `unknown`.
Each breakdown uses only complete, consistent input/cache pairs:
`cacheHitBps` is the token-weighted fraction in basis points, rounded down
(null for zero input). Full reasons, catalog changes and resets overlap.
`physicalFullByRoute` counts each physical full send once, by observed reset
or, without one, planner reason (otherwise unclassified). Route changes compare
with the last completed request in scope. A first observation proves neither
a new conversation nor socket eviction.
`newSessionTransitions` splits physical `new_session` WebSocket full sends by
that route comparison and the immediately preceding matched SIWC attempt in
the same request. `first_attempt` needs no predecessor. `after_quota_refusal`
requires a quota 429 with `retry_selection`, `after_discovery` a valid lookup.
Other observed sends stay separate from missing, filtered or non-SIWC evidence.
`affinityReasons` and `healthFilters` count only the corresponding observations
on the current send, not inferred reasons for losing a connection.
Optional `warmRanking` totals count alternative candidates at each filter;
`observedSends` counts the sends with that evidence. Absent data is not zero.
`openingPreparation` splits physical WebSocket full sends for new sessions and
credential or authorization resets by the observed OAuth preparation result.
`restoredCatalog` counts full sends with `socketRestoredTools` on opened versus
reused sockets, not calls or avoided lookups.
Within each workload, `catalogRemovalHistory` groups observed removals by input
boundary and `newSessionRuntime` groups new sessions by graph publication.
Both count only full sends with the corresponding evidence.
`catalogRemovalByMode` compares physical full sends and continuations at catalog
removal, not subsequent tool-disabled turns. `catalogRemovalSearch` groups
successful physical tool-disabled deltas at removal on reused sockets by the
web search declaration (retained, removed, absent, added or unobserved), not
search execution. `zeroCachedSends` counts positive input with an observed
zero cached count, never missing counters.
For these same deltas, `catalogRemovalInput` separates smaller inputs from
other valid parent/current pairs. `catalogRemovalTransformations` groups
reported reasoning removals, prioritizing observed prefix mismatches; partial
or unknown entries without that evidence are inconclusive. An absent report
is not an empty list. Neither comparison establishes why a cache read changed.
`catalogRemovalControls` splits the same deltas by changes to the actual
`tool_choice` and `parallel_tool_calls` fields (either, both or neither).
Changed `tools` and unobserved controls have separate buckets. Each bucket
compares the prefix-mismatch count with the exact socket parent's count:
`from_zero`, `increased` from a positive count, `same_count`, `decreased`
or `unobserved`. `ordinaryPrefixMismatch` compares other successful physical
WS deltas with a baseline, excluding disabled catalogs and lookup transitions.
Equal counts do not establish item identity. These observations do not
change client restrictions or generate probe requests.
`catalogRemovalSuffix` splits these removal deltas by wire controls and
the new input. A function or custom tool result first gives `result_only`,
`result_plus_one` or `longer_result_suffix` by item count. Other first items
and missing evidence stay separate. The shape does not explain a cache miss.
`catalogResultPlusOne` breaks down two-item result suffixes by the observed
`secondSuffixKind` and the same wire controls. Missing kinds are not inferred.
`continuationPairs` compares successful physical deltas on reused sockets:
ordinary or catalog removal by actual wire controls, then duplicate trace
omissions (older input, parent output, both or neither), then whether the
parent read at least 90% of its input from cache. Older rows with missing
observations never imply zero omissions. Both sides need valid counter pairs
and positive input; neither can be a lookup round. `parent` and `current`
are weighted separately over the same pairs. Only current usage contributes
to totals. `prefixMismatch` counts trends within each group.
`catalogAdditionHistory` groups physical full sends adding a catalog by
shorter and/or changed public input, markers alone, exact prior input prefix
or missing evidence. Matching input alone cannot establish a continuation.
`catalogRemovalRejections` groups failed history checks when the catalog
disappears. For a rejected prior input, `catalogRemovalFirstItems` groups the
first differing previous item by kind and `catalogRemovalBlockers` only the
first proven blocker, without substituting an older first difference.
`catalogRemovalPatterns` distinguishes
a shorter input, a content difference anywhere in the overlap, or only marker
changes (in that order). These views overlap; missing evidence is not a match.
`catalogDisabledContinuations` counts the subset of continuation sends that
retain a discovery prefix with all tools disabled, not extra usage.
`measuredPayloads`, `jsonBytes` and `bodyBytes` use observed physical byte pairs
independently of token coverage. `socketFrameBytes.measuredFrames` counts only
WebSocket sends with a complete breakdown matching their JSON size. Legacy
rows without sections do not dilute those totals.
`continuationCache` compares measured, successful
or intermediate WS deltas with their own completed parent, excluding final
projections. It separates disabled catalogs, lookup transitions and smaller
inputs before comparing the absolute cached counts. `cacheDropFirstItems` groups
the remaining decreases by first suffix item, without attributing a cause.
Uncached input is neither a quota debit nor a prediction of recoverable savings.
`quotaRefusals` counts matching physical SIWC quota 429s. `retry_selection`
records reselection, not eventual success. `returned_after_discovery` requires
a returned failure on a later send with recorded completed discovery rounds
and timing. Other cases stay separate. A completed lookup is execution:
do not replay that logical request on another account.

Native usage reuses up to four exact-scope/history/pricing summaries within one
2 MiB retained-data budget, excluding diagnostics, events and filter inventories.
Oversized results return uncached. Writes, corrections, retention and clearing
invalidate summaries and revision/period-scoped filter choices. Sends-only counts
are lower bounds; the optional IPC `includeReport` flag defaults to full reports.
Cache-session queries select the exact chat, candidate and model before limits
and window functions, preserving earlier touches and TTLs.

Overview and Usage support all consumption, conversations, memory and other
background-work scopes. Explicit retained task markers establish scope, including
blocked memory operations; model names and prompts do not. Unmarked/unrecognized
records remain conversations. The scope applies to sends, outcomes, totals and
time buckets, participates in cache keys and is echoed by the desktop host.

IndexedDB retains one redacted local inventory, eight exact-query Usage reports
and one redacted proxy summary. Only the selected Usage preview is restored;
other pages remain on disk. Overview separately retains eight scoped previews.
Writes coalesce and flush on hiding/leaving; storage failure is non-fatal and
independent of native durability. Credentials, revealed identities and provider
error messages are excluded; activity and leases are not restored. Returning to
Local mode also restores only display inventory, without cached routing activity
or rotation revisions; the next native snapshot establishes live state.

Usage restores only the current exact query key; retired pre-`includeReport`
preview keys are not reused. Native history remains authoritative.
Saved previews are display-only. Runtime-dependent actions stay disabled until a
native snapshot succeeds; navigation, Settings and Help remain usable. Hosted
does not restore local inventory. Accepted reads/mutations fence late restoration;
history clearing invalidates saved Usage/Overview data and older in-flight reads.
Failed refreshes retain saved data and offer retry.

Overview, Pool and Connections share a one-minute runtime refresh deadline;
switching between them does not postpone it.
Pool and Connections share one routing observer across navigation, retaining its
pending read and fallback deadline. Activity changes during a read queue one
revalidation; a five-second fallback follows each attempt, including failure.
Leaving both pages stops observation. Hidden windows pause polling/countdowns and
keep only the latest per-candidate activity, including zero-count tombstones.
Visibility restores one ordered update and reconciles deadlines with wall time;
queued background reads recheck visibility before starting.

### Localization

Desktop uses i18next with English as the complete key/fallback source and an
explicit BCP-47 registry at `desktop/frontend/src/i18n/registry.json`. Dictionaries are lazy;
only a selection's declared fallback chain is required. Script/region identities
and explicit aliases remain distinct. A late load cannot override a newer choice;
failed selection preserves the current locale, while startup can recover in English.
Preference-storage failure is non-fatal. The i18next store retains at most four
language bundles unless the active fallback chain itself needs more; ES-module
caching remains browser-owned.

The language preference is an explicit locale or `system` (also the default).
Only resolved codes go to the document, tray and embedded Hosted pane.
First setup, local Settings and the Hosted-mode Appearance dialog use the same
picker. Opening the dialog hides the native pane without ending its session. Help has an
independent registered fallback; untranslated guides do not prevent UI languages.
Translated startup/native text is a bounded public-copy projection of the active
dictionary, not another translation catalog. Native labels persist locally for
tray-only restart and refresh on selection; they cannot alter account or routing
policy. Runtime errors/diagnostics remain English, localized UI uses stable keys.
The [contributor workflow](../CONTRIBUTING.md#desktop-localization) owns adding
languages, translation checks and separate startup/resource budgets.

## State and secret boundaries

- Credential access belongs to the Desktop credential store and protected vault.
  Database, recovery, export, cache, and log areas are separate.
- Desktop's Relay-owned agent-carrier key persists as a typed protected-vault
  record, not as account credentials or message history. Startup restores it
  before runtime admission; corruption fails closed. The exact lifecycle and
  limit for previously lost volatile keys stay in [BPS](BASIS_POINTS.md).
- Snapshots, usage, and diagnostics are redacted. Account exports are explicit
  credential-bearing documents, not support bundles.
- Provider credentials and inference request keys are different credentials.
- Local database migrations are append-only. Recovery validates protected
  references before activation.
- Runtime replacement fences delayed dispatches. Already dispatched streams can
  finish; a save acknowledges durable storage and runtime publication, not a
  later client-catalog refresh. Late UI reads cannot undo a successful command.
- Publishing the same runtime instance is a no-op and never retires it. Policy
  reload compares source snapshots by unique ID, independently of ordering;
  duplicate IDs or changed transport identities require the normal rebuild path.

## Statistics and refresh

Desktop usage persistence runs through one shared, bounded 32-entry writer per
host state. Its callback acknowledges after the existing SQLite, account-state
and notification work finishes, not at enqueue. On the multi-thread Tokio runtime,
waiting hands the request worker back to the executor; synchronous/current-thread
callers retain their blocking acknowledgement contract. Queue pressure never
drops accounting. The last owner drains and joins the writer; an uncertain failed
write is reported, never replayed. Failure to start the worker retains synchronous
persistence. Runtime quota application and revision guards keep their owners.
Observation time is captured before enqueue; queue wait never makes quota data newer.
Delayed callbacks cannot move account, source or key last-used times backwards;
timestamp strings are compared as instants, not lexicographically.
Account observations with a known older credential generation remain telemetry-only:
success, quota and failure results cannot modify the newer account or complete
its natural-use wake state. Successful access-token use does not clear a persisted
terminal refresh-grant or rotation-recovery sign-in requirement.
The same generation fence protects runtime health and HTTP/WebSocket quota
observations. Observation commits hold the existing authority slot and revision
guard; a busy refresh skips state changes without waiting for provider I/O or
dropping usage telemetry. Terminal sign-in requirements cannot become a healthy
runtime candidate because an in-flight request completes. Pending passive quota
is consumed for persistence under that same fence, so an obsolete completion
cannot take a newer login's unsaved observation.

HTTP, account-only, compaction, Images and native WebSocket usage retain the exact
OAuth authority revision as request-local provenance, including quota headers.
Equal bearer text or generation numbers do not let a replaced registration adopt
an earlier response. Unknown OAuth provenance remains telemetry-only. The Desktop
writer acquires the existing credential-writer lock before the revision guard and
holds both through secret/account/wake persistence; busy or retired ownership does
not change account state or schedule account-refresh activity. Source/key usage and
request telemetry remain recorded. Revision handles never enter persisted or
exported request records.

Runtime OAuth preparation failures retain the exact authority revision observed
under the token-slot lock. Health changes hold that revision's guard, including
invalid-header rejection. If a registration is replaced during renewal, preparation
may read its replacement once before dispatch; repeated replacement returns a
transient preparation failure. Replacement expiry checks include elapsed renewal
time rather than reusing the preparation's initial timestamp. The retired refresh
is not repeated and its result
cannot mark the new login unhealthy or require its reauthentication. Terminal
grant failures on the current registration retain their existing sign-in requirement.

Successful native Codex Responses HTTP/WS handshakes may supply `X-Models-Etag`.
In Desktop and Hosted a first or changed version schedules the existing fenced
account-model refresh. It never grants access or overrides reference capabilities. Hints accept
only the native HTTPS/WSS backend and current credentials. Only digests are
retained, bounded by the runtime's account inventory. Changed versions coalesce
with a one-minute minimum scheduled interval; unchanged versions do not poll
again. Host startup, recovery and refresh eligibility remain authoritative, and
a busy host defers observation to a later response. BPS, SIWC and arbitrary API
origins do not participate.

### Quota and balance observations

- Balance, key allowance, subscription allowance, quota windows, and provider
  credits retain their own units and observation times. Unknown is not zero;
  failed reads preserve the last value as stale. Statistics alone grant no route.
  Antigravity partner sources read a provider counter: per-model `quotaInfo`
  from `fetchAvailableModels` (basis points, period unknown) plus best-effort
  `retrieveUserQuotaSummary` 5-hour and weekly buckets for the Gemini and
  Claude/GPT families. A missing summary leaves the per-model evidence; a
  malformed fraction fails the read. The reader sends the source device profile
  headers.
  Recovery from exhausted windows uses the latest reset among all zero windows.
  If any exhausted window has no reset, the recovery deadline remains unknown;
  another window's earlier reset does not imply renewed capacity.
- Desktop schedules optional partner readings from Core's counter registry.
  The [Devin reader](CONNECTION_METHODS.md#quota-and-execution) checks the
  saved user and organization before projecting daily and weekly percentages.
  The local binding never leaves the process as part of the session sent to
  Devin. A reported plan alone has no quota, balance or renewal authority.
- Access-token expiry and subscription expiry are separate metadata. Imports
  retain supplied access-token expiry and authenticated subscription dates;
  an ID token's expiry does not describe the access token. Missing dates stay
  unknown. Passive quota updates cannot discard an independent subscription read.
  Quota-only polls and failed metadata reads do not advance subscription freshness.
  Desktop and the local Hosted workspace read subscription metadata after
  authorization recovery and preserve the last known date on failure. Optional
  metadata failures do not reject quota or account access.
  On Excel/BPS, an explicit plan in the current account's quota response takes
  precedence over a conflicting subscription lookup, including its expiry.
  Desktop skips the optional lookup after an unsuccessful Excel/BPS quota read.
  Linked Desktop Excel readers check known active expiry dates every six hours
  until the last six hours. The ordinary 30-minute interval applies near expiry
  or with a matching reserve rule and at most 1% weekly quota remaining with
  possible resets. Reserve redemption retains its original freshness requirement.
  Failed subscription reads pause for at least one minute when transient, or
  30 minutes otherwise, preserving a longer Retry-After. This pauses only
  subscription reads for the current registration, including manual retries,
  not quota polling or a replacement login/configuration. Polls never re-import
  a subscription date from old token claims after the provider has cleared it.
  A persisted successful metadata read also keeps the 30-minute interval when
  the provider omits an expiry; ordinary quota reads cannot reset this floor.
  Subscription failures record the fixed endpoint stage (`accounts_check` or
  `subscriptions`) and content-type category alongside the HTTP status, without
  retaining response bodies, URLs or authorization headers. An HTML refusal
  remains a refusal, not evidence that the account lost model access.
  A JSON 404 from the optional `subscriptions` lookup preserves the authenticated
  account metadata and unknown expiry as a partial observation. Its status and
  normal retry floor remain intact; it is an informational diagnostic rather
  than an account error. Primary-check failures, challenges and other HTTP
  refusals retain error diagnostics.
  The documented `cf-mitigated: challenge` response header adds a fixed
  `cloudflare_challenge` diagnostic; absent or unknown values remain unreported.
  HTML alone does not establish the refusal's origin. See Cloudflare's
  [challenge detection contract](https://developers.cloudflare.com/cloudflare-challenges/challenge-types/challenge-pages/detect-response/).
  Subscription diagnostics include the OAuth client kind, total probe elapsed
  milliseconds (including management admission and optional retries), and a
  validated Cloudflare Ray id when present. Arbitrary header values are omitted.
  Fixed `transport_failure` categories distinguish request/body timeouts,
  network/body failures, management admission and stale ownership fences.
  Stale scopes and invalid origins are not retried; transient failures retain
  their bounded retry policy. Raw transport error text is never retained.
  HTTP error status and Retry-After take precedence over an unread or truncated
  error body; a broken refusal body cannot trigger a transport retry.
  Subscription metadata must match the requested account's canonical id or an
  alias present in the authenticated response. Canonical matches take priority;
  a missing account never falls back to another account's ordered subscription.
  A failed optional `subscriptions` lookup retains the authenticated account-check
  fields and its separate diagnostic, without refreshing a retained expiry date.
  A confirmed plan change clears the previous plan's expiry and freshness; explicit
  account ids in fallback payloads must match the selected canonical account.
  Transient fallback retries repeat only that lookup and honor Retry-After.
  Per-account quota locks own single-flight; the shared subscription-floor mutex
  is released before network I/O and persistence. Management HTTP admission
  continues to bound concurrent requests across accounts.
- Model, balance, quota, and usage refreshes are independent resource-scoped
  jobs. Readers join in-flight work. Manual refresh does not cancel shared work.
  Manual Desktop quota checks request model discovery only for a selected
  connection missing its catalog.
  Configuration/credential/delete revisions fence late results.
- Desktop and Hosted apply the same quota scheduling decision after persisting
  a request observation. Only a successful, complete snapshot with a current
  subscription check may defer a full read. Partial updates and rejections can
  bring verification forward, but not past a provider's retry floor.
  Passive window headers do not refresh credit-ledger evidence. A reset time
  without a remainder does not refresh that remainder. Traffic cannot postpone
  a required full poll indefinitely; stale credit-only admission expires.
  Codex quota reads decode each primary/secondary window independently. A valid
  neighbor survives a malformed window; that window replaces its older capacity
  with unknown, without inventing a reset or exhaustion. Reads containing only
  invalid main windows still fail. Explicit provider refusal remains authoritative.
  Queued and persisted snapshots reconcile present windows and complete credit
  ledgers by their own observation times; equal-clock conflicts keep current
  evidence. A newer authoritative snapshot can still remove absent windows.
  Preserved unsaved observations retain their persistence hints, and a delayed
  exhaustion report cannot zero a more recently observed primary remainder.
- Except for the linked Desktop Excel readers above, the last positive 1%
  schedules a quota verification after one minute, or at
  an earlier reported reset, through the same shared refresh job. Fresh headers
  do not postpone it. Zero remains exhausted; provider Retry-After, backoff,
  concurrency limits and account revision fences still apply.
- Reset verification retains its stable 5–15 second per-account delay even when
  the countdown reaches zero during a read. An overdue, unverified window is due
  immediately. If a successful read still reports the elapsed cycle, verification
  repeats at 30-second intervals for up to five minutes after reset, then returns
  to the ordinary cadence. A new cycle schedules its own reset. Failed-read
  backoff remains in force; no per-card polling or inferred refill.
- Shared credit totals count one provider ledger once, using its newest valid
  observation, not emails or the newest unrelated header timestamp.
- Countdown rules read fresh primary quota through the shared refresh owner.
  SIWC uses its linked Excel/Codex reader, which may be outside the pool.
  Relay sends `Say OK.` without history or tools only to the selected pool
  member, then verifies the result against a fresh read from the same reader.
  A generation reply alone or a drifting reset timestamp does not confirm a
  countdown. A full idle window keeps its cycle identity when its timer starts.
  A delayed usage event cannot cancel a wake for a newer quota cycle.
  Preflight cancellations before dispatch can be reconsidered on a fresh read.
- Service profiles own endpoint roots and supported statistics readers. An
  unsupported billing reader does not probe unrelated APIs or block inference.
- Native model discovery has a bounded timeout and one paced transient-read
  retry inside the same refresh job. HTTP rejection, malformed input, permission
  failure, and provider Retry-After follow their own policies.
  Initial OAuth discovery and later refreshes share account-state transitions:
  a catalog 403 records `models_forbidden` and degrades an otherwise healthy
  account without inventing models or blocking the whole account. Independent
  authentication, verification and account-disable failures retain precedence.
  Legacy `blocked` + `models_forbidden` records are repaired to `degraded` on
  load and discovery. Catalog HTTP failures, including 404, malformed catalog
  replies and local catalog-preparation failures warn without marking the whole
  account unhealthy. Saved `unhealthy` records owned only by those catalog
  failures recover to `degraded` on load or discovery; actual authentication,
  verification, account blocks and quota restrictions retain precedence.
  The catalog error remains until a successful accepted read. HTTP 404 has a
  distinct management code and localized explanation; legacy generic HTTP
  errors do not invent a missing status. Native Codex/BPS empty reads retain
  their last good inventory. A successful
  SIWC read with no visible models clears current discovery, including through
  reauthorization's settings merges; its saved baseline remains intact but is
  not routed. Without a new catalog, reauthorization keeps the latest stored
  observation at commit, including an empty SIWC catalog. Repair preserves
  authentication failures, inventory, membership and operator choices; it never
  supplies models or bypasses BPS access checks.
  Failed login/import/refresh model probes use the existing error log to retain
  the attempt time, static endpoint stage, configured-proxy/default transport,
  safe code and HTTP status. Default transport is not proof of bypassing system
  proxies. No proxy URL, credentials or response body is logged.
  Account error JSON separates the current route configuration from unknown
  historical request routes; unrelated quota timestamps never date model errors.
  An empty local ChatGPT catalog returns `pool_models_unavailable`, independently
  of quota availability, and does not install an empty client profile catalog.
  Requests to `/v1/models` with `client_version` always retain the Codex
  `models` envelope, including while BPS access is denied, throttled or not yet
  ready; only ordinary OpenAI discovery uses `object`/`data`. The next successful
  access probe restores the catalog in the same runtime, retaining the existing
  bounded access cache and provider Retry-After policy.
- Token refresh/invalidation is revision-bound. A late 401 or invalid grant
  cannot overwrite a newer login, delete replacement credentials, restore a
  deleted account, or change operator disable/drain/membership choices.
  Desktop model/quota reads and reset-credit authorization retain the exact
  prepared token revision through 401 recovery, including when a replacement
  session reuses a generation number or identical token bytes.
  Refresh-error JSON is limited to 32 KiB and rejects duplicate object keys.
  An explicit nested `error.code`, then top-level `code`, takes precedence over
  OAuth `error` and `error.type`; a malformed explicit code stays unknown.
  Ambiguous envelopes preserve credentials, and `refresh_token_reused` remains
  transient because another refresh may already have rotated the grant.
  Access-only expiry applies to the rejected token snapshot and preserves an
  existing terminal sign-in reason. The five-minute renewal window applies only
  when a refresh grant exists; access-only tokens retain their actual lifetime.
  Native OAuth rotations use the credential store's existing protected checkpoint
  mechanism. A known successful rotation survives storage failures in the shared
  authority's pending-persistence state; retries save that result rather than
  exchanging the old grant. A completed checkpoint can recover it after restart.
  If storage never accepted the rotated pair and the process exits, the retained
  pre-exchange barrier requires sign-in instead of reusing the consumed grant.
- Account trash retains credentials, usage and the sign-in browser profile but
  excludes the registration from routing, monitoring, and exports. Restore
  returns it disabled and outside the pool with a new revision and keeps that
  profile; permanent deletion and trash purge archive and remove the profile
  with rollback on failure. Each move creates a new trash entry; restore and
  permanent deletion target the selected entries.
  Local deletion rollback preserves both credentials and rotation checkpoints.

## Not provided by the current implementation

Desktop does not own Hosted customer identities, keys, wallets, payments or
settlement. For the restricted installation see the [server guide](../../hosted/server/README.md).
For the target service and outstanding work see the [Hosted architecture](HOSTED_TARGET.md)
and [release criteria](../roadmaps/HOSTED.md#remaining-release-work).

The [remote worker](../../hosted/server/README.md#add-a-remote-worker) does not
own an independent account pool or global scheduler. Account resale, fingerprint
spoofing, sharing concealment and automatic transfer of opaque conversations
between accounts are outside the first Hosted release. Open local acceptance
and measured improvements belong in the [Desktop roadmap](../roadmaps/DESKTOP.md).

## Contract chapters

### [Connections, discovery, and metadata](CONNECTION_LIFECYCLE.md#connections-discovery-and-metadata)

<a name="shared-account-management"></a>[Shared account management](CONNECTION_LIFECYCLE.md#shared-account-management) ·
<a name="connection-checks-and-sign-in"></a>[Connection checks and sign-in](CONNECTION_LIFECYCLE.md#connection-checks-and-sign-in) ·
<a name="connector-registry-and-grant-types"></a>[Connector registry and grant types](CONNECTION_LIFECYCLE.md#connector-registry-and-grant-types) ·
<a name="personal-github-and-copilot-inventory"></a>[Personal GitHub and Copilot inventory](CONNECTION_LIFECYCLE.md#personal-github-and-copilot-inventory) ·
<a name="desktop-auth-switches-and-partner-oauth"></a>[Desktop auth switches and partner OAuth](CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth) ·
<a name="claude-messages-executor"></a>[Claude Messages executor](CONNECTION_LIFECYCLE.md#claude-messages-executor) ·
<a name="api-keys-and-metered-grants"></a>[API keys and metered grants](CONNECTION_LIFECYCLE.md#api-keys-and-metered-grants) ·
<a name="subscription-keys"></a>[Subscription keys](CONNECTION_LIFECYCLE.md#subscription-keys) ·
<a name="desktop-account-sign-in"></a>[Desktop account sign-in](CONNECTION_LIFECYCLE.md#desktop-account-sign-in) ·
<a name="callback-recovery-and-sign-in-errors"></a>[Callback recovery and sign-in errors](CONNECTION_LIFECYCLE.md#callback-recovery-and-sign-in-errors) ·
<a name="siwc-registration-and-renewal"></a>[SIWC registration and renewal](CONNECTION_LIFECYCLE.md#siwc-registration-and-renewal) ·
<a name="siwc-transport-and-socket-reuse"></a>[SIWC transport and socket reuse](CONNECTION_LIFECYCLE.md#siwc-transport-and-socket-reuse) ·
<a name="upgrade-refusals-and-http-fallback"></a>[Upgrade refusals and HTTP fallback](CONNECTION_LIFECYCLE.md#upgrade-refusals-and-http-fallback) ·
<a name="siwc-history-and-tool-discovery"></a>[SIWC history and tool discovery](CONNECTION_LIFECYCLE.md#siwc-history-and-tool-discovery) ·
<a name="account-bundles-and-linked-authorizations"></a>[Account bundles and linked authorizations](CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations) ·
<a name="native-codex-access"></a>[Native Codex access](CONNECTION_LIFECYCLE.md#native-codex-access) ·
<a name="model-discovery-and-route-evidence"></a>[Model discovery and route evidence](CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence) ·
<a name="client-catalogs-and-route-limits"></a>[Client catalogs and route limits](CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits)

### [Pool and execution](ROUTING.md#pool-and-execution)

<a name="account-transport-identity"></a>[Account transport identity](ROUTING.md#account-transport-identity) ·
<a name="native-image-operations"></a>[Native image operations](ROUTING.md#native-image-operations) ·
<a name="cache-keys-and-session-affinity"></a>[Cache keys and session affinity](ROUTING.md#cache-keys-and-session-affinity) ·
<a name="weekly-resets-and-automations"></a>[Weekly resets and automations](ROUTING.md#weekly-resets-and-automations) ·
<a name="rotation-and-member-selection"></a>[Rotation and member selection](ROUTING.md#rotation-and-member-selection) ·
<a name="per-connection-spend-caps"></a>[Per-connection spend caps](ROUTING.md#per-connection-spend-caps) ·
<a name="reservations-and-quota-evidence"></a>[Reservations and quota evidence](ROUTING.md#reservations-and-quota-evidence) ·
<a name="account-and-api-supply"></a>[Account and API supply](ROUTING.md#account-and-api-supply) ·
<a name="automatic-ranking-and-load"></a>[Automatic ranking and load](ROUTING.md#automatic-ranking-and-load) ·
<a name="latency-observations-and-cache-affinity"></a>[Latency observations and cache affinity](ROUTING.md#latency-observations-and-cache-affinity) ·
<a name="available-capacity-and-card-order"></a>[Available capacity and card order](ROUTING.md#available-capacity-and-card-order) ·
<a name="saved-order-and-rotation-policies"></a>[Saved order and rotation policies](ROUTING.md#saved-order-and-rotation-policies) ·
<a name="admission-and-retry-limits"></a>[Admission and retry limits](ROUTING.md#admission-and-retry-limits)

### [Continuations, errors, and redaction](CONTINUATIONS.md#continuations-errors-and-redaction)

<a name="transport-recovery"></a>[Transport recovery](CONTINUATIONS.md#transport-recovery) ·
<a name="failure-scope-and-cooldowns"></a>[Failure scope and cooldowns](CONTINUATIONS.md#failure-scope-and-cooldowns) ·
<a name="attempt-telemetry-and-timeouts"></a>[Attempt telemetry and timeouts](CONTINUATIONS.md#attempt-telemetry-and-timeouts)

### [Protocol adapters](PROTOCOLS.md#protocol-adapters)

<a name="shared-conversion-architecture"></a>[Shared conversion architecture](PROTOCOLS.md#shared-conversion-architecture) ·
<a name="gemini-interactions"></a>[Gemini Interactions](PROTOCOLS.md#gemini-interactions) ·
<a name="native-and-translated-requests"></a>[Native and translated requests](PROTOCOLS.md#native-and-translated-requests) ·
<a name="sse-and-error-boundaries"></a>[SSE and error boundaries](PROTOCOLS.md#sse-and-error-boundaries) ·
<a name="websocket-ingress"></a>[WebSocket ingress](PROTOCOLS.md#websocket-ingress) ·
<a name="streamed-tool-calls"></a>[Streamed tool calls](PROTOCOLS.md#streamed-tool-calls) ·
<a name="conversation-and-routing-contracts"></a>[Conversation and routing contracts](PROTOCOLS.md#conversation-and-routing-contracts) ·
<a name="excel--basis-points"></a>[Excel / Basis Points](PROTOCOLS.md#excel--basis-points)

### [Request timezone](PROTOCOLS.md#request-timezone)

### [Tool catalog](PROTOCOLS.md#tool-catalog)

### [Usage and prices](USAGE.md#usage-and-prices)

<a name="diagnostic-collection"></a>[Diagnostic collection](USAGE.md#diagnostic-collection) ·
<a name="request-records-and-retention"></a>[Request records and retention](USAGE.md#request-records-and-retention) ·
<a name="expiry-and-rollups"></a>[Expiry and rollups](USAGE.md#expiry-and-rollups) ·
<a name="diagnostic-exports"></a>[Diagnostic exports](USAGE.md#diagnostic-exports) ·
<a name="reported-usage-and-cache-evidence"></a>[Reported usage and cache evidence](USAGE.md#reported-usage-and-cache-evidence) ·
<a name="request-compression"></a>[Request compression](USAGE.md#request-compression) ·
<a name="cost-estimates-and-remaining-quota"></a>[Cost estimates and remaining quota](USAGE.md#cost-estimates-and-remaining-quota) ·
<a name="weekly-capacity-history"></a>[Weekly-capacity history](USAGE.md#weekly-capacity-history) ·
<a name="price-provenance-and-service-tiers"></a>[Price provenance and service tiers](USAGE.md#price-provenance-and-service-tiers) ·
<a name="context-comparison"></a>[Context comparison](USAGE.md#context-comparison)

### [Application profiles](APPLICATIONS.md#application-profiles)

<a name="claude-desktop-proxy-settings"></a>[Claude Desktop proxy settings](APPLICATIONS.md#claude-desktop-proxy-settings) ·
<a name="chatgpt-and-codex-settings"></a>[ChatGPT and Codex settings](APPLICATIONS.md#chatgpt-and-codex-settings) ·
<a name="claude-desktop-profiles"></a>[Claude Desktop profiles](APPLICATIONS.md#claude-desktop-profiles) ·
<a name="per-application-request-formats"></a>[Per-application request formats](APPLICATIONS.md#per-application-request-formats) ·
<a name="opencode-profiles"></a>[OpenCode profiles](APPLICATIONS.md#opencode-profiles) ·
<a name="managed-codex-aliases"></a>[Managed Codex aliases](APPLICATIONS.md#managed-codex-aliases) ·
<a name="connection-and-recovery"></a>[Connection and recovery](APPLICATIONS.md#connection-and-recovery)
