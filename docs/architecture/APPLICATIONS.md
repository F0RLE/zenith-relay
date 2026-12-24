# Desktop: client attachment and recovery

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

For user steps see [Applications](../help/en/README.md#applications). For the models offered to a client see [catalogs and route limits](CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits).

[Application profiles](#application-profiles) ·
[Application proxies](#application-proxies) ·
[ChatGPT and Codex settings](#chatgpt-and-codex-settings) ·
[Claude Desktop profiles](#claude-desktop-profiles) ·
[Per-application request formats](#per-application-request-formats) ·
[OpenCode profiles](#opencode-profiles) ·
[Managed Codex aliases](#managed-codex-aliases) ·
[Connection and recovery](#connection-and-recovery)

## Application profiles

Attachment follows inspect → protected snapshot → apply → verify. Automatic
rollback changes only fields that still match Relay's writes. A confirmed
[restore](#connection-and-recovery) returns the saved connection even after an
external switch. Neither operation replaces unrelated preferences or chat content.
Invalid executable overrides fail rather than launching another installation.

Multi-file connection changes and restores use a private, location-bound
checkpoint per application. Before each edit Relay records the original value
and fingerprints of both possible revisions, then acknowledges the write.
It verifies the resulting files and credentials before committing. Startup
finishes committed cleanup or conditionally reverses uncommitted edits,
including a write that returned no acknowledgement. A busy lock or unreadable
checkpoint blocks recovery rather than starting a second operation. A newer
external edit stops rollback: Relay retains the live state and archives the
encrypted checkpoint. Restarting during archival cannot reauthorize undo.
The checkpoint is separate from a user-selected recovery point.

Desktop validates a native Codex login before observing a managed profile,
preparing the gateway key or stopping the app. Direct attachment can use
a current access-only login. An OAuth binding for gateway mode also needs
the ID and refresh tokens. A partial reimport preserves the ID token only
for the same Codex account, access and refresh pair. The Desktop picker and
pool connection use `gatewayBindingAvailable`. For an incomplete selection,
Rust checks whether the full native sign-in matches both the account ID and
access token. Only the result crosses IPC. If no login matches, **Connect**
can request one renewal of the selected native grant to obtain a missing ID
token, even when access has not expired. The authority and locked store both
check the selected revision. A missing refresh token or an incomplete renewal
requires sign-in, not attachment. Normal pool requests do not trigger this early renewal.
Without an explicit selection the gateway does not choose or prepare a login.
Under the credential lock, attachment checks
the original account revision, provider identity, stored tokens and dispatch
revision again before writing. Restoration does not require a new login.

**Current Codex account** preserves native credentials during attachment and
rollback. Relay rechecks the sign-in under the profile lock. An existing
managed login retains its credential owner. Model requests use the pool,
not necessarily this account. Only the local ChatGPT application key can
use the voice routes. Relay forwards dictation and WebRTC offers it receives
under the selected login without pool scheduling or retries. These offers
bind the call ID to the profile, credential, proxy and application key.

Codex Desktop 26.1218.5643 can send the offer directly to ChatGPT and use
Relay only for the [v3 existing-call sideband](https://github.com/openai/codex/blob/rust-v0.180.0-alpha.5/codex-rs/core/src/realtime_conversation/existing_call.rs).
For this path, Relay reserves the call ID during the first handshake. It
accepts the client socket only after the provider accepts the selected
login and Relay rechecks the binding. Reconnects must also match the
original thread and realtime session. A failed handshake releases the reservation;
it never replaces an existing binding. Stopping the listener closes active
sidebands. Conflicting custom voice addresses block attachment.

Compatibility references: OpenAI Codex `ad29dc197acc` (separate WebRTC
and sideband overrides), CC Switch `8cb37ad549af` (preserved login),
Cockpit Tools `3f743e9ac764` and codex-lb `55a26cec5947` (call routing).
Relay sets both endpoint overrides to loopback and never picks another
pool member to join a call.

### Application proxies

Local Desktop stores a per-client selection for ChatGPT (including Codex and
Skydive), Claude Desktop and OpenCode. Default leaves launch behavior alone.
Launch preferences contain only a stored proxy ID or `@common`, resolved from
protected storage on each launch. If it is missing, Relay refuses to launch
the client instead of connecting directly. Old `connectionIds` do not opt clients in.
Saving never starts or stops a client, changes account bindings, pool routes,
system networking or shortcuts. Changing the selection closes its old bridge.

The [launcher](../../desktop/src-tauri/src/launcher/application_proxy.rs)
passes a separate ephemeral loopback address to each selected client's process
environment and, where applicable, Chromium or WebView2. Localhost bypasses it.
Packaged Windows launches use package-specific execution aliases, not Explorer
or privileged access to WindowsApps. When reopening an external ChatGPT launch,
Relay preserves `--open-skydive` if present. A running instance cannot be
retrofitted. The watcher offers
to reopen attached clients started externally only after the user quits them
and confirms. It does not stop processes or prevent earlier direct requests.

The [bridge and loopback tests](../../desktop/src-tauri/src/local_pool/commands/oauth/window/proxy/application.rs)
cover per-app service and sign-in host lists, CONNECT on 443, upstream-only
Basic authentication, rejection and tunnel shutdown. HTTPS proxies use platform
certificate verification; HTTP proxies receive credentials without encryption.
The local listener restricts destinations, not process identity. Other local
processes can reach it. Children may inherit the settings; tools needing other
hosts can fail. Clients ignoring the settings, UDP and external browsers are
not routed by Relay. The bridge ends with the client or Relay, or on revocation.
Focus refreshes settings only. Before a manual check, a green chain requires
an accepted tunnel on the live bridge. Clicking the chain runs [separate checks](../../desktop/src-tauri/src/local_pool/commands/oauth/window/proxy/application/diagnostics.rs)
through that proxy, not through the bridge or an account route. Relay sends
an anonymous HTTPS HEAD and attempts a WSS upgrade to fixed application hosts
without following redirects, sending messages or retrying proxy authentication.
The two links then show the HTTPS and WSS results independently, not the
application's traffic. The tooltip retains any live tunnel failure.
Only a validated upgrade confirms WebSocket; a service can require sign-in or
a session-specific path. The local socket's interface is a route hint, not
proof of VPN coverage. Results are ephemeral, never set bridge status, and
are discarded if the selection or resolved proxy changes during the check.

### Claude Desktop proxy settings

Legacy Claude selections remain visible until explicitly replaced or cleared.
The native adapter writes only the client's proxy fields.

The implemented adapter targets Windows Claude Desktop 5.11492.5 or newer with an
existing selected local `configLibrary` profile and no managed policy or
bootstrap pointer. It saves `egressProxyUrl`, temporarily removes an overriding
`egressProxyPacUrl`, and preserves the selected profile, sign-in, inference and
other fields. HTTP(S) endpoints without credentials are supported. Authenticated
endpoints and the common proxy use the launch bridge instead, only when no
native proxy or PAC takes precedence. Reset an existing native record before
switching adapters. Proxy coverage for native settings follows
[Claude's native behavior](https://claude.com/docs/third-party/claude-desktop/network-proxy).
Unsupported or managed Windows configurations cannot save a connection.

An opaque revision checks native settings and Relay's selection before saving.
A recovery record is written before the atomic native write. Reset restores
only unchanged proxy fields owned by Relay; later external edits are preserved.
Interrupted writes remain distinguishable from saved settings and can be retried.
For a Relay-owned Claude profile, proxy writes retain its recovery fingerprints;
catalog refreshes preserve the proxy fields. Profile restore retains a profile
that still contains connection settings rather than deleting those settings.
Profile and proxy operations refuse symbolic links and Windows junctions.
Native-launch, closed-Relay and reboot acceptance remain in
the [roadmap](../roadmaps/DESKTOP.md#claude-desktop-connection).

### ChatGPT and Codex settings

Switching a managed Codex connection synchronizes local chat provider metadata
before applying the new profile; users do not bind individual chats manually.
History discovery inspects SQLite files in the profile root and its `sqlite`
directory without depending on a fixed `state_N.sqlite` version. Only supported
history/catalog schemas and rows associated with inspected local rollouts are
rewritten. Rollouts are read in bounded chunks regardless of file size. Before
writing history, Relay checks disk space for backups and staged replacements.
Rollouts, thread rows and the Desktop catalog follow the selected provider
together. Rollback after a failed attachment restores only the provider
metadata still matching Relay's changes, preserving later messages and rows.
SQLite rolls back changed rows in the live database and preserves later
transactions, including commits still in the journal.
History repair checkpoints the intended entry before each replacement or
SQLite transaction and confirms it after the write. On startup, before
backup cleanup, Relay resolves the enclosing profile decision first. An
unfinished standalone checkpoint replays conditional undo in reverse order,
including the possibly written last entry. A conflict suspends the linked
history backup and excludes it from automatic cleanup. The encrypted checkpoint
binds the backup manifest to its location. An unreadable checkpoint or
mismatched manifest retains the backup instead of applying untrusted paths.
This local profile migration does not relax gateway continuation ownership.

The local ChatGPT application settings expose separate memory extraction and
consolidation controls. Their model selectors update `memories.extract_model`
and `memories.consolidation_model` respectively. Selection is limited to enabled
Responses-routable pool models and requires an unchanged, active local-gateway
profile. Each command checks the previously read model and atomically replaces
only that stage's key; reset removes it. Models need a manual ChatGPT restart.
Existing memory settings, the main chat model and foreign profiles remain
user-owned. Pool availability does not guarantee memory-task context/capability
compatibility, and no automatic model fallback is added.

The two switches are persistent **Relay admission policies**, both allowed by
default, not invented Codex config keys. They apply independently to new HTTP
and WebSocket requests without restarting Relay. Explicit Codex metadata
`request_kind=memory` identifies extraction even though its `thread_source`
also says `memory_consolidation`; the latter source/trigger identifies the
consolidation worker for other request kinds. Neither model names nor prompt
text identifies a memory task. Clients without these markers cannot be gated
reliably. Blocked memory requests return a local 403 and a zero-dispatch usage
event, never a fabricated empty success that could complete a memory job.
Allowed requests are labeled by memory stage in usage. Disabling a stage does
not cancel in-flight work, clear memory, change `generate_memories`/`use_memories`,
or disable ordinary chat/context compaction. Allowing a stage does not force the
client to enable its memory feature. Activity summaries and task titles use a
separate switch. Blocked tasks return an empty completion without dispatch and
do not close a WebSocket already serving the conversation.
OpenAI source contract: [memory configuration schema](https://github.com/openai/codex/blob/86e17e98c7f901277aeeb4649cf1b01462b082f2/codex-rs/core/config.schema.json),
[extraction metadata](https://github.com/openai/codex/blob/86e17e98c7f901277aeeb4649cf1b01462b082f2/codex-rs/core/src/turn_metadata.rs#L127-L155),
[request-kind semantics](https://github.com/openai/codex/blob/86e17e98c7f901277aeeb4649cf1b01462b082f2/codex-rs/core/src/responses_metadata.rs#L167-L185),
and [consolidation worker](https://github.com/openai/codex/blob/86e17e98c7f901277aeeb4649cf1b01462b082f2/codex-rs/memories/write/src/runtime.rs).

Context evidence and policy remain separate:

| Policy | Projection |
| --- | --- |
| Short | Published default, capped by a known hard maximum; only without a default use 25% of a known maximum, with a 1,024-token floor |
| Extended | Full known maximum; otherwise preserve an available provider default |
| Custom | 1,024–2,000,000 tokens, capped only by known hard model/route limits |

Native context comes from the owning account's exact model card, not reference
API maxima or an installed Codex default. API routes use their own reference
evidence. Unknown windows remain unknown; no guessed 128k default. Known
short/long windows are not replaced by percentages or pricing bands.

Compaction is projected at 90% of the selected window, capped by known input
and output/hard-limit constraints. Relay never silently truncates requests.
Managed root context overrides are recoverable; explicit newer user settings
remain user-owned and do not block subsequent catalog updates or reconnects.
Catalog changes publish atomically without stopping requests.
A client that only loads configuration at startup still needs relaunch; saving
policy never automatically closes/restarts an application.
Successful catalog-warning writes publish their in-memory value under the same
store guard as persistence, keeping concurrent results in the same order across
memory and restart while preserving unrelated gateway settings. Storage failures
retain the existing best-effort in-memory warning behavior.
Claude Desktop, OpenCode and Codex refreshes retain independent outcomes after
every client is attempted. A peer failure cannot erase Codex's deferred-startup
state; a standalone Codex success clears only its own warning. Other client
failures retain a fixed client identity, error code and recording time until
their own successful refresh or reconnect. Manual reconnects clear only the
matching client's failure. One background result batch persists and publishes
all warnings together. Each batch carries per-client in-memory fences: a newer
batch or matching foreground completion invalidates its older result. Late
failures cannot undo a successful reconnect, and late successes cannot erase a
newer failure or restart requirement. Unchanged peers still publish their own
results; a fully superseded or replayed batch does not write warning state.
Raw error messages, paths and credentials stay outside
these warning records; existing Codex warning fields remain readable on upgrade.

The opt-in [installed Codex tool-cycle check](../CONTRIBUTING.md#installed-codex-tool-cycle)
uses the actual generated catalog and in-process gateway. It verifies adoption
of the generated instructions, unchanged model/effort, one audited MCP execution,
two physical sends and two terminal usage records. A type/content/order digest
compares the complete multi-part result with the physical upstream, retaining
client-added execution metadata. Codex 0.167.0-alpha.3.2 passed the native Responses
SSE case with the fixture's declared Low effort. Isolated config, synthetic keys
and loopback-only traffic keep this separate from user sessions, Desktop UI,
foreign-protocol and live-provider acceptance.

The separate, explicitly authorized live-profile mode uses one selected generated
catalog row and an exact declared effort through an existing authenticated loopback
Relay provider. The local key remains in the parent observer; the isolated client
uses a synthetic key. Responses are forwarded incrementally without changing their
bytes. First-byte, first-text, tool-argument, terminal, whole-client and between-turn
timings retain their separate meanings. The observer validates the provider's
actual call identity and complete client result before forwarding the next request.
In the parallel scenario, both results must match their original call IDs,
namespaces and arguments. The observer audits each tool once and rejects
unrelated executable output, duplicate executions and swapped or missing
results before further generation. Client traffic alone cannot prove account
selection, physical send count, durable usage or a cache improvement. See
[the driver and ledger checks](../CONTRIBUTING.md#installed-codex-tool-cycle)
and [the limits of this evidence](../roadmaps/DESKTOP.md#current-confirmation-scope).

### Claude Desktop profiles

ChatGPT, Claude Desktop, and OpenCode have separate profile ownership and recovery.
Claude uses a Relay-owned UUID profile in its `Claude-3p` library, preserves foreign
profiles/selections, and maps stable client-only Claude IDs back to real models.
External client configuration edits are allowed. With a valid recovery record,
explicit reconnect reapplies Relay's connection and model-catalog fields while
preserving unrelated client preferences, extension settings, renamed entries and
the original recovery point. Background refresh skips externally changed profile
bytes instead of overwriting them or reporting an ownership error. Automatic
detach preserves newer selections and consumes pending records without writing
the library. Explicit restore reinstates the saved selection (including default)
even after an external switch without an intervening attach. Missing selected
profiles block restore. Relay checks the recovery record, metadata and profiles
across shutdown. Edited profiles and renamed entries survive; foreign sign-ins
and profile contents are not snapshotted. The preservation flag contains no secrets and
defaults to false for existing recovery records. Missing-recovery reclamation
still requires the current endpoint/key binding and validated model identities,
not a display name. Malformed configuration, corrupt recovery/path data and an
actual concurrent write remain distinct errors, not bans on external editing.
There is one entry per enabled Messages-routable model, not one per effort.
Initial connection and refresh use the bounded streaming-client snapshot. Explicit
streaming denials and impossible conversions do not produce a Desktop entry;
source-only effort enums honor the same captured raw pool policy and reference
exclusions. A successful authoritative empty refresh clears the owned model list
while retaining authentication, foreign profiles and the original recovery point.
Initial connection still requires at least one usable model before closing or
writing client state. A failed snapshot keeps the saved profile.
Desktop's native effort menu is capped at the highest pool-allowed level on a
Messages route. `maxEffort` cannot remove intermediate holes, and supported
higher choices are not hidden. Incoming effort selections remain strict:
Relay rejects unsupported choices before dispatch instead of replacing them
with a lower level. Exact route/key scope and pool policy still apply.
Disabled thinking and explicit budgets retain their separate contracts.
Desktop can render arbitrary `thinking.effort_options`, but the third-party
`modelCatalogUrl` accepts only Anthropic-signed catalog bytes, not Relay's
own unsigned metadata. Do not configure a non-working local catalog or claim
the current picker matches sparse Relay sets. Exact per-model Desktop menus
remain open work in the [Desktop roadmap](../roadmaps/DESKTOP.md).
On verified Desktop 4.29.0+ installations, models resolved from an Anthropic
catalog record with a supported native effort cap use a version-neutral
`claude-relay-` route and the documented `behavesAs` identity. The identity comes
from the catalog's `anthropic/claude-*` source record, not a display name or a
foreign provider's claim. Desktop passes this association to embedded Code's
`modelPicker`; it is not an arbitrary effort enum or a capability declaration
for other vendors. Other models and older clients retain the currently generated
baseline IDs. An unknown publisher version cannot replace an existing identity
profile with a weaker baseline; authoritative-empty refresh still clears owned
entries. Missing-recovery reclaim requires each identity to match the freshly
generated route and catalog identity exactly. Historical `claude-zenith-` and
`claude-fable-5-zenith-` aliases are retired; they no longer resolve pool models.
Windows resolves the registered Desktop package and reads its publisher version
within one bounded metadata helper. The result must match the exact package
family and application ID, or the explicitly selected executable. Version
evidence is read afresh rather than cached across application updates. The
registered-package path keeps the previous combined discovery/version deadline;
an explicitly selected binary keeps its existing metadata-read deadline.
Catalog preparation skips publisher-version helpers when no generated model
needs an identity association and the owned profile has none. A saved identity
still requires version evidence before a nonempty replacement, even when the
new catalog has only other vendors; a failed probe preserves that profile.
The embedded Code engine has its own model-capability lookup. A Desktop picker
selection or saved session effort does not prove the effort sent over HTTP:
unsupported `max`/`xhigh` can become `high` inside that client. Installed Code
2.1.308 and 2.1.309 have passed generated-profile-to-loopback checks: Opus 4.6
preserves Max, and Opus 4.7 preserves Max/XHigh, on both native controls and
opaque Relay aliases. Each case keeps the requested wire model, sends one
Messages request, and consumes a complete synthetic SSE answer. This qualifies
the installed Code hop, not Desktop picker/settings handoff or a real provider.
An opt-in combined fixture also runs the generated alias through Relay's actual
in-process gateway and a synthetic Messages upstream. It checks the canonical
upstream model, unchanged Max/XHigh, one physical send and one successful usage
record per case. Both installed versions passed this combined path for the same
supported efforts. All endpoints and keys belong to the fixture; it does not use
the running application's accounts. Its observer buffers the synthetic SSE
answer and stubs token-count calls locally, so neither stream timing nor the
token-count endpoint is qualified by this check.
An Opus 4.6 XHigh control on 2.1.309 becomes High with or without an alias;
identity mapping does not create missing client capabilities. Relay records
and validates the received effort; it cannot safely infer a higher UI selection
from `high` or force every request to the profile's `maxEffort` cap.
Aliases grant no upstream capabilities, pricing, or context. Catalog overflow fails before
closing/writing rather than truncating. Client-owned MCP discovery is enabled
only in the owned profile.

The generated Claude profile sets `autoModeEnabled: false`: client-only model
aliases do not establish a separate safety-classifier route. Desktop otherwise
offers Auto mode by default, and a Fable-shaped alias can make Code fall back to
an unavailable Opus classifier. This leaves manual approvals available; Relay
does not enable bypass, override a user's permission mode, or substitute the
session model for the safety classifier. Enabling Auto requires a separately
qualified classifier integration, not an alias or an effort capability. See
the official [Desktop Auto-mode configuration](https://claude.com/docs/third-party/claude-desktop/configuration#automodeenabled)
and [Code classifier selection](https://code.claude.com/docs/en/permission-modes#default-classifier-model).
Profiles with retained ownership gain current flags on reconnect/catalog refresh.
Missing-recovery reclamation requires the complete current generated settings;
it does not infer defaults for an older profile. Non-UUID profiles are unmanaged:
Relay preserves their files, entries and previous selection rather than adopting
or deleting them. Recovery records for retired profile IDs are rejected unchanged.

### Per-application request formats

Application upstream preferences live in GatewaySettings and are applied by the
core to distinct managed application request keys, never inferred from a User-Agent.
The shared local API and LAN keys keep automatic routing. Auto preserves existing
native-first selection; Responses, Chat Completions, Messages and Gemini restrict
new text requests to an evidenced compatible upstream before rotation admission.
An unavailable selected protocol produces `upstream_protocol_unavailable`, not a
silent fallback. Provider/account transports and credentials are unchanged.
Each HTTP request and WebSocket `response.create` snapshots the current preference;
retries and internal HTTP handoffs retain that snapshot. A saved edit applies to
new requests on an already-open socket without interrupting in-flight work.
Retained response, tool and adapter history ownership keeps its original route,
even when the new preference hides its model from the application catalog and
route recovery is disabled. Scope revocations and explicit model disabling still
apply. Unrecognized stateless history cannot establish old route ownership.
Image endpoints and HTTP/WebSocket settings remain
separate. App catalogs project only matching text routes and capabilities.
OpenCode can select the matching provider package; Codex and Claude keep their native client APIs.
Older shared-key profiles keep Auto until explicit reconnection. Refresh preserves
their existing credential and never adopts a newer external login. Settings saves
are revision-checked and do not restart applications or replace the running gateway.

### OpenCode profiles

Relay writes the [OpenCode 2.x provider format](https://opencode.ai/docs/providers/#custom)
with native packages for Responses, Chat Completions, Messages, and Gemini.
It sets [`capabilities.reasoning`](https://opencode.ai/docs/models/#variants)
from the selected route's available levels. Without an evidenced control the
client offers no automatic variant; the provider default still works. Refresh
updates the generated controls and keeps manually defined variants.

`opencodeTransport` controls only the application-key pool profile's Responses
connection to Relay. In the [OpenCode 2.6.6 wire fixture](../../scripts/check/fixtures/opencode-wire.mjs),
the compatible Responses package uses HTTP. For WebSocket, Relay selects the native package
(`@opencode/ai/providers/openai/responses`) with `settings.transport: "websocket"`,
keeping the HTTP base URL and local key. OpenCode handles handshake fallback.
Auto (the default) prefers WebSocket when every model grouped under Responses
has a native streaming Responses route. Explicit WebSocket also covers converted
Responses routes; HTTP keeps the compatible package. Neither mode regroups
models, changes other formats or selects the provider's upstream transport.
Refresh recognizes both generated packages on the same authenticated pool
connection. Direct sources and older shared-key profiles do not opt in.

Direct OpenCode profiles constrain reference token limits by the exact selected
source/model/native endpoint's current numeric evidence. Other models and protocols
cannot supply that restriction, and the shared model catalog stays unchanged.
They use the same endpoint projection for tool and reasoning flags and intersected
effort levels. A denial or changed effort list updates only its selected route;
reference exclusions cannot be revived by a source declaration. Refresh removes
stale generated variants without selecting another effort for the user.
Pooled profiles use the eligible alternatives for the selected client API, not
model-wide flags alone. Direct and pooled profiles remove explicitly unsupported
image input while retaining separately declared PDF/audio/video modalities.
Allowed input types do not qualify the client's actual upload flow.
Saved custom windows remain preferences within current generated ceilings; refresh
cannot restore an older larger window over a known bound. Smaller saved windows
remain intact, including when source bounds later relax. Fresh profiles use current
evidence. Relay writes each known [OpenCode limit](https://opencode.ai/docs/models/#aliases)
independently, including a custom context window when the output limit is unknown.
Input and output limits cannot exceed a known context window. OpenCode can use an
Interactions upstream through a streaming adapter in the pool; direct launch
requires a streaming route in a format the SDK supports natively. An empty
compatible catalog cannot be reported as connected. Catalog refresh may still
remove obsolete managed entries.

### Managed Codex aliases

Managed Codex Responses requests using Relay's reserved model aliases treat
`reasoning.effort: none` as a picker placeholder only when reference metadata
confirms thinking, publishes no explicit control method, and the configured
route union advertises no effort choices. HTTP and WebSocket ingress remove
only that placeholder and retain other reasoning fields. Ordinary API clients,
raw model IDs, unknown metadata and models with evidenced controls keep their
original request. This is client compatibility policy, not an inference that
missing metadata means a provider cannot reason or accept a control.
OpenCode's built-in `Default` is the provider-default mode, not an advertised
effort, and cannot be removed by the model variant configuration. Clients that
cache the profile at startup must reload before its new effort list takes effect.

### Connection and recovery

Desktop **Pool → Connect** starts a stopped local API with the saved access
settings after the user chooses an application. ChatGPT switches without a prompt
by default. If confirmation is enabled, it precedes API startup. The protected
snapshot is required either way.
Startup must succeed before attachment. A startup failure offers retry for that
application without editing its profile. Adding members and opening or dismissing
the picker never start the API.

Connect validates routes, key, catalog, ownership, and launch target before process
changes. ChatGPT validates its catalog through the running gateway. Claude Desktop
and OpenCode retain only configured streaming routes for the profile's authenticated
key in that gateway; quota and cooldown do not change this catalog. Only the
requested launch preference starts the client after attachment.
The **Launch application** action in Overview opens the selected installed application with its existing configuration,
preserving running clients. It works with the local API stopped, an empty pool,
or a stale runtime/profile. This action does not attach a profile, refresh the
catalog, change credentials or start the API. The optional local sidebar guide
highlights existing controls for account or provider setup, pool membership
and application attachment. Navigation never runs these actions.
Only guide visibility persists, not a connection ID. Completion requires a
running gateway, an eligible pool member and an attached app with a compatible
text route. It does not test provider generation.
Launch preferences take precedence over `OPENCODE_BIN` / `CLAUDE_DESKTOP_BIN`,
then installation discovery. Explicit overrides are validated even when a client
is already running; invalid overrides never silently select another installation.
Autodetected files pass desktop identity and executable checks before a restart.
Discovery continues past CLI entries on PATH and compares Claude version numbers
numerically. Process control requires a recognized desktop path and excludes
Chromium helpers. OpenCode and Claude launch success requires a running desktop,
not merely a successful spawn. Blocking launch/restart commands run off the UI
thread; the legacy saved-key launch leaves Relay visible when launch fails.

Resetting local pool data first detaches Claude Desktop and then restores
managed ChatGPT bindings. Detaching consumes Claude's recovery record even for
a pending snapshot that never changed the active profile. Reset does not run
OpenCode snapshot restore.
If either prerequisite fails, the reset stops before clearing pool records.
After that point, clearing usage or deleting protected or temporary data can
fail even though the records are gone. Reset is not a transactional restore.

Named ChatGPT snapshots capture the current account/API authorization and active route.
Only root connection defaults, the selected named profile and its provider definition
are restored. Inactive profile overrides, reasoning/context preferences, MCP and auth
extensions remain current; shared defaults and provider definitions can still change
an inactive profile's effective connection. Model selections are restored when the
provider, endpoint or wire protocol changes, or the config is missing.
A referenced Relay-owned catalog and managed binding's protected undo data are
captured together. Restore recreates fresh undo references, preserving account identity,
token synchronization, catalog refresh and later detach; the snapshot remains reusable.
Payload v2 captures the effective credential document from `file`, OS `keyring`, or
`auto` (keyring first, file only when its entry is absent). It supports direct keyring
and `secret_auth_storage`: `secrets/codex_auth.age`, the Windows default, with only
`global/CODEX_AUTH` replaced. The shared encryption key, MCP namespaces and other entries
remain intact; a missing key for existing encrypted files requires recovery. Native
restore clears the stale fallback file. A locked store or process-only `ephemeral`
requires recovery rather than guessing credentials.
Legacy v1 file snapshots remain readable; v1 keyring snapshots lack captured authorization.
Codex's `auth.lock` coordinates credential changes. Snapshot capture also rechecks
`config.toml` and an authoritative `auth.json` after native credential reads.
Concurrent edits or removal return a retryable `conflict` before storing a snapshot,
preserving the current files. Keyring-backed capture leaves an unselected fallback
file undecoded and excludes it from content-conflict checks; `auto` uses that file
only when the native entry is absent. Completed external edits remain capturable.
The [profile journal](#application-profiles) binds the Codex profile, native
credential backend, protected binding secrets and staged history to one commit
decision. Recovery reacquires the authorization lock for native credentials
and restores only matching revisions. History repair uses the saved effective
provider, including custom API providers, without replacing the live database.
Process-interruption recovery does not guarantee durability after hardware failure.
OpenCode and Claude retain their separate recovery scopes. Reconnecting OpenCode
replaces only Relay's reserved entries in the old `provider` map. OpenCode restores
its saved connection without requiring a current Relay provider entry or reviving
legacy Relay entries. Explicit restore reinstates the saved model (including
its variant or the absence of a selection) and its saved provider definition,
even across provider-map changes. Newer settings for other providers and
unrelated preferences take precedence. The separate login store is not changed.
If the config is missing, recovery restores the snapshot without legacy Relay
entries. Semantically unchanged config keeps its bytes. A blank live file
is saved as `{}`, distinct from a missing file. A blank snapshot is still
rejected as potentially truncated. New snapshots must pass the restore parser
before Relay changes the connection.
A successfully consumed snapshot reports completion even when Relay's entries
were already removed. Malformed config or recovery data retains the snapshot;
the command clears only OpenCode's catalog warning after successful recovery.
Recovery parses captured config bytes before preparing a replacement. Comments
remain token separators; unterminated comments and empty comma entries are
rejected. A non-object `providers` or `provider` value stays untouched rather than being erased
by the connection merge. Conflicting snapshots or a malformed missing-file
marker require recovery. Config, snapshot and name bytes are rechecked before
applying the prepared restore and before consuming its record. Observed changes
return a conflict with recovery data retained; write failures permit a retry.
These are optimistic byte checks across independent application writers.
OpenCode config and snapshot reads use bounded, no-follow regular-file handles,
with a 16 MiB limit for config documents and separate bounds for snapshot labels
and missing-file markers. Unsafe nodes and oversized data retain the recovery
record. New snapshots use private atomic writes instead of copying through links.
Source edits do not upgrade an already running binary.

The retired personal-server runtime, management client, deployment templates and
account-transfer operations are removed. Existing ownership evidence is preserved
only for local recovery: affected accounts stay disabled and outside the pool
until the user confirms the external owner is stopped. Recovery never enables
an account or transfers credentials. Hosted is not a migration of that runtime.
