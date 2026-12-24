# Core and Desktop: from sign-in to model discovery

[Contract map](CORE_AND_DESKTOP.md#contract-map) · [Architecture](README.md) · [Desktop acceptance](../roadmaps/DESKTOP.md)

Start with [what the credential supports](CONNECTION_METHODS.md). A login
can exist without a usable model, a quota reading or permission to dispatch.

| Question | Follow the decision |
| --- | --- |
| Who stores and renews a login? | [Account ownership](#shared-account-management) → [sign-in checks](#connection-checks-and-sign-in) → [callback recovery](#callback-recovery-and-sign-in-errors) |
| Is this a key or a login? | [Registry](#connector-registry-and-grant-types) · [metered keys](#api-keys-and-metered-grants) · [subscription keys](#subscription-keys) · [Desktop login](#desktop-account-sign-in) |
| What can a partner grant send? | [Switches](#desktop-auth-switches-and-partner-oauth) → [client registration](#partner-registration-and-redirects) → [runtime configuration](#partner-runtime-configuration) → [transport matrix](#partner-transport-matrix) |
| Why did a conversation send the full history? | [SIWC registration](#siwc-registration-and-renewal) · [socket reuse](#siwc-transport-and-socket-reuse) → [prefix checks](#continuation-prefix-checks) → [fallback](#upgrade-refusals-and-http-fallback) · [tool discovery](#siwc-history-and-tool-discovery) |
| What follows an account? | [Bundles](#account-bundles-and-linked-authorizations) · [move versus copy](CONNECTION_TRANSFERS.md) · [grouping](#linking-and-grouping) · [quota readers](#plan-and-quota-sources) · [native Codex access](#native-codex-access) |
| Why is a model missing or restricted? | [Discovery](#model-discovery-and-route-evidence) → [route evidence](#reference-metadata-and-endpoint-evidence) → [client catalog](#client-catalogs-and-route-limits) → [endpoint limits](#endpoint-limits-and-conflicts) |

## Connections, discovery, and metadata

### Shared account management

`relay-core` owns provider sign-in/token exchange, credential validation and
rotation checkpoints for Codex, SIWC and Excel/BPS under `providers::chatgpt::connector`.
[Partner sign-ins](#desktop-auth-switches-and-partner-oauth) and
[source credentials](#api-keys-and-metered-grants) have separate paths.
Renewal and durable
credential updates use host-supplied `SecretBackend`, `CredentialLocks` and
`AccountMetadataSink` implementations; they do not open Desktop storage or emit
Tauri events. The host must use the same account lock for renewal, replacement
and removal, and keep revision checks across the final durable write.

`accounts::management` owns route-selection and membership rules through a
typed account view. `automations::reset_resources` owns linked-ledger selection,
thresholds and pending-reset decisions. Quota/credit observations are reduced
in the connector before the host commits them under its current account fence.
Quota does not imply support for additional resets.

`connector::monitoring` owns quota/model read ordering, bounded authorization
recovery, subscription fallback and success acknowledgement after durable/runtime
commit. `connector::reset_credits::workflow` owns balance confirmation, dispatch
markers and the single proven-401 retry with the same redemption ID. Ambiguous
responses retain the marker; a stale account revision cannot clear it.

`connector::oauth_flow` owns callback acceptance, persisted exchange claims,
completion checkpoints and cancellation. An authorization code is released only
after its claim is durable. A canceled attempt cannot persist a late token reply;
an already started exchange resumes from its saved checkpoint or requires a new
sign-in, never an unproven replay of the authorization code.

`connector::import` owns metadata preservation, discovery/quota probe order and
explicit admission rules. `accounts::removal` owns batch prepare/commit/rollback
ordering and runtime retirement after commit. Hosts implement transactional
storage and conditional recovery through these ports; they must not replace a
newer credential/record with an older operation's rollback snapshot.

Desktop owns sign-in windows and callback listeners, storage transactions,
process locks, local profile updates, runtime publication and UI events. These
adapters call the shared policies rather than maintaining a second version.
In-memory host and workflow tests exercise reuse and failure ordering without Tauri;
they do not implement or
qualify the Hosted server, tenant isolation or additional provider logins.

### Connection checks and sign-in

Find a method: [account and source registration](#connector-registry-and-grant-types) ·
[personal GitHub](#personal-github-and-copilot-inventory) ·
[partner sign-in](#desktop-auth-switches-and-partner-oauth) ·
[Claude](#claude-messages-executor) · [metered API](#api-keys-and-metered-grants) ·
[subscription keys](#subscription-keys) · [Codex, SIWC and Excel](#desktop-account-sign-in) ·
[SIWC renewal](#siwc-registration-and-renewal).

Explicit source connection checks use saved endpoints, authentication and proxy
settings without generation, catalog mutation or capability promotion. HTTP
headers and Responses WebSocket upgrades have separate redacted observations;
WebSocket uses its own HTTP/1.1 client rather than an HTTP/2 catalog connection.
Elapsed values include management admission and request/upgrade time, not model
inference. Timeouts retain their known classification; HTTP throttling suppresses
the extra WebSocket check. No redirects or direct proxy fallback are allowed.

Connections stores accounts, API sources, and proxies. Saving a connection does
not enable pool membership. Access owns listener/key settings and account
request policies; Pool owns membership and per-model rules.
API-source creation, import and key rotation share one save path. A failed live
update restores that source and its key before rebuilding the prior routes.
Import preview and confirmation match saved sources by normalized URL and key,
including the default URL when omitted. Confirmation rebuilds its lookup and
updates it after each save. Discovery cannot save a second source at an
already-matching resolved URL.
Source management rejects the local gateway URL, including its bare origin,
before reading the catalog.

Explicit source catalog refresh returns a credential-free summary of model IDs
added and removed at the fenced commit, rather than comparing a stale renderer
snapshot. Partial reads report their committed changes and incomplete status;
failed reads and retained manual lists are distinct from complete refreshes.
Failed runtime publication rolls back only the refreshed source, preserving
newer usage timestamps and neighboring records.
Changing a source's proxy retires its older catalog and balance reads.
Connections refreshes catalogs and balance without an additional result line.
Pool refresh keeps manual model lists and does not report incomplete discovery
as success.

#### Connector registry and grant types

Desktop (`DesktopCapabilities.accountConnectors`) and Hosted (`account_connectors`
in the owner inventory) list sign-in choices from the same
[connector registry](../../crates/relay-core/src/providers/connectors.rs).
Use [connection methods](CONNECTION_METHODS.md) for registered flows, key
profiles and the separation of account, source and personal grants. See
[adding a provider](README.md#add-a-provider-or-sign-in-method) for changes.
Clients keep the advertised order and offer only adapters they implement for
that ID, provider family and sign-in flow. Legacy defaults apply only when the
catalog is absent, never when it is empty. The account adapters are OpenAI
Codex, SIWC and Excel/BPS. A protocol listed in `alternateFlows` is not an
authorization to launch it. Desktop checks registration, flow and target at
command entry. The private-window requirement applies to the embedded account
browser, not external PKCE or device challenges. Only a protected completion checkpoint, not an
outstanding device code, can resume after restart.

Codex browser login requests `openid email profile offline_access` and
`prompt=login`, without connector permissions. Refresh uses form encoding
with `openid profile email`. Desktop no longer registers a new Agent Identity
during login; an existing bound identity is preserved.

Account attempts pin card and connection revisions. Source and personal
adapters retain their typed revision checks. Follow the shared
[registration and execution checks](CONNECTION_METHODS.md#from-registration-to-execution).
Management and economics use `AccountMethod` from that registry. Existing
JSON keeps `codex`, `siwc` and `excel_bps` (read alias `excel`); an adapter
without a compatibility name uses its connector ID. The in-memory index is
not persisted. Source and personal grants cannot become account methods.
The registered quota role distinguishes a private reader, shared estimate,
shared limit and linked-only grant. Only shared readers contribute another
grant's evidence. The displayed method comes from the chosen reader's binding,
never from whether its observation can stop dispatch.

#### Personal GitHub and Copilot inventory

The GitHub adapter uses the operator's own
[GitHub application](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps).
Set `RELAY_GITHUB_OAUTH_CLIENT_ID` or build with `RELAY_BUILTIN_GITHUB_OAUTH_CLIENT_ID`
to offer `github.device` in `local_personal_connectors`.
Selecting or removing a profile cancels pending logins.
A login selects the saved profile for the verified GitHub ID
and application or adds a new profile. Passing the selected `profileId` targets
only that account and reuses its proxy. `github_profiles` lists public profile
summaries with opaque local IDs; `select_github_profile` changes the selection.
`github_profile` renews only that selection on demand. Renewal fences the old
refresh token before exchange. If the outcome cannot be recovered, sign in
again rather than replaying it. `disconnect_github` removes only the selection
and requires its `profileId` when there are several profiles. This is not a
Copilot inference endpoint, a pool member or a Hosted administrator login.

For optional personal [Copilot SDK](https://github.com/microsoft/copilot-sdk/blob/main/docs/setup/github-oauth.md)
inventory, set `RELAY_COPILOT_CLI` to a trusted absolute native `copilot` or
`copilot-runtime` executable and `RELAY_COPILOT_CLI_SHA256` to its hex digest.
`github_copilot_inventory` opens a short-lived, isolated stdio process, checks
protocol v4 and supplies the current grant only to `models.list` and
`account.getQuota`. It accepts direct connections or an unauthenticated HTTP
proxy. Results are shared for up to 60 seconds within the same configuration,
proxy and grant revision. Independent [allowances and model rates](https://github.com/microsoft/copilot-sdk/blob/main/docs/features/usage-and-billing.md)
can be absent. Never sum allowances or convert AI credits into dollar prices.
These reads do not start an agent, enable tools, publish models or send prompts.

#### Desktop auth switches and partner OAuth

Start at [access policy](../../crates/relay-core/src/providers/access.rs),
[grant exchange](../../crates/relay-core/src/providers/partner/login.rs)
and [Desktop lifecycle](../../desktop/src-tauri/src/local_pool/commands/connections/partner/lifecycle.rs).
`local_authorization_methods` lists every registered Desktop method, even
before setup. Partner `potential_routes` have no approval endpoint; they
describe the adapter even when disabled or verification-only.
`readiness` distinguishes a ready method, required issuer settings, a client ID
or service account, spending confirmation, verification-only access, invalid
configuration and disabled access. An external flow is not a private browser
and does not inherit that window's capabilities.
This list contains no credentials and
proves neither model access nor a successful login. Use the individual
connector lists for actionable sign-ins.

No `RELAY_AUTH` setting is needed. Older installations can still opt out at
startup with e.g. `{"claude":false}` without deleting credentials. A legacy
`true` supplies neither a client nor permission. `github` controls personal
sign-in, `huggingface` and `vertex` control grants and `openrouter` controls
key issuance, not existing static keys. `kimi_code` and `minimax_plan` are
Hosted-only.

For saved pool logins, [Core](../../crates/relay-core/src/providers/connectors.rs)
checks the registered connector, host, issuing client, account binding and
requested action against the protected credential. Older records without an
issuer use the credential, never the display name or plan. An explicit mismatch
is a refusal. Preparation, renewal, model discovery, quota, subscription,
profile attachment and pool admission are distinct actions. A linked read
needs an eligible owner and a separately authorized reader. Admission does
not grant a particular model, protocol or service tier.

Devin needs no client ID or application entry. For other partners both
backends prefer the configured `client_id`, then `RELAY_<PROVIDER>_OAUTH_CLIENT_ID`,
then a public ID supplied when compiling Core as `RELAY_BUILTIN_<PROVIDER>_OAUTH_CLIENT_ID`,
then the pinned public client ID of the official shipped client. Use the
uppercase [provider name](../../hosted/server/SUPPLY.md#partner-oauth-switches).
For Kimi each layer tries the regional name (`KIMI_AI` or `KIMI_COM`) before
the shared `KIMI` ID. The two regions never share grants or endpoints. The
pinned Antigravity and Google Ultra clients also carry their public
installed-app client secrets; `RELAY_ANTIGRAVITY_CLIENT_SECRET` and
`RELAY_GOOGLE_ULTRA_CLIENT_SECRET` override them for a custom client. Never
embed a private secret, or supply a registration that does not authorize this
client.

##### Partner client identity

The [partner client envelope](../../crates/relay-core/src/providers/partner/client.rs)
pins each provider's public release identity so OAuth, refresh, profile,
discovery, catalog and inference requests carry one consistent client shape:

- Claude Code: `claude-cli/2.1.353 (external, cli)`, `x-app: cli`,
  `anthropic-dangerous-direct-browser-access: true` and the pinned Stainless
  metadata (`node`, `js`, SDK `0.128.0`, runtime `v26.12.1`, saved per-account
  OS/architecture).
- Antigravity: the Hub user agent
  `antigravity/hub/2.42.0 (aidev_client; os_type=..., arch=..., cl=1047352452)`
  on Cloud Code calls, with the full Cloud Code scope on consent (including
  `aicode`, required on initial non-SignIn exchange) and `access_type=offline`
  + `prompt=consent` outside verification-only SignIn. SignIn requests `openid`
  only and adds neither parameter. Known Hub release/changelist pairs are
  pinned; `RELAY_ANTIGRAVITY_CLIENT_VERSION` replaces the release and
  `RELAY_ANTIGRAVITY_CHANGELIST` (digits only) replaces its changelist. Each
  source uses its saved device profile for the platform, `x-client-name`,
  `x-client-version`, `x-machine-id` and `x-vscode-sessionid`. The request
  envelope carries a stable per-conversation `request.sessionId` (signed FNV-1a
  decimal), native `request.labels` (`cascade_id`, `root_cascade_id`,
  `trajectory_id`, `request_id`, `last_step_index`, `used_claude`,
  `used_claude_conservative`, `used_non_gemini_model`) and `requestId` shaped as
  `agent/<cascade>/<millis>/<trajectory>/<step>`. Session identity uses the
  verified project and scoped dialog, not the first user message.
- Google Ultra: the pinned client is OpenCode's allowlisted Desktop client;
  `RELAY_GOOGLE_ULTRA_CLIENT_VERSION` supplies `user-agent` and
  `x-goog-api-client` on the per-user quota path (default `opencode/2.6.6`),
  and source protocol requests carry `Api-Revision: 2026-05-20`. Use the
  registered client's printable ASCII version string (1–256 bytes). Inference
  requests `openid email profile` and `generative-language.peruserquota`, with
  DPoP; verification requests `openid` only. A bounded per-conversation cache
  replays provider-signed thought steps before matching tool-call groups when
  a stateless or restarted client omits them and sends no
  `previous_interaction_id`; explicit thoughts and server-side continuations
  win. [ConversationScope](../../crates/relay-core/src/conversation.rs)
  requires a host, Hosted workspace when applicable, authenticated key ID,
  explicit session/thread, source, grant generation, model and exact endpoint.
  A token refresh keeps the generation; a new login changes it. Legacy slots
  without one cannot restore thoughts. No prompt, window, installation,
  parent ID or cache hint can stand in for the dialog. Native Hosted
  Interactions distinguishes [stored and stateless profiles](../../hosted/server/EXECUTION.md#native-ultra-interactions).
  The [separately qualified
  conversions](CONNECTION_METHODS.md#hosted-client-and-supplier-protocols)
  use full tool history, not stored interaction IDs or the Desktop replay cache.
- Kimi: `kimi-code-cli/2.10.1`, `x-msh-platform: kimi_code_cli`, `x-msh-version`
  and the per-login random 32-hex `x-msh-device-id` (sensitive). Earlier dashed
  UUIDv4 grants are read and rewritten in the same canonical header form; the
  device ID is not identity evidence. The device profile also supplies
  `x-msh-device-name`, `x-msh-device-model`, `x-msh-os-version` and the same
  three values in `x-msh-client-metadata`.
- Grok CLI, Copilot CLI and Muse Code: their pinned CLI user agents and client
  headers (`x-grok-client-*`, `editor-version`/`copilot-integration-id`/
  `x-github-api-version: 2026-09-21`, `x-api-version`) on device challenges,
  polling, refresh and inference. Grok and Copilot platform tokens come from
  the saved per-account device profile. Grok conversation IDs and Muse
  session/thread/root IDs use the scoped dialog below.
- Devin: hosted chat metadata identifies the `chisel` chat client and version
  and carries a 732-hex device fingerprint stable for the source and grant
  session; the IDE version is
  not claimed for this flow. Metadata OS comes from the saved per-account device
  profile. Session and cascade IDs are stable per conversation
  (derived from the grant session and scoped dialog), field 15.2 carries a
  bounded process-local turn index, and field 15.4 is emitted on user-turn
  boundaries.

Antigravity correlates only explicit sessions and threads (for example,
`X-Session-Id` and `Thread-Id`). Hosted commits the fingerprint with the
admitted request; the worker cannot substitute a header. Without either
identifier each call gets a fresh cascade. A Gemini `continuationToken`
resumes a **decode**, not a conversation: resend the original context with
the same key, model and issuing route. It is not a cache hit or a delta.

For Devin, Grok and Muse, prefer the explicit Desktop session
and thread context, then a valid conversation or session field and finally
an explicit `prompt_cache_key`. Scope the hint to the source, key and, on
Hosted, workspace. Without an owner or a usable hint generate a fresh value.
This is correlation only: identical openings, a previous output ID or a
shared route do not grant continuation rights. Reusing a cache key across
dialogs is not a substitute for supplying different thread IDs.

##### Partner registration and redirects

Version strings are constants in the
[client module](../../crates/relay-core/src/providers/partner/client.rs); update them intentionally when
refreshing a pinned client. Set `RELAY_<PROVIDER>_CLIENT_VERSION` (`CLAUDE`,
`ANTIGRAVITY`, `COPILOT`, `GROK_BUILD`, `KIMI`, `MUSE_CODE`, `DEVIN`) to replace
just the release token at runtime; invalid values fall back to the pin.
Antigravity's Hub changelist has its own `RELAY_ANTIGRAVITY_CHANGELIST`
override. Ultra's existing `RELAY_GOOGLE_ULTRA_CLIENT_VERSION` remains the full
header value. `bun run check:client-versions` reports newer upstream releases
(including the Antigravity Hub channel) without editing files. Platform values
come from the saved per-source device profile rather than the host OS. Partner
routes stay on TCP (no opportunistic HTTP/3 probes); Antigravity requests use
HTTP/1.1 with a gzip replay fallback on 415, and the Chrome profile also sets
Chrome's HTTP/2 pseudo-header and SETTINGS order. Each provider has its own registration: a
configured client ID or runtime override still takes precedence over the pinned
public default, and Kimi's shared `KIMI` override applies to both regions after
their regional override.
Personal GitHub uses Relay metadata, not Copilot editor or integration headers.
The built-in ID requires its own exact callback. A different registered client
may specify its own HTTP loopback `redirect_uri` (explicit port above 1023,
no userinfo, query or fragment). No listener runs for device or headless methods.

| Browser | Default redirect | Additional backend prerequisites |
| --- | --- | --- |
| Claude | `http://localhost:54545/callback` | None |
| Antigravity | `http://localhost:51121/oauth-callback` | None for the built-in client (public secret pinned; `RELAY_ANTIGRAVITY_CLIENT_SECRET` overrides) |
| Google Ultra | `http://127.0.0.1:8787/oauth2callback` | None for the built-in client (public secret and `opencode/2.6.6` version pinned; `RELAY_GOOGLE_ULTRA_CLIENT_SECRET` and `RELAY_GOOGLE_ULTRA_CLIENT_VERSION` override) |
| Devin | `http://127.0.0.1:53218/callback` | No client ID |

A custom client without its required secret stops the flow before a challenge.
Do not send secrets through IPC or store them in application JSON. Local checks
establish the expected registration shape, not acceptance by the live issuer.

##### Partner runtime configuration

For built-in methods, `begin_partner_sign_in` uses the subscription by default;
an explicit `access = "sign_in"` override keeps verification-only.
`extraUsageDisabled` is accepted as a legacy declaration but no longer gates
inference. An explicit
`sourceId` can reuse that source's prior grant. This is a user/operator
declaration, not provider approval; see [subscription use](SUBSCRIPTION_USE.md).

`RELAY_PARTNER_OAUTH` is optional, e.g.
`[{"provider":"kimi_ai","client_id":"<your public app ID>"}]`.
An entry overrides the built-in method. Without an `access` field the host
resolves the entry to local inference; explicit `sign_in` and `off` remain
verification-only/disabled. `extra_usage_disabled` is accepted as a legacy
declaration but no longer gates inference. A foreign audience
is invalid. A missing client for one method does not prevent unrelated sign-ins.
An optional backend `login_mode` selects additional behavior:

- Claude inference defaults to `user:profile user:inference`. `claude_code`
  adds `user:sessions:claude_code user:mcp_servers user:file_upload`.
  `claude_code_with_key` also requests `org:create_api_key` on initial consent
  only, never on refresh. Relay does not automatically create an API key.
  If the issuer returns only a subset of the extra scopes, the next refresh
  requests only the standard pair. Changing configuration cannot expand a saved grant.
- `devin_headless` omits the listener and redirect URI. Return the form-encoded
  `code` and matching `state` to the same attempt. A session token is not a code.
- `antigravity_onboard` explicitly consents to creating a missing Cloud Code
  project. Standard login only reads eligibility and the existing project.
  Onboarding submits once, polls the same operation on the fixed origin and
  verifies the returned project with a second eligibility check. Renewal
  never creates a project. Denial and missing consent are distinct errors.
- `muse_deferred` seals only DCA. No pool use or automatic model refresh is
  allowed before minting. A manual catalog refresh requests the first key.
  `muse_replace` permits an explicitly targeted replacement outside the pool
  only after subscription, spending and endpoint checks. Desktop discards the
  previous grant's observed models, prices and probes, not operator settings.
  It never matches an account by tier or by the shared Meta issuer.

##### Desktop and Hosted authorization

`local_partner_connectors` and Hosted owner `partner_authorizations` use
the same [pre-login contract](../../crates/relay-core/src/providers/partner/contract.rs).
Disabled methods are absent. `sign_in` exposes the method but no `grant_policy`
or `routes`. For inference:

- `grant_policy` describes pool capacity (`issuer` or verified `principal`),
  adapter refresh support, model discovery and the optional plan counter
  reader. No reader means unknown quota, not unlimited use. Check the actual
  grant receipt for renewability and reauthorization.
- `routes` lists Relay's native `wire_api` values in preference order and
  names the actual provider `transport` separately. Desktop keeps
  `upstream` in that order and binds all listed wires on one source. Hosted
  requires [one approved endpoint](../../hosted/server/SUPPLY.md#partner-oauth-switches).
- `declared_features` lists baseline adapter features, not every optional
  feature. `cache_input` names a request hint, not a cache hit. Read
  `continuation` alongside four separate fields: `client_reference` (what
  the client may send), `upstream_state` (provider state used by Relay),
  `history_delivery` (full input, local replay or a bound delta) and
  `cache_evidence` (reported usage only).
  `unknown` means unqualified; `not_exposed` applies to this Relay path only.
  Neither a declaration nor a fixture is a model probe. Use the current
  source revision's model and protocol evidence before routing.

##### Partner transport matrix

Use the [grant policy](CONNECTION_METHODS.md#partner-grant-policy) for renewal,
quota and discovery. The [adapter tests](../../crates/relay-core/src/providers/partner/tests/contract.rs)
count 16 native routes and 25 Hosted approval targets because Copilot has
four possible origins. A target is not an approved offer. Both hosts declare
text and streaming; Desktop also declares function tools. Hosted qualifies
additional features per model. No row promises a cache hit.

| Grant | Native protocol on both hosts | Explicit continuation, Desktop / Hosted | Cache input, Desktop / Hosted |
| --- | --- | --- | --- |
| Claude | Messages | Message Thread / Message Thread | `cache_control` / none |
| Antigravity | Gemini via Cloud Code | `continuationToken` with full input / same | none / none |
| Google Ultra | Gemini Interactions | `previous_interaction_id` / [qualified stored interactions](../../hosted/server/EXECUTION.md#native-ultra-interactions) | none / none |
| Copilot | Chat, Responses, Messages | unqualified or unavailable / none | unqualified / unqualified or unavailable |
| Kimi.com, Kimi.ai | Chat, Responses, Messages | unqualified or unavailable / none | key on Chat and Responses / scoped key on Responses |
| Grok Build | Responses | `previous_response_id` → local replay / none | key / scoped key |
| Muse Code | Chat, Responses | unqualified or unavailable / none | unqualified / unqualified or unavailable |
| Devin | Chat via Connect RPC | none / none | none / none |

##### Copilot origin and catalog changes

Copilot binds the issued `api.individual.githubcopilot.com`,
`api.business.githubcopilot.com`, `api.enterprise.githubcopilot.com` or
`api.githubcopilot.com` origin. No tag on a legacy grant means individual.
Filter the account catalog before projecting endpoints. Explicitly disabled,
hidden, non-chat and virtual selector rows are not routable. Model
`supported_endpoints` narrow routes on that account. An absent list
allows legacy Chat only, an empty list none. Refresh cannot switch origins.
For a parked source only, `begin_partner_sign_in` accepts `copilotRebindTo`
with a different allowlisted origin and the existing `sourceId`. Complete a
fresh device flow on the saved proxy. The principal and application must
match and the issued origin must be the approved target. The commit changes
the grant revision and clears the old catalog; rediscover before admission.
Hosted requires a separate [owner-approved rebind](../../hosted/server/SUPPLY.md#copilot-origin-change).

##### Muse renewal and Grok replay

Muse does not inherit the metered Meta key's Messages support. Only Responses
gets the Muse tool namespace. On 401/403 Desktop blocks that child and
checkpoints a protected `pending_key` before scheduling renewal. Restart
resumes this recovery, not the failed generation. The original deferred login
still mints on demand only. Reissuing the rejected key requires a new login.

The Grok OAuth HTTP CLI proxy receives
materialized history, not a native `previous_response_id`; do not extrapolate
this to metered xAI.

##### Continuation ownership and replay

An explicit reference goes only to its owner. Without one, the caller's
history or an independently permitted local replay travels in the body;
Relay does not discard the prefix because a cache hint is present. With
diagnostics enabled, `routing.transport.requestPayload` records physical
JSON size, body size and mode, not messages or IDs. For single-member gzip
JSON, measure the decoded and on-wire bodies separately without rewriting
the request. At most two readers run, with a 16 MiB cap on each representation;
invalid, unsupported or over-budget observations are omitted. Binary Connect bodies
are checked at the test peer, not labeled JSON. Compare successful
`measured_cache()` samples by summing reads and input separately. Missing
or inconsistent meters are not zero reads. Cache writes are a separate metric.

To distinguish a delta from a restored replay or a full send, compare
[observed conversation turns](USAGE.md#observed-conversation-turns).
Diagnostics never establish ownership or authorize continuation.

##### Grant binding and model discovery

For `kimi_ai`, `kimi_com` and `grok_build` inference registrations, Relay
verifies identity by default when the required hosts are authorized.
`"verify_account":false` explicitly keeps issuer-only grants; `true` requires
verification even for older Hosted registrations. Kimi uses the regional
[`/coding/v1/me` user_id](https://github.com/MoonshotAI/kimi-code/blob/d50cf7db1cfff530a292bd4848cf9f534fee2ff7/packages/account/src/managed-userinfo.ts)
within a workspace, not a global person. Grok requires the
[xAI public subject contract](https://auth.x.ai/.well-known/openid-configuration):
the ES256 ID token must match the registered client, issuer and bearer
UserInfo subject. Refresh may omit the ID token but must prove the same
subject. Relay stores a capacity digest, not the raw profile or ID token.
Muse Code shares one pool allowance: neither a minted key, a tier nor an email proves
account identity. [Meta limits its onboarding subscription key](https://dev.meta.ai/help/subscriptions/subscribe-to-muse-code)
to Muse Code; it is not a Relay API grant. Use a separately authorized
metered Meta API key for direct API access.

Desktop snapshots candidate source revisions before sign-in. A verified
match renews the same source, preserving its settings, proxy, catalog and
membership. A changed client, proxy, revision or explicit target cannot
redirect this write. A new source starts outside the pool. Unidentified
grants and static plan keys can be saved separately but never identify a
replacement target. In the pool they exclude all other claims on their
issuer (regional for Kimi), even across protocols or within one batch.
Refresh does not upgrade an old unidentified grant. Turning verification
off makes verified slots unavailable, not anonymous. A failed lookup never
falls back to an unidentified login.

Both regional Kimi logins support Chat Completions,
Responses and Messages on one connection. New Kimi grants keep one random
32-hex device identifier from the device challenge through renewal, discovery,
quota reads and generation, sent as the sensitive `x-msh-device-id` header.
It is not a machine name or identity evidence. Older unbound grants stay
readable. For a [prefilled Kimi challenge](https://github.com/MoonshotAI/kimi-code/blob/ddbbcd4ba3eb4da775dc966db2c2b53c0c65cf77/packages/testkit/src/services/kimi-services.ts),
`verificationUri` can include only the matching public `user_code` on the
issuing region's HTTPS page. A separate manual URL must match that page.
The regional [managed catalog](https://github.com/MoonshotAI/kimi-code/blob/ddbbcd4ba3eb4da775dc966db2c2b53c0c65cf77/packages/account/src/managed-kimi-code.ts)
can constrain context (`limit.context`), reasoning levels, image input and
function tools on the binding read. A protocol preference does not authorize
another endpoint. These client formats are not live access evidence.
The [Desktop grant bridge tests](../../crates/relay-core/src/providers/keys/dispatch/desktop/replay.rs)
check the second send, including parallel results in reverse order. Chat
restores `reasoning_content`, Responses replays opaque reasoning items and
Messages restores signed and redacted blocks on the original grant. This is
local replay, not native storage or a cache hit. The native matrix above
does not grant extra capabilities to a converted route.
For [Kimi Chat usage](https://github.com/MoonshotAI/kimi-code/blob/ddbbcd4ba3eb4da775dc966db2c2b53c0c65cf77/packages/core/src/llm/builtin/protocol/openai/decode.ts),
`cached_tokens` can appear directly under `usage` or in `prompt_tokens_details`.
Hosted accepts the flat count only on the two regional Kimi Chat routes.
An absent counter is not a measured cache miss.

##### Challenges and renewal

The [shared attempt store](../../crates/relay-core/src/providers/attempts.rs)
limits each registry to 24 starts, outstanding challenges and exchanges
combined. Desktop keeps separate registries for partners, GitHub, Hugging Face
and OpenRouter. Hosted additionally binds each attempt to its approved operation.
Polling and cancellation affect only that attempt. A dropped exchange cannot
be resumed and a late reply cannot replace a newer credential.

Partner challenges distinguish `browser`, `headless` and `device`. Failed
exchanges return a stable diagnostic reason; restart rather than reusing a code.
The loopback browser adapter accepts only the registered port,
redirect and state before a single PKCE exchange. It returns
`pending`, `verified` or `connected` with a source ID, never the credential.
Only `connected` includes `grantInfo`. `local_source_authorization` rereads
the protected partner, Hugging Face or Vertex slot after restart without
contacting the provider. Static keys return `null`. The receipt reports expiry,
renewal and in-place reauthorization support, optional profile observation
time and explicit subscription status. `refreshAfterMs` is the renewal
threshold, not a scheduled job. `renewalState` distinguishes `current`,
`due`, `expired`, `pending_key` (no execution expiry yet) and an `unconfirmed`
exchange. Hosted can also report `renewing` and `rejected`. An expired renewable grant
does not by itself require another login. `requiresSignIn` is not a model,
quota or pool check. Issuer identity, workspace and optional Claude
name and organization details, Devin name and GitHub login stay in the protected
slot. Only Google Ultra retains optional profile fields from signed Google
claims, and only a verified email. When renewal confirms just the same Google
subject, the last signed profile keeps its original observation time. A new
signed profile replaces it, and reduced profile scopes clear it on a subject-only
renewal. A rate tier does not establish subscription
status or available quota.
`cancel_partner_sign_in` fences an outstanding exchange. New sources stay
outside the pool. Only a provably unsent refresh restores the last protected
grant for a later retry, and only if the source revision still matches.
An interrupted rotating refresh is not replayed.

##### Partner implementation references

Following CLIProxyAPI `bdfbde680ea9` (`internal/auth`, `sdk/auth`), a new
Copilot or Muse inference grant keeps its parent authorization inside the
protected slot. Only the child goes to generation. Reissue checks the same
GitHub ID and exact issued origin, or the Muse subscription, payment flag and
API root. The parent expiry limits reissue, not the child lifetime. Relay
uses its existing renewal threshold, checking an undated Muse key after at
most one day rather than waiting for a failed model request. Antigravity
stores current and paid tiers separately with the project and observed region,
not as quota evidence. A Muse 401/403 retires the rejected child, not the
connection. Desktop marks the live source and schedules fenced reissue before
republishing it. The rejection itself is in memory until the refresh job
claims the grant. Hosted persists `pending_key` and defers reissue to the
next authorized read. Neither resends generation.

The setup catalog, independent challenges and renewal readback follow the
management patterns reviewed in CLIProxyAPI `4bcc50d0` (`internal/api/handlers/management`).
Relay keeps application ownership, approvals and host-specific storage separate.

Reference: CLIProxyAPI `b2b8f863e3a867de90e219f162b455b4d41f7bae`
(`internal/auth` and `internal/runtime/executor`). Relay uses the regional
issuers, grant types and native request families with pinned public client
envelopes (see [client identity](#partner-client-identity)), not a shared credential
directory or arbitrary caller-supplied identity headers. The
Antigravity and Devin adapters translate Gemini and Chat text respectively
to fixed RPCs with provider-specific catalogs and bounded streaming decoders.
For Antigravity, `fetchAvailableModels` excludes internal or unavailable
entries, including case variants of denied IDs. Only explicit Cloud Code
input and output limits, image MIME support and adaptive thinking narrow
the Gemini route. They prove neither endpoint access nor remaining quota.
This is observed behavior, compared with CLIProxyAPI `4bcc50d0f164888104a1b64a79bb95dd3a459965`,
`sdk/auth/antigravity_models.go` and `sdk/auth/antigravity_catalog_models.go`.
At that revision `sdk/auth/kimi.go`, `sdk/auth/xai.go` and `sdk/auth/meta.go`
also allow multiple saved logins. Relay adopts that convenience, not filename
or email matching: distinct saved credentials alone do not prove independent
capacity or authorize replacing an existing Hosted source.

#### Claude Messages executor

The [Claude executor](../../crates/relay-core/src/providers/claude.rs) handles
only the direct Anthropic Messages endpoint, with either a static key or an
authorized Claude grant. As in CLIProxyAPI's `claude_executor_request.go`,
`claude_executor_auth.go` and `claude_executor_tokens.go`, the credential and
operation determine the request headers. Relay derives flags from the final
Messages body and checks the destination and native versus converted request
before the common send fence. After inserting breakpoints, cap direct tool,
system and message markers plus the automatic top-level marker at four.
Shorten later one-hour markers after a short TTL. Keep global scope only on
an uninterrupted global prefix, including for token counts. Never rewrite tool
schemas or arguments. Tool names, history, streaming, rotation and
usage stay in the shared adapters and runtime. A compatible Messages server keeps its
own connector. Relay neither launches Claude Code nor uses its local
credentials; partner requests use the [partner client identity](#partner-client-identity).
OAuth still requires the configured application and grant policy. Hosted admits
only its [qualified request subset](../../hosted/server/EXECUTION.md#first-funded-text-request).
When direct Messages responses include unified 5h or 7d headers, Desktop
diagnostics keep each valid status, rounded utilization in basis points and
plausible reset time separately. As in CLIProxyAPI's `helps/claude_ratelimit.go`,
model-specific and overage windows are not general usage. These observations
never activate paid fallback, prove account exhaustion or change billing.

#### API keys and metered grants

Desktop `local_key_connectors` lists the separate source connections and
their supported authorization methods (`key`, `headless_pkce`, `device_code`,
`service_account`).
`create_local_source.keyAccess` binds a key to an exact API root and set of
upstream protocols. Existing generic sources retain their transport until
`bind_local_source_connector` validates the saved credential in place.
The [OpenRouter headless PKCE exchange](https://openrouter.ai/docs/guides/overview/auth/oauth)
creates a metered API connection, not a
subscription. It neither returns the spending key to the renderer nor joins
the pool. Cancellation and expiry also fence an exchange in progress.

[Hugging Face device sign-in](https://huggingface.co/docs/hub/oauth) uses the
operator's public OAuth client ID and `openid inference-api`. The Desktop
commands `begin_huggingface_sign_in`, `poll_huggingface_sign_in` and
`cancel_huggingface_sign_in` exchange only the challenge, pending interval and
source record by default. With `includeProfile: true`, the initial request
also asks for `profile`. Only a successful sign-in can include the optional
username, Pro flag and observation time. The encrypted slot retains those
observations; they never identify the owner or authorize paid fallback.
No email, membership or billing scope is requested.
The selected proxy applies to each step. A new
connection starts outside the pool. To renew, supply its `sourceId` at begin;
the verified subject and client must match the protected record. Renewal
keeps the saved membership, proxy, catalog and settings. These are metered
inference grants, not subscription or static keys. Expiry blocks new
dispatches until sign-in; the token cannot be copied to Hosted or installed in
a direct application profile.

Hugging Face and OpenRouter share a Chat Completions catalog with optional
native Responses and Messages routes. Explicit endpoint exclusions still win.
For the [Hugging Face catalog](https://huggingface.co/docs/inference-providers/hub-api),
compare live providers only. Preserve a common price only when they agree,
and a capability or ceiling only when each can support it. Prices here are
per million, unlike the per-token [OpenRouter catalog](https://openrouter.ai/docs/guides/overview/models#pricing-overrides).
For pure `min_prompt_tokens` overrides, the highest threshold strictly below
the prompt size overrides the base components. Time-dependent prices, request
fees, variable-router prices and unrepresentable thresholds are not flat quotes.
For the metered Moonshot API, Messages uses
`/anthropic/v1/messages` and discovery uses `/v1/models` on the **same** regional
origin; neither path belongs to Kimi Code.

For the global and US [xAI catalogs](https://docs.grok.com/developers/rest-api-reference/inference/models),
convert text rates from cents per 100 million tokens to microUSD per million.
An `inclusive: true` context schedule starts at the named token count:
128,000 is long for this schedule, while a legacy `above128k` schedule still
starts at 128,001. The equivalent `after` values are 127,999 and 128,000.
Do not flatten a separate long-context price or approximate an unsupported
threshold. A reasoning-effort list does not enable a route. The
[Hosted catalog](../../hosted/server/SUPPLY.md#refresh-the-api-source-catalog)
keeps advisory prices and protocol evidence next to the exact case-sensitive
model IDs, separate from qualification and settlement.

Direct [OpenAI](https://developers.openai.com/api/docs/guides/rate-limits),
[Anthropic](https://platform.claude.com/docs/en/api/rate-limits) and
[Meta](https://dev.meta.ai/docs/pricing-rate-limits) text API diagnostics
record paired numeric response rate headers separately from subscription quota.
Keep project, input, output and priority windows distinct; no inferred reset
or sum. A rounded zero cannot enable paid backup. Desktop includes these
observations in detailed attempt exports. Hosted counts samples and zero
readings per worker without retaining provider or workspace identifiers.

`connect_vertex_service_account` opens a native file picker. The signed
grant is bound to its project, service identity, location and source. Its
bearer is renewed before expiry through the shared refresh coordinator.
Discovery reads the regional Google publisher catalog, not project IAM or
price evidence. Manual model selection remains possible. Hosted uses its
own [sealed source intake](../../hosted/server/README.md), not Desktop slots.
New grants for the same verified Hugging Face subject and client or the same
Vertex service identity, project and region use one source slot, regardless
of the selected protocol, signing key or numeric document label. The signed
issuer identifies the service. Desktop recognizes the matching source at
login and checks its original binding again before replacing the grant.
Old Desktop device slots without a cross-slot identifier cannot join alongside
another grant of the same issuer. They acquire the identifier on verified
reauthorization; email is never a substitute.

Desktop stages one source key creation, rotation or deletion at a time in the
encrypted vault. SQLite commits an opaque transaction ID with the source and
refresh revision. Before starting the gateway, Relay reconciles any interrupted
write against that ID, even when old and new tokens have identical expiries.
A failed gateway publication restores the previous connection and retires
reads started under the unsuccessful revision. No secret goes into SQLite.

#### Subscription keys

Kimi Code and MiniMax Plan use source transport and source permissions but
count as subscription supply for rotation. They consume consumer plan quota;
see [subscription use](SUBSCRIPTION_USE.md) for provider permission and account
risk. [Hosted subscription keys](../../hosted/server/SUPPLY.md#subscription-keys)
share the endpoint registry, model rules and quota readers, not Desktop
permissions or stored credentials. Each plan has one eligible pool slot per
issuer, not a limit on saved keys. Rotate a selected key in place.
`extraUsageDisabled` is a legacy owner assertion accepted for compatibility, not
a provider check or an inference gate. A manual reserve in basis points requires fresh applicable
quota evidence. Shared and exact model windows apply together. A partial read
does not clear an unexpired exhausted window or refresh its observation time.
After a failed read, cached values remain visible but no longer authorize
spending against a reserve or switching to a metered source.
Only active zeroes survive restart. They block the same connection until a
new reading of that counter, its reported reset or, when no reset was
reported, expiry of the original observation (20 minutes). A partial read
or restart cannot renew that interval. A saved block cannot authorize payment.
Changing a proxy, catalog or enabled state does not refill a subscription.
Renewing the same protected grant or reauthorizing its verified owner keeps
these blocks, without treating them as fresh readings. Replacing a static
plan key or completing a deletion retires the previous limits;
rolling either change back restores the block. A failed quota write cannot
authorize a paid transition.
Only fresh explicit exhaustion with a future reset can permit a metered
transition under the separate quota-fallback policy. Automatic mode does not
switch to metered supply just because a subscription is temporarily unavailable.
For [MiniMax M Plan](https://platform.minimax.io/docs/m-plan/usage-rules)
use `remains_percent` at the API origin. The weekly pool covers all models;
the separate 5-hour pool excludes weekly-only models. An explicit exhausted
status is distinct from a rounded 100% used or an unlimited window.
The common API catalog does not confer subscription access to the
[pay-as-you-go-only M4 Highspeed](https://platform.minimax.io/docs/faq/models).
[Kimi Code](https://www.kimi.com/code/docs/en/kimi-code/membership.html)
only contributes windows actually returned by the provider; a new plan
need not have a weekly counter. Exact `usage` or `limits` take precedence
over [managed ratios](https://github.com/MoonshotAI/kimi-code/blob/ddbbcd4ba3eb4da775dc966db2c2b53c0c65cf77/packages/account/src/managed-usage.ts).
Only in their absence, dated five-hour, seven-day and monthly total ratios
report remaining basis points rounded down. An undated ratio is insufficient.
The monthly code breakdown and booster wallet are not additional allowances.
A rounded zero can block until reset but cannot authorize paid fallback.
Sibling models in a shared bucket spend against the same reserve. Separate
paid wallets never fund that reserve. Routing diagnostics record the connection
method and the limiting fresh counter's origin, not its private identifiers.

For either plan, Desktop keeps one optional fixed purchase cost in microUSD
on the connection. `create_local_source` accepts `purchaseCostMicroUsd`;
`set_local_subscription_cost` accepts `change` with `action: "set"` and
`microUsd`, or `action: "clear"`. Zero is an explicitly free subscription,
not an unknown price. This setting does not affect dispatch, model rates,
metered API expenses or the API-equivalent estimate.

#### Desktop account sign-in

Follow the [Desktop commands](../../desktop/src-tauri/src/local_pool/commands/oauth.rs)
to the [shared flow](../../crates/relay-core/src/providers/chatgpt/connector/oauth_flow.rs)
and [checkpoint tests](../../crates/relay-core/src/providers/chatgpt/connector/oauth_flow/lifecycle/tests.rs).

Connections offer Codex (`codex`, the default), SIWC (`siwc`), and
Excel (`excel_bps`). Repeat sign-in from a card uses only that connection's method.
On Windows, account sign-in uses a private pane beside the controls, outside
Tauri's IPC and capability system. Other desktop platforms use a separate private
window. Each method supports new sign-in, resume and reauthentication with its
original issuing client; no connection is deleted, relabeled or silently
converted to another login method.
For a new account or **Sign in to see quota** (including a saved reader),
choosing the method opens a draft. Starting the private form issues the timed
attempt. Its provider URL stays native; reopening does not renew the deadline.
The core registry grants connect, reauthentication, attach and quota purposes
explicitly. A pending account attempt checks the original card, selected
connection and route revisions again before saving. Changing the route cancels
the attempt rather than redirecting a pending exchange.
Opening the page or choosing a proxy opens the private sign-in surface explicitly.
The surface stays open after callback receipt until the flow reaches a terminal
status, so a successful completion can retain its browser profile before the
WebView closes.
Desktop seals pending OAuth snapshots before atomic writes in `temp/oauth_pending`
with a dedicated key in the local vault. A missing key or damaged envelope never
falls back to JSON. Startup retires recognized legacy plaintext attempts rather
than trusting them; restart an interrupted sign-in after upgrading.

On Windows, both sign-in surfaces require WebView2 InPrivate before navigating.
The per-connection `data/sign-in` directory still isolates browser processes,
but login history, cookies and site data do not carry over to a new session.
The logical device profile belongs to the card, not to
the currently selected method or its position in the list. Each separately
authorized method keeps its own connection storage key, so methods on the same
card have independent cookies and site data even while they share the card's
logical device profile. A new standalone card reserves a draft profile; a saved
card keeps its profile for reauthentication, while a newly linked method keeps
the card's logical profile and receives its own connection storage for the new
grant. Site data is never copied between methods.
Completion retains a successful draft profile only after the account commit.
Startup recovery touches only marked drafts outside the saved inventory after
acquiring their exclusive lease and checking that WebView2 has closed.
A completed or resumed saved account keeps its directory; a draft that is
canceled, rejected or never commits is removed after its WebView closes.
Cleanup waits for WebView2 processes using that directory, then applies bounded
file-lock retries off the UI thread. Process inspection is limited to this
cleanup, and no command-line data enters diagnostics.
Before loading a provider, both Windows sign-in views set WebView2 tracking
prevention to Strict on the isolated profile and disable browser password
saving and autofill. If setup fails, the provider page does not load. This
does not erase earlier profiles or block all data collection by the provider.
Sign-in documents and subframes disable peer connections and WebTransport.
This is not a process firewall or a guarantee about background DNS or UDP.
Both views deny browser permission requests (including clipboard reads),
downloads and pop-ups. When debug diagnostics are enabled, permission denials
record the permission category only, without URLs or account data.
Both sides of the Windows sign-in dialog use WebView2's native edit menu
without hiding the form. Only cut, copy, paste and select all are retained;
WebView2 runs them directly without a Relay clipboard or command bridge.
On Linux/macOS, each opening uses the engine's new ephemeral context/data store
without cookies or site storage from an earlier opening. Focusing
an open page keeps the current attempt. Card refreshes,
page changes and moving Relay to the tray with an open sign-in do not cancel it.
OAuth state, saved credentials, account Notes and Relay
settings retain their existing authorities; external-browser sessions are not
cleared. Legacy sign-in caches are not opened or deleted by login.
SIWC uses the existing effective proxy. A configured account, explicit or
inherited common proxy is required for sign-in, quota reads and execution; a
proxy failure never falls back to direct access for SIWC or Excel/BPS. Direct
access is used only when no proxy applies to the route and pool policy permits
it. HTTPS proxies use the local bridge with platform certificate and hostname
validation before any credentials are sent. HTTP proxies do not encrypt proxy
credentials. The exact SIWC redirect is captured by the native callback validator without
routing the loopback callback through the proxy. State,
PKCE, nonce, issuing-client checks and cancellation fences remain unchanged;
external pages receive no Tauri IPC permissions or saved-login automation.
This embedded SIWC flow is a deliberate Desktop deviation from the official
system-browser guidance linked below, not a provider compatibility guarantee.
Neither copying the authorization link nor an external browser is a recovery
path for these private forms. A fresh exchange from the active SIWC card can
link a standalone Excel or Codex grant under the
[linked authorization rules](#account-bundles-and-linked-authorizations).
A quota-only sign-in keeps SIWC selected and does not admit another pool member.
New sign-in autosaves email, mailbox link, password and TOTP secret to one encrypted
Desktop vault draft. It survives method and proxy changes, cancellation and
restart. Clearing all fields discards it. Only a draft shown in the
current sign-in dialog is eligible, even after collapsing **Sign-in details**. After a
successful account save, Desktop merges nonempty fields into the card's notes
and removes the matching draft revision in one vault write. A validation or
write failure leaves the draft available and reports the partial success.
Reauthentication, route linking and quota sign-in use the existing card's notes
instead. The card's **Notes** dialog and **Sign-in details** share the same
view: saved fields are read-only until edited, empty notes open for input,
and the TOTP secret appears only in the editor. Only the sign-in panel's
expanded state is remembered. Desktop and Hosted store an optional HTTPS
mailbox bookmark in the account's protected notes, not in browser storage or
account export files. A link can be copied even if no code lookup is supported.
Opening notes never requests a mail code. A new matching link starts the
preview; a saved one requires **Get code**. Desktop checks for the
address from Notes as one path segment or query value. The native command
checks the address and pins public DNS results for a direct GET on port 443
without redirects, cookies or browser credentials. It reads up to 64 KiB of
UTF-8 text, static HTML or JSON within 15 seconds, runs no scripts and returns
only a single unambiguous numeric code. The response and code are not saved.
Hosted sends only the address to its fixed icmail integration for a lookup;
it never fetches a supplied URL.
The email code appears beside the TOTP code. Successful lookups refresh every
10 seconds while visible; failures wait for a manual retry. Clearing the link
or closing the panel stops refresh. The stored phone number remains preserved
without a visible field.
On Windows, macOS and Linux, right-clicking an Excel/BPS account's
sign-in-required action immediately starts an automatic
attempt without a menu, using its saved
email/password and, on an identified authenticator challenge, a fresh TOTP.
The isolated WebView, effective proxy, OAuth callback validation
and target-identity checkpoint remain authoritative. Notes stay native until an
exact HTTPS auth.openai.com login form needs one value; no external-page IPC is
enabled. Each evaluation carries a deadline checked in the page before filling
and submitting, so a delayed evaluation cannot submit after its native timeout.
An empty hydrating form gets a bounded five-second grace per page/transition;
CAPTCHA and explicit errors still stop immediately. Each stage is submitted at
most once. Submitter text, input values and accessible labels are checked before
filling and again before submission; account creation, recovery and authorization
actions require manual continuation. CAPTCHA, ordinary form errors, consent, social
login, unknown forms or a 45-second limit stop automation and reveal the same
window. Manual resume stops automation without replacing that window; cancel,
replacement and window destruction fence the task. No unattended completion is
guaranteed and no new provider authentication API is introduced.
Native manual-fallback notifications carry only login ID and redacted automation
state through the existing OAuth event listener. They cannot rewind callback or
terminal status; early events survive start completion. The manual fallback
event clears the progress hint without dismissing a sign-in page denial.

#### Callback recovery and sign-in errors

Persisted loopback attempts retain the issuing client's exact redirect host:
`localhost` for Codex and `127.0.0.1` for SIWC, including after restart.
Early status events are matched by login ID, so another attempt cannot hide a
callback received before start returns. Targeted reauthentication uses the
account's effective proxy or direct override for token exchange; the common
proxy does not replace that route. Desktop browser attempts retain a digest of
the selected mode and effective route, not a proxy URL. Resume and exchange
reject changed routes and older unbound browser attempts. An explicit proxy
choice can replace a pending route, never a received callback. Device sign-in
uses its separate checkpoint binding.
OAuth progress uses the same status event with closed callback, token-exchange,
identity-validation and saving stages, per-stage elapsed milliseconds and safe
failure codes. Progress cannot restart completion or rewind terminal state; the
first failure remains visible. Desktop shows a token endpoint rejection in the
sign-in dialog only, with the available HTTP status and an allowlisted error
code. Diagnostics exclude credentials and raw replies.
While a private Desktop sign-in is pending, only the exact HTTPS OpenAI auth
origin is checked for visible `account_deactivated` or `deactivated_workspace`
codes. The reported spelling `account_diactivated` stays unconfirmed rather
than being normalized. A notice is not a callback or a verified identity. It never
changes saved accounts or inspects an external browser. Once the notice is
sent, Relay closes that private browser and stops automation without canceling
the OAuth listener. The error replaces the sign-in controls with no reopen action.
Only a saved reauthentication target offers **Move to trash** alongside **Close**.
This explicit action cancels the attempt before moving just that registration,
not its linked methods or a source of login notes. Remaining methods stay
linked if the selected method remains. Removing it leaves the others separate
without promoting a replacement to the pool. Expired or failed attempts offer
only dismissal.
`oauth-sign-in-page` records each code once per window, correlating the attempt
and optional reauthentication target by hash, not by login notes or page text.
Desktop SIWC, BPS and Codex renewal failures record the issuing client, loaded
credential generation, remaining access lifetime, prior backoff count, lock
wait, elapsed time, rotation uncertainty, selected route and available send or
HTTP evidence. A proxy CONNECT 407 is recorded separately from an issuer response.
A connection timeout with a configured proxy is not a proxy rejection.
Account JSON imports reject duplicate object fields at every depth, including
escape-equivalent keys, before materializing values. JSONL keeps malformed rows
separate from valid accounts; access-only tokens and existing formats remain valid.
Transient provider token-refresh failures persist a credential-scoped retry budget
under the existing process lock: delays grow from five seconds to five minutes.
Valid access tokens remain usable; successful rotation or a new login clears the
budget. Terminal grant failures keep their reauthentication semantics. SIWC's
uncertain-rotation checkpoint remains authoritative, not an automatic retry grant.
BPS also keeps its pre-send checkpoint if the exchange may have reached the
issuer but no usable success reply could be recovered. This includes a lost
transport reply and unreadable or invalid successful responses. The old grant
cannot be retried after restart. Expiring the same bearer on a later 401
advances the local generation but does not clear this checkpoint. A newer
login with replacement tokens wins. Existing access is usable only until its
known expiry; otherwise recovery requires sign-in. Preflight failures and explicit
negative HTTP responses retain the ordinary backoff or terminal grant policy.

#### SIWC registration and renewal

SIWC persists a protected registration (issued client ID, verified subject,
host ID, granted scopes, expiry and rotating tokens) using the existing vault.
Dynamic registration sends a stable installation label derived from the card's
saved host ID: `Zenith Relay card-{hex(sha256(host_id)[..6])}`. It names Relay
explicitly and does not imitate a native client, a provider-issued client ID or
an account email; bootstrap registration accepts only this exact label or the
legacy `Zenith Relay` label. The initial dynamic client ID is never used for
exchange or refresh. Callbacks
use PKCE/state/nonce and 127.0.0.1; RS256/JWKS verification checks issuer,
audience, expiry and nonce. Reauthorization stays with the selected registration.
Returning sign-in may use its verified email as an attempt-bound `login_hint`;
retained ID tokens stay out of browser URLs. Public signing keys use a bounded
in-memory cache with serialized retrieval and key-rotation refresh. A key-service
outage remains retryable; expired keys and invalid signatures are rejected.
Missing plan permission preserves sign-in but prevents pool admission/inference;
an identity-only reply saves verified identity without access or refresh tokens.
Management request preparation checks this permission before registering tokens
with the shared authority and again after preparing the current credentials.
An unexpired token alone cannot enable plan usage.
An explicit later sign-in requests consent. Refresh timing accepts Unix seconds
or RFC3339 dates and retains omitted grant scopes on renewal. SIWC rotation
checkpoints fence an uncertain refresh reply. Received replacements are persisted
before fallible identity verification, outside usable credentials and authority.
Restart or cancellation resumes verification of the same protected reply, bound
to the current registration and credential generation, without refreshing twice.
SIWC claims its grant only after HTTP admission and a final host check. Cancellation
in the queue leaves no checkpoint. The transport cannot send until the checkpoint
is durable; a proven connection failure before send releases it for later retry.
On Windows, both gateway and account-management renewals defer new SIWC exchanges
during sleep, unattended wake and the first 15 seconds after interactive resume.
Modern Standby uses session display notifications. Deferral keeps valid access
tokens usable and does not stop verification of a received replacement.
Cancelling a Desktop gateway or management waiter before renewal admission
does not claim a grant. After admission the authority finishes the same exchange
and fenced writes independently, without keeping the request or lease alive.
On process exit (not closing the window to the tray), Desktop closes renewal
admission for both gateway and account management. Queued SIWC exchanges cannot
claim a grant after this point. Already admitted renewals have one shared
22-second deadline through the final metadata write. Timeout or cancellation
does not clear the recovery checkpoint or authorize another exchange.
An unresolved SIWC rotation outcome stops further exchanges of that grant, while
an access token with a known future expiry remains usable in the existing
`degraded_access_only` state. The durable checkpoint survives restart; reaching
actual expiry or a confirmed access rejection requires reauthentication with
`token_rotation_recovery_required`. An invalid checkpoint or received identity
still requires reauthentication immediately. Provider renewal windows are checked
before claiming a grant: the authority schedules the next attempt at
`earliest_refresh_at`, keeps genuinely unexpired access usable, and does not count
the wait as a failed refresh. New sign-in replaces this scheduling state.
SIWC renewal diagnostics include checkpoint recovery failures, origin, stage, HTTP status
and bounded request ID when available, and the next permitted attempt. Desktop
records interrupted renewals and exit timeouts with the stage, hashed account,
generation and elapsed time. Lifecycle diagnostics distinguish the caller,
detachment and the final preparation outcome. Debug mode also records exit waits and completion.
Desktop records the reason and generation when a renewal first persists a sign-in
requirement, separately from failed management jobs. Diagnostics omit tokens,
identities, URLs and response bodies. A temporary vault I/O or
write-verification failure remains retryable and preserves the checkpoint and
credentials. Request diagnostics distinguish recovery from credential-storage
unavailability.
Direct hard deletion attempts SIWC revocation before removing local credentials
when the issuer is enabled. Disabling the method still allows inspection,
trash, restore and local deletion without a provider call or a claim of remote
revocation. Restore leaves the account paused and outside the pool.
Identity-only sign-ins and unactivated imports have no owned renewable session
to revoke. Revocation selects the latest protected rotation replacement under
the credential lock without activating it. Unknown or invalid rotation outcomes
retain the connection rather than revoking a consumed token and claiming success.
Trash is reversible and does not revoke. Remote revocation cannot be undone if
a subsequent local delete fails: rollback restores local data but closes the
gateway; that connection needs reauthorization before restarting the gateway.

### SIWC transport and socket reuse

SIWC uses account-scoped public `/v1/models` over HTTP. Text generations,
including summary compaction and local catalog rounds, prefer WebSocket on
`/v1/responses`, with `store=false` and terminal `response.completed`, regardless
of the client transport. Sign-in and token renewal use HTTP.

Identified conversations can retain one authenticated upstream socket per local
key, account, conversation, endpoint, upstream model and workload. Switching models
does not overwrite another model's last completed response on a retained socket.
An unidentified downstream
WebSocket uses its own connection scope; named streams are isolated within the
client connection even when they share chat headers. This volatile scope is
never sent as a provider cache key or used to authorize replay. Explicit pre-dispatch
task origins separate conversation, memory extraction, consolidation and other known
background work; missing or unknown origins remain conversation work. These
workloads share one bounded store, not separate reserved capacity.
A plain extraction on a busy lane uses an isolated socket immediately
(`parallel_extraction`) and cannot replace the original checkpoint. Other turns,
including prewarm and native discovery, wait up to two seconds for the same lane
before using an isolated socket. Cancelling the wait sends nothing and releases
the queue slot.
The store holds at most 32 retained lanes, expires
idle lanes after 30 minutes, and replaces sockets older than 55 minutes between turns.
Warm lookups inspect only the requested lane under a shared lock; expired or
new lanes use exclusive admission and reap stale entries.
At capacity, a new session reclaims an unlocked lane without a parked socket
or with a finished idle task first, then a parked prewarm-only connection,
then a completed conversation. Each group uses least-recently-used order;
active owners and queued borrowers are pinned. Up to 64 scoped digests for
55 minutes distinguish capacity eviction (`session_evicted`) from idle expiry
(`session_expired`) on return. They cannot restore a socket or its checkpoint.
Authorization and dispatch budget are rechecked after waiting, before binding
or taking the socket. A renewed grant or authorization revision discards old
lane state only after the current authority is verified.
Reset diagnostics distinguish a changed bearer (`credential_changed`) from a new
authorization incarnation with the same bearer (`authorization_changed`). Neither
reason exposes credential material or weakens dispatch fences. Repeated preparation
of the current authorization preserves the socket and its checkpoint.
For a new physical socket, `socketPreparationRefreshed` reports whether this
dispatch's OAuth preparation returned `Refreshed` rather than `Ready`. Ready can
follow a refresh elsewhere. Neither a reset nor a refresh implies a sign-out.
Retained idle sockets answer peer pings and send control-only pings every 20 seconds.
Their task stops on idle/connection expiry, invalid peer frames, transport failure
or owner removal; resuming a turn transfers the socket back to the same dispatch
owner. Heartbeats never create generations, refresh credentials or extend the TTL.

#### Continuation prefix checks

Continuation sends a provider `previous_response_id` and new items only after
the prepared history exactly matches the previous input and completed output,
with unchanged request settings except for the tool restriction below.
Comparison ignores JSON object key order,
preserving array order, opaque strings and the outgoing payload. A completed
reasoning item's omitted `status` is equivalent to `status=completed` only for
this comparison, matching Codex's typed replay. IDs, ciphertext, summaries,
unknown fields and non-completed statuses remain part of the proof.
An identified assistant message with a content array may omit its original
`status: "completed"` on replay, matching [Codex's optional message status](https://github.com/openai/codex/blob/340a18ed7cd0aea3bc218838d9ac1f0f30efb1ac/codex-rs/protocol/src/models.rs#L1108-L1120)
(`omitted_completed_message_status`). Adding or changing that status, or removing
it from earlier input, requires full history.
For an identified function call, the replay may omit `status: "completed"` or
SDK `parsed_arguments` that are null or exactly reproduce the original JSON
arguments. Relay compares all other fields, keeps the upstream output on the
same socket and reports a match as `socketOutputReconciled`. Unknown field
omissions are not classified as metadata.
The output-only string `created_by` on assistant messages, reasoning and
function/custom calls is also excluded from comparison, matching the official
[SDK input conversion](https://github.com/openai/openai-node/blob/a0719fc6c835756cdf76f6c38f19a2240f0f0426/src/lib/responses/ResponseInputItems.ts).
Malformed provenance and other item kinds remain exact. This does not remove
fields from forwarded output, full-history requests or the new continuation suffix.
An omitted string `created_by` on a matching allowlisted item also reports
`socketOutputReconciled` when the relevant diagnostics are available.
On identified reasoning, assistant messages and function/custom calls, replay
may omit the [producing agent](https://github.com/openai/openai-node/blob/2442a0ca8a934aa4b41fe1c797717e4713568739/src/resources/beta/responses/responses.ts)
only for the exact object `{"agent_name":"/root"}` with no conflicting creator.
Introduced or changed attribution, other agents and edits to earlier input require
full history. A standalone match reports `omitted_root_agent_attribution`.
On these items and identified, completed `web_search_call` items, Relay accepts
omitting `metadata: {"turn_id": …}` only when the same UUID appears in
`internal_chat_message_metadata_passthrough.turn_id`.
Omitting that exact duplicate reports `omitted_duplicate_turn_metadata`. Added,
changed, uncorroborated or extended item metadata requires full history.
Earlier input stays exact except for the witnessed catalog replays below.
Mismatches in the item's `metadata` use `item_metadata`.
The same comparison treats absent, null and empty-array reasoning `content` as
equivalent, matching Codex's `Option` serialization. Nonempty content remains exact.
Optional nullable message `phase`, reasoning `encrypted_content` and
function/custom-call `caller` share the completed-snapshot comparison policy.
For socket comparison only, null and omitted message/function/custom-call
`encrypted_content`, function/custom-call `namespace` and `async`, and function-call
`encrypted_function_args` also compare equally. Non-null values, including both
boolean `async` values and nonempty encrypted data, remain part of the proof.
This follows the [Codex input model](https://github.com/openai/codex/blob/340a18ed7cd0aea3bc218838d9ac1f0f30efb1ac/codex-rs/protocol/src/models.rs)
and the public [function-call](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_tool_call.py)
and [custom-call](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_custom_tool_call.py)
types. Normalization never changes the outgoing full-history input.
The comparison-only cache response ID does not
change that proof; all caller cache controls remain on the wire. Stored checkpoints
contain hashes and the response ID, not prompt/tool bodies. Streamed output
snapshots are reconciled with the shared bounded native-replay capture:
completed items supply sparse terminal output and retain completed reasoning
ciphertext. Replacing an indexed snapshot charges only the retained item, within
the existing 2 MiB and 1,024-item capture limits. Reconstructing sparse output
from indexed snapshots requires contiguous indices starting at zero; gaps,
mixed indexed/unindexed items and malformed indices need a complete terminal
snapshot instead. Interrupted or unmaterialized output cannot establish a checkpoint.
Buffered account JSON responses use the same sparse-output ordering: duplicate
indices contribute one unchanged item, while conflicting duplicates cannot
create repeated tool calls. Conflicting completed-item duplicates also
permanently disqualify streaming replay; a later valid snapshot cannot restore it.
Nonempty terminal output must agree with every completed snapshot, including
tool identity/arguments, message content and reasoning summaries. It cannot hide
conflicting duplicates or drop completed items. Completed reasoning ciphertext
keeps its precedence; terminal-only ciphertext remains when none was supplied
earlier. Unindexed items match unique IDs, or arrival positions for a complete
unindexed sequence without IDs.
Omitted replay terminal fields can use observed
state; explicit invalid IDs/output shapes and conflicting response IDs cannot
be repaired into a valid checkpoint.
After Relay's native tool lookup, the same socket can continue from the final
upstream response even though the client never received the lookup call or result.
Relay verifies the original prefix and every public output, and skips only its own
regenerated declarations with an exact schema and namespace proof. Up to 64 private
definitions carry across public turns, including tools not yet called. Loading
another member of a namespace preserves its other loaded definitions. Failed or
mixed private/public output cannot certify a reusable checkpoint. Changed or
unproven history sends the complete input. After reconnect, the same retained lane
can restore up to 64 tool definitions certified by a completed public turn, from
the current request's exact catalog and compatible namespace history. The lane
keeps hashes only and clears them when authorization changes. Full replay sends
neither the old response ID nor private lookup results. Context-free HTTP turns,
expired session waits and exhausted retained-lane capacity use isolated sockets.

#### Discovery turns on a reused socket

An approved discovery turn can continue on the same authenticated socket
without tools. Relay compares every non-tool setting and proves the public
history and completed output, skipping only its own two catalog headers and
recorded declaration slots. On this transition or with an unchanged catalog
and matching settings, an earlier public output
may lose its duplicate `metadata.turn_id` if the provider supplied both traces
and Relay verified the exact output on this socket. With the catalog unchanged,
all headers, declaration slots and positions still have to match. On removal,
unconsumed positions follow the verified public items into subsequent
tool-disabled deltas, without the headers or generated slots. An omitted
trace consumes its proof; reintroducing it requires full history. Prewarm
and private lookup requests cannot use this exception. Public items exposed by
intermediate discovery rounds qualify only after an uninterrupted chain of
approved lookup deltas, a confirmed final receipt and exact public replay.
The socket retains only positions in the proven prefix, never client-supplied
or private lookup items. A conflicting trace invalidates the witness. Full
sends and reconnects discard the old socket proof. On any full send, including
catalog reactivation on a reused socket, Relay can verify positions again
only from newly materialized key- and owner-checked native replay.
The entire public prefix must match the retained
snapshot, which records only duplicate traces from approved public SIWC
outputs. The full send still includes the complete history without the old
response ID. Only its new, publicly approved checkpoint can use those positions.
When returning to an older socket, Relay first proves the delta against that
socket alone. The same exact snapshot check can then certify public output
positions inside the newly sent suffix for a later approved checkpoint. It
cannot recertify earlier positions, cover client additions beyond the snapshot,
or substitute a response ID from another connection.
Even without a client predecessor ID, a proven public catalog delta can pass
its witnessed positions to its own completed replay snapshot. This requires
public approval, an unbroken chain through any private lookups, and an exact
digest match of the model and entire restored public input. Private items and
client additions never originate positions. This check cannot authorize a send.
Other markers and content still have to match.
The new request must omit tools or supply an empty
list, with no forced choice, parallel enablement, input declarations or
configuration updates. Relay sends only new items and always sets
[`tool_choice: "none"`](https://developers.openai.com/api/reference/resources/responses/methods/create).
When the suffix starts with a result for a proven function or custom call in
the last public output, Relay can [keep the tool prefix stable](https://developers.openai.com/api/docs/guides/prompt-caching)
on this socket. The only root declaration it can repeat is a single inert
`web_search` with optional boolean `external_web_access` and standard
`search_context_size`. It never carries location data, filters, custom
definitions or other options. Otherwise the frame uses `tools: []`. Further
disabled deltas keep the same restriction. The current parallel-call setting
is not rewritten, so a prefix match and cache reuse are not guaranteed.
`socketCatalogDisabled` marks this path. When observed on catalog removal,
`socketPreviousWebSearchDeclared` and `webSearchDeclared` report the previous
checkpoint and written frame declarations, not execution or the cause of a
cache miss. Unexpected call fragments or non-text/non-reasoning output break the stream
without replay. Re-enabling tools requires a full request with current definitions.
On the same socket, text-only turns with otherwise matching settings can retain
the approved catalog digest and at most 64 inactive definition proofs, even
when changed history requires an unmodified full text request. No history
proof survives that mismatch. A public, non-prewarm return
to the identical catalog uses the reconnect checks to rebuild matching definitions
from the current request only. The disabled turns cannot use these definitions.
No prior response ID, private lookup result or old argument is sent on return.

#### Upgrade refusals and HTTP fallback

Only `405`, `426` or `501` on the WebSocket upgrade allow a stateless HTTP/SSE
POST with complete history. The POST uses the same grant, lease and request
budget, without `previous_response_id`, and can restore the same certified
tool definitions as a reconnect. Prewarm stays on WebSocket. An upgrade
and fallback POST consume separate wire slots but only the POST is a generation.
If another send cannot fit, Relay returns the original rejection. Other upgrade
errors retain their existing semantics. An uncertain frame send, interrupted
stream, or failed/incomplete terminal is never replayed over HTTP. Diagnostics
report the actual transport, including when it changes within discovery.

#### Socket compression and measurements

SIWC offers `permessage-deflate` during the upstream upgrade. Without agreement
it sends ordinary WebSocket messages. With agreement it compresses outbound
messages from 8 KiB, retains read limits and reports actual encoded body bytes
excluding frame headers, masks and TLS. Other upstream routes keep their
existing WebSocket transport.
With diagnostics enabled, a successful SIWC frame write adds `socketFrameBytes`
after all catalog changes and history trimming. `tools` includes the top-level
value and whole `additional_tools` input items. `instructions` includes the
top-level value and other system/developer items. `input` is the remaining
array including its separators; `other` covers keys, controls and outer syntax.
The four counts sum to `jsonBytes` before compression, not `bodyBytes`.
`socketRepeatedToolsBytes` counts the nonempty top-level `tools` array only
on verified continuations with unchanged tools. This is part of `tools`, not
an additional count. It excludes `additional_tools` and tool-disabled rewrites.
These are byte counts, not token estimates or proof of provider cache use.
`socketAgeMs` measures reused connection age at planning. `socketPriorIdleMs`
measures time since the last socket was parked on the lane, even if that
socket is replaced; it does not establish that the socket stayed alive.
`websocketStreamDetail` refines an observed `close_before_terminal` or
`read_failed` with a fixed category. Buffered account wakes retain the current
dispatch's peer-close category even when collection reports `upstream_body`;
they never infer a close from a prior failure. A normal and an unspecified close are
indistinguishable. No reason text, private codes or library errors are retained.
These observations never authorize a retry.
Fresh-socket diagnostics include a bounded reset reason for session isolation,
expiry, changed authorization, peer closure, pending frames or unproven output.
`session_wait_timeout` distinguishes a busy-lane wait from
`session_capacity_exceeded`; historical `session_unavailable` remains readable.
Opt-in `sessionWaitMs` measures local lane acquisition within the request's
elapsed duration.

#### Why a full history was sent

Full-history payload diagnostics distinguish missing socket checkpoints, changed
settings, edited prior input, mismatched output and an absent new suffix.
With diagnostics enabled, the first mismatched output within the first 32 items
also reports its output-relative index and fixed field labels. Field proofs stay
bounded and volatile; item values, client-defined names and hashes are not logged.
Execution `async` and `encrypted_function_args` differences have their own fixed
labels rather than being grouped under `other`; their values are never recorded.
Unnormalized `created_by` differences likewise have a fixed label without its value.
The mismatch also classifies the completed item using fixed kind labels. Documented
execution, tool catalog, action and image-result fields have separate labels;
these labels do not make unsupported hosted tools eligible. Unknown fields retain
the strict comparison. Diagnostics report added/removed/changed counts and
whether all observed differences are null omissions/additions. For exactly one
removed extension, `singleRemovedType` gives its JSON type, not its name or value.
Truncated proofs (over 16 unknown fields) omit the type and cannot claim null-only
differences. Diagnostics never authorize continuation.
Proof selection is independent of JSON key order. Truncated comparisons count
only proven changes; an unretained field is not reported as added or removed.
Continuation comparison ignores known client-only attribution/telemetry metadata
on messages, reasoning, function/custom calls and web search, without rewriting
wire input. Omission of an entirely allowlisted metadata object reports
`socketOutputReconciled` only after the complete delta proof succeeds.
String `created_by` on supported output items follows the
[OpenAI SDK's replay conversion](https://github.com/openai/openai-node/blob/a0719fc6c835756cdf76f6c38f19a2240f0f0426/src/lib/responses/ResponseInputItems.ts).
Absent, null and empty-array reasoning content compare equally; nonempty content
remains exact. Valid top-level `client_metadata` string maps are per-request
tracing rather than model-prefix settings and remain unchanged on the wire.
The documented boolean `stream_options.include_obfuscation` changes delivery,
not the cached prefix, and is likewise preserved on the wire but excluded from
the continuation proof. Unknown stream controls and malformed values stay strict.
Tool-result records and unknown extensions remain strict, alongside text, IDs,
arguments and opaque reasoning. This follows Codex's
[continuation comparison](https://github.com/openai/codex/blob/340a18ed7cd0aea3bc218838d9ac1f0f30efb1ac/codex-rs/core/src/client.rs#L429-L520)
and [reasoning serialization](https://github.com/openai/codex/blob/340a18ed7cd0aea3bc218838d9ac1f0f30efb1ac/codex-rs/protocol/src/models.rs#L1858-L1864),
with a narrower allowlist rather than discarding the metadata object wholesale.

#### Ingress and native replay

HTTP/SSE and WebSocket clients keep their existing ingress protocols and shared
terminal/model validation. Their transport does not select HTTP upstream.
The socket replay checkpoint also follows the shared error/model guards: any
observed provider failure or rejected serving model permanently disqualifies
that response's socket from reuse, even if a later terminal claims completion.
This does not replace the original client-facing error or authorize a retry.
Client `previous_response_id` continuations use the same bounded, owner-validated
native replay as BPS before request preparation, including the client WebSocket
bridge. The executor restores saved input, completed output and new items before
proving a same-socket delta or sending full-history WebSocket input. Missing,
foreign-key or wrong-model replay is rejected before dispatch rather than dropping
context or changing accounts. The [SIWC inference contract](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
requires the public API, not ChatGPT backend endpoints; its
[preview limitations](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
distinguish stateless HTTP from same-authenticated-connection WebSocket state.
HTTP also supports provider prompt caching. Provider-reported cache hits remain
observed usage; neither transport guarantees cache hits or quota savings.
Native replay and buffered responses preserve completed reasoning ciphertext
from `response.output_item.done`, including when the terminal snapshot omits or
replaces it. The shared snapshot policy also serves protocol conversion; item
index/identity must match before opaque state can be reused. See the
[Responses item contract](https://developers.openai.com/api/reference/resources/responses/subresources/input_items/methods/list).

#### Prewarm and cache controls

The client WebSocket `generate` option enters the shared request policy as
`prompt_cache_options.prewarm`. The upstream socket maps explicit prewarm to
`generate: false`, preserving other cache controls and allowing a completed
zero-output warmup to establish a same-socket continuation checkpoint.
An ordinary generation can continue that exact prewarmed input with an empty
delta; it does not require inventing a new user item or resending the prefix.
Explicit `prewarm: false` matches the ordinary-generation default for comparison
only, while its wire value and all cache-lifetime/mode controls remain intact.
Only an explicitly requested prewarm accepts a completed zero-output response;
provider failures, missing terminals and empty ordinary generations remain errors.
JSON and SSE clients retain the provider's warmup usage and can continue using
the same owner-validated local history. Relay never prewarms ordinary turns by itself.
See [WebSocket warmup](https://developers.openai.com/api/docs/guides/websocket-mode)
and [Responses cache prewarm](https://developers.openai.com/api/docs/guides/prompt-caching).
Unsupported semantic options/tools are rejected, not stripped. Text route admission
checks SIWC controls before reserving a candidate. SIWC automatically omits a valid
client output-token cap, including caps translated from Chat Completions, Messages
and Gemini, because the SIWC preview does not support `max_output_tokens`.
There is no compatibility setting; the provider controls the actual response bound,
so a response may exceed the client's requested cap. A null output-token limit
means no client cap and is omitted without an omission diagnostic. Malformed caps
and other unsupported controls still fail validation; model and context checks
remain unchanged.
Native Codex, BPS and API-source preparation is unchanged; BPS already omits this
unsupported field as part of its transport normalization. Diagnostics mark actual omission as
`requestPreparation.siwcOutputLimitOmitted`. Continuation ownership and complete replay are validated before
dispatch. A SIWC-only incompatibility returns a local error
without generation, quota charges, or an account health penalty. SIWC compaction
uses Relay's existing text-summary bridge on the same `/v1/responses` account
route, for both compaction triggers and `/v1/responses/compact`. Relay keeps the
compatible prepared prefix, including the stable catalog when eligible, and
appends the summary instruction. `tool_choice: "none"` keeps declarations inert;
no discovery runs. Unknown `configuration_update` fields are rejected for
summaries rather than risking an override of the tool restriction. Only a
completed summary without unexpected output items
becomes a Relay-owned portable checkpoint. Subsequent turns unwrap only that
checkpoint. Native Codex compact endpoints are not used by SIWC.

Codex can also request a plain text summary on `/v1/responses`, even over a
second client socket. Relay recognizes this from the current request's
`client_metadata["x-codex-turn-metadata"]` (`request_kind: "compaction"`,
`compaction.implementation: "responses"`), not the handshake or prompt text.
After an ordinary tool turn, an empty tool list, disabled parallel calls and
a final user message allow the same tool-disabled continuation on the original
authenticated upstream socket. Relay must still verify the non-tool settings,
entire public input and completed output. Only a leading `additional_tools`
item Relay inserted itself can be skipped in this comparison. Otherwise Relay
sends the full request. The reply stays a normal message for Codex to compact,
not a Relay checkpoint.

#### SIWC history and tool discovery

For Codex requests to the local gateway with only SIWC routes configured for
the model and key, Relay omits foreign encrypted compaction checkpoints before
dispatch. HTTP, WebSocket and compact retain the rest of the supplied history,
including instructions and tool declarations; the chat is not changed.
The remaining input must be self-contained. A WebSocket delta with a foreign
checkpoint requests full input without `previous_response_id`. Other clients
and routes retain the original checkpoint or return an incompatibility.

Bare function/custom declarations move to `additional_tools` with the required
`role: "developer"`, without renaming calls or results. Existing tool-loading
history stays in place: unchanged definitions are not duplicated, and new or
changed root definitions append after history, preserving current-root precedence.
Without tool-loading history, the initial catalog still precedes the input;
legacy calls missing a declaration retain a prefix definition before replay.
Relay does not recover definitions absent from the current request.
Large SIWC catalogs (at least 24 client tools and 24 KiB of declarations) use
Relay-local discovery through the ordinary native `relay_catalog` function.
The initial request retains built-ins, a bounded eager set and a deterministic
name index. Lookups append the requested original definitions using
`additional_tools`; executable function/custom calls retain their native names,
namespaces, schemas, IDs and raw custom inputs. No BPS tool envelope, metadata,
attachment upload or endpoint is used. The helper asks for all known missing
tools for the next action in one exact-name lookup; search remains available
when names are unclear. `already_available` results tell the model to call the
tool directly, without repeating the lookup. Explicit historical declarations and
media remain in place; replayed client calls receive their definitions before
the call, and current overrides follow history. Cache options and reasoning
remain unchanged. Required, specific or allowed-tool choices, small catalogs,
reserved-name collisions and insufficient dispatch budgets keep native forwarding.
The local catalog helper must not shadow a client's historical bare `relay_catalog`
declaration or call, even if the current root catalog omits it. Those requests
keep native forwarding; a namespaced client tool with that leaf name is distinct.
Local lookups share the request budget, lease and exact authorization incarnation;
they cannot change accounts, replay executable calls, or execute client tools.
SIWC lookups also keep the originating chat's WebSocket lane. When the completed
output matches, only the lookup result and newly loaded definitions are appended.
A completed generation is eligible for continuation only after catalog validation.
Rejected output leaves a healthy socket reusable but requires full history.
Each attempt reports its own upstream connection and actual payload size.
Malformed local reads, including duplicate JSON fields, can be corrected within
eight bounded lookup rounds. Exact-name batches are all-or-nothing. A rejected
lookup returns a fixed correction and contributes one category to
`lookup.invalidReasons`; a valid search with no matches is counted separately.
Usage is recorded for each actual generation; hidden lookup usage is not free
and missing cache-write counters remain unknown. Detailed diagnostics separate
native calls before lookup consumption from client calls, identify exact/search
lookup outcomes without names or arguments, and measure local follow-up
preparation separately from time on the socket. The first pre-settlement HTTP
SSE chunk can include lifecycle events or keepalives and is not client receipt.
Native requests gain no BPS idle timeout. Streaming withholds executable calls
until validated.
The documented SIWC prohibition on Responses `tool_search` also applies to
client-executed search: this local function is not provider tool search.
Clients that replace instructions, definitions or earlier history can still
invalidate the provider prefix; this conversion does not guarantee cache hits.

#### Cache identity and limits

SIWC shares the account cache-key policy without inheriting Codex normalization:
an omitted `prompt_cache_key` is derived from the local key, model and identified
client context for HTTP/SSE and the WebSocket-to-HTTP bridge. Explicit caller
values remain untouched; absent context does not create a global cache key or
authorize continuation. This key does not guarantee a provider cache hit; on
GPT-5.6 and later it separates cache accounting rather than changing cache routing.
Cache modes, breakpoints, TTL and reasoning context stay caller/provider-owned;
Relay does not force a paid longer TTL, change reasoning effort or drop history.
For stateless Responses, replay complete output including compatible encrypted
reasoning; current OpenAI APIs return it by default with `store=false`.
The [OpenAI migration contract](../../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations)
owns model-specific parameter, append-only configuration and cache-accounting
requirements. GPT-6.2 prefix edits or changes of model/end-user/organization can
discard reasoning independently of reported cache hits. Local history comparison
does not establish provider reasoning reuse. Outstanding checks are in the
[roadmap](../roadmaps/DESKTOP.md#model-provider-and-harness-compatibility).

#### Transport handoff and rejection handling

Client WebSockets use the shared request executor, which opens SIWC upstream
WebSockets and preserves the client's lane identity. An initial SIWC/BPS handoff retains the selected account and its
unstarted reservation; changing transport does not select a second pool member
or advance rotation twice. The HTTP executor rechecks compatibility and identity,
and normal dispatch fences still enforce live scope and membership.
A structured `subscription_sharing_usage_limit_exceeded` rejection before generation
uses the existing cooldown and bounded pool fallback, for HTTP 429 and an early
SSE failure alike. Diagnostic prose, native Codex quota codes, and bare HTTP 429
do not authorize SIWC replay. Known SIWC discriminators take precedence over
message text; unknown SIWC codes retain status-based handling. Explicit invalid
or unknown discriminator fields fence fallback fields and error envelopes;
duplicate JSON keys cannot establish SIWC replay permission. Selection still
respects configured membership, model/key
scope and continuation ownership; Relay never injects another billing route.
Other SIWC failures remain terminal. Any generation evidence or uncertain
execution forbids replay, even when the terminal error reports exhausted quota.
The rejection does not establish a whole-plan balance or a reset timestamp.
At EOF before any SSE frame, bootstrap preserves a recognized JSON error body
up to 64 KiB, including its actual HTTP status, code and safe parameter. Other
early EOF diagnostics retain only content-type/body-shape classes and byte
counts, never body snippets. This observation does not establish safe replay.
Reference: https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery
The structured `subscription_sharing_user_not_eligible` refusal has its own
diagnostic category. It ends the request without credential repair, account
cooldown, health penalty or automatic account switching; it does not revoke a login.
Runtime projections retain a quota/rate wait as `quotaWait`, rather than
collapsing it into unavailable. Account cards show the waiting state even when
SIWC does not provide counters; this does not create a zero quota measurement.
Configuration/auth failures and transient provider outages remain distinct.
Codex quota endpoints/headers, Agent Identity and direct native-profile writes
are not SIWC capabilities. Plan
limits are not a new independent allowance; absent quota evidence stays unknown.
Missing SIWC quota counters are displayed as not provided, not as a queued check.
Keep optional plaintext plan/expiry claims only from a verified ID token; neither
their presence nor quota counters are promised by the public SIWC token contract.
Encrypted access-token metadata stays opaque. Do not substitute Codex quota
endpoints or infer a plan from model access, scopes, email or another connection.
Reference: https://developers.openai.com/siwc/token-sharing-open-source/token-reference
Live provider acceptance remains separate from automated local checks.
Contract: https://developers.openai.com/siwc/token-sharing-open-source/sign-in
and its token, models-and-inference, preview-limitations and recovery references.

### Account bundles and linked authorizations

Desktop persists a local `cardId` (random UUID) and a separate device profile
key for each card in the gateway inventory. The local snapshot uses `routeGroupId`
for this UUID even for a single connection. Account commands still target the
specific connection ID. Attaching a method keeps the initiating card; switching
or reordering methods does not change it. Detaching a method gives it a new
card while the selected connection retains the original, even if now alone.
These bindings are committed with inventory and route changes. They do not
authorize linking, enter OAuth or provider requests, or travel in bundles.

Zenith account bundles preserve all three OAuth client kinds. Bundles without
proxy data remain v1. Opt-in v2 exports carry only selected effective proxies
in a file-local table. Preview shows origins without userinfo; for a bound row
network checks wait for import confirmation. Desktop explicitly declines file
proxies unless the user opts in for new accounts. Re-import keeps the saved
connection's route and purchase cost. Quota probes for new imports use the same
approved route as identity lookup; missing saved routing credentials do not
authorize fallback to a different route.

CLIProxyAPI exports carry one Codex connection per file and include its `proxy_url`
only by opt-in. Imports of standalone Codex records accept that field for HTTP(S)
proxies with a port and use the same route confirmation. `last_refresh` reflects
the access token's issuance claim when plausible; file creation time is not a
refresh, and without that claim the field is omitted.

When proxy transfer is enabled, a Zenith bundle can include a redacted hint
from the connection's last sign-in in a Relay proxy window or the exported
proxy's last check. Country describes a proxy check, not the OAuth location.
The sign-in dialog shows imported hints for that connection; they never select
a route. A successful local sign-in replaces the hint.

#### Export selection and contents

Desktop preselects all available connections on the chosen cards. By default
the native export commands require password-protected Zenith `.json.age` or
proxy `.txt.age` downloads. Proxy files are decrypted and validated natively,
without returning credentials to the renderer. Only an explicit opt-out in
**Settings → Pool data** permits quick JSON/TXT, clipboard export and third-party
formats. **Options** then opens the same selection for editing. This policy
does not change account moves, credential reveal or diagnostic exports.
Inventory updates do not select new connections.
Selection is by saved connection ID, including distinct connections of
the same kind. Exports keep each method's own credentials. With **Include notes**
enabled, they read shared notes from the group's notes owner. Zenith uses
file-local positions to group the exported methods and mark the selected one.
The export count reports cards, not the number of credentials. For identity
checks, the original sign-in email can come from the ID token's top-level
or profile claim and must still match the saved identity hash.
The hint narrows optional pool admission. Desktop's **Import and link** requires
the preferred method and the manual identity checks for every pair in the group.
On retry or reopening the bundle, confirmation names already saved items
separately from new imports. Each must match a unique saved grant on one card;
an existing linked group must be included in full. Extending a card preserves its
ID, selection and notes owner. A retry can finish the original selection when
only new, unpooled methods were saved in that session. The file alone cannot
link methods, merge existing cards or override a route. Unmatched methods stay separate.
Import can fill empty notes only for a matching saved grant. Automatic proxy
assignment uses the confirmation's newly created accounts.

SIWC exports retain
the issued client ID, subject, issuer, host ID, scopes and refresh timing alongside
the tokens; Codex-only and unqualified third-party formats reject SIWC rather
than substituting the bootstrap client. Import detects the kind and checks
registration consistency. File metadata is not proof of authorization: every
SIWC import requires a fresh sign-in before token use, refresh, model
discovery or pool admission. Reauthorization reuses the issued client with this
installation's distinct host ID and verifies the selected subject. Import cannot
overwrite an existing SIWC connection; deleting an unactivated import does not
revoke the source host's grant. This conservative Relay policy prevents copied
rotating grants from becoming two active sessions; it is not a provider ban on
sharing a client registration. Host/client contract:
https://developers.openai.com/siwc/token-sharing-open-source

#### Ownership after a move

**Account move** transfers ownership of whole cards, not files. See the
[local account move contract](CONNECTION_TRANSFERS.md#local-account-move)
for Windows and localhost requirements, reservation rules and recovery
after a lost reply. A successful move does not confer pool membership.

#### Linking and grouping

Credential authorities remain separate even for the same principal. Local account
cards can explicitly associate Codex, SIWC and Excel/BPS connections.
The issuing OAuth client kind is persisted in account metadata and backfilled from
available credentials. Losing credentials preserves the connection label and
historical economics. Older records without either source remain unknown instead
of being attributed to Codex; their historical totals remain available.
The client badge selects the route in both Accounts and Rotation; only that
connection joins the pool. Selecting another method first reuses its grouped
connection or a single eligible saved connection. Rust validates identity and
rejects ambiguous saved matches; OAuth starts only when no eligible match exists.
An already linked healthy connection can be selected when the previous connection
has lost its credentials. Attaching a new connection still requires identity
validation against the existing grants.
After OAuth completion, association finishes before the renderer refreshes the
account snapshot. A failed association retains the saved credentials, closes the
completed sign-in and reports the error. A retry can reuse a compatible saved
connection. Association does not copy tokens, infer entitlement,
combine quota ledgers or automatically match accounts by editable login notes.
Saved connections must match on issuer, workspace and user; SIWC also requires
the protected original login. A pairwise subject is not a workspace user ID.

In Desktop, a SIWC card may lack shared IDs. An Excel/BPS or Codex
OAuth sign-in started from that card can explicitly attach the returned standalone
connection and inherit that card's dedicated proxy or direct override. If SIWC
already has one linked native method, the other native method must match it on
workspace and user, and both must pass the verified-login checks against SIWC.
The host binds the completion to the requested action, local IDs and grant
versions for one use within 60 seconds. A quota
sign-in cannot authorize a method switch or vice versa. Original emails must be
verified and match, issuers must be valid, the native workspace and user
must be present, and any conflicting ID blocks the link. Quota sign-in keeps SIWC
selected. This links local methods, not their workspace identities: it
cannot authorize saved matches, group merges or transfers. After a failed
attempt without shared IDs, sign in again from the original card.

##### Hosted identity checks

Automatic grouping on Hosted requires an unambiguous match of the issuer,
workspace and user from completed sign-ins. Imported hints cannot authorize it.
Association checks every existing connection, so SIWC cannot bridge mismatched
Codex/BPS workspaces or principals.

##### Selecting a method and keeping history

The user must select the intended workspace during authorization. Explicit method
selection can join an existing group when every saved grant's protected identity
is compatible, including older SIWC registrations of the same account. All grants
remain saved; an authenticated grant is preferred over a registration requiring
sign-in. Native workspace/principal checks apply to every member, so SIWC cannot
bridge incompatible native connections. Connections are not grouped merely by
editable email or display label. Each route keeps its models, quota,
authorization and renewal. Common login notes reference one retained credential
record; other saved notes are not erased. Pool policy, weight and concurrency
follow the selected connection. A switch fences dispatch and rejects while any
affected route has active requests; continuation identifiers are never rewritten.
Repeat sign-in keeps the local account ID when the issuing client, workspace and
provider user match, or when the same SIWC registration and subject match.
Changing the provider email does not move usage history to a new account.
Before linking a different method, renew the original sign-in if its email is stale.
Group membership and selected route are saved atomically with account records.
Explicit account selectors in automations follow the selected route in the same
transaction, without moving wake history or reset-credit fingerprints. A switch
rejects an enabled automation whose explicit model is unsupported or excluded by
the destination; edit or disable that automation first. Runtime rollback restores
task targets while preserving newer wake history.
Refreshing an inactive connection persists its own metadata without rebuilding
the active gateway or publishing another dispatch candidate.
The existing detach command retains credentials outside the pool; each card
resumes its own saved notes, without copying or overwriting credentials. It is
not exposed by the current account-card UI.
Shared notes remain with their original owner; the other card may need its login
notes entered again. Account-card deletion includes all grouped connections.
Export includes only the selected sign-in methods and keeps each method's own
tokens. Login-note fields use the account's saved shared notes. Exported
registrations remain separate; local card associations must be re-established
after import.

#### Plan and quota sources

Account and pool cards show the plan separately from the issuing-client badge:
Codex, SIWC or BPS. If the issuing client is still missing after backfill,
the [Desktop selector](../../desktop/frontend/src/features/relay/components/accounts/AccountRouteSelector.tsx)
shows **Unknown**, not Codex. The plan is not evidence of the issuing client.
Cards, plan search, filters, groups and account pickers use the selected
connection's plan, or the newest known plan from a usable linked Codex/BPS
connection when it is missing. The sign-in filter still uses the selected method.
When SIWC omits quota windows, explicitly grouped Codex/BPS observations fill
the existing quota meters. During a confirmed SIWC quota wait, Desktop and Hosted
keep the linked readings and reset times on the meters. The status distinguishes
the SIWC retry time from a confirmed shared Excel limit and names the exhausted
five-hour or weekly window when known. A retry time is not a quota reset.
Spend controls and routing remain unchanged. Linked Excel/Codex readers supply
quota observations, ranking references and available reset credits only; they
do not move generation to the reader or trigger an automatic fallback
generation. A standalone SIWC card with neither its own counters nor a usable
linked reader shows `—` for unknown quota.
If quota counters are missing, including during a SIWC request limit, the card
offers an Excel or Codex sign-in for quota or reauthentication of a linked
reader that needs it. Quota exhaustion alone does not require reauthentication.
A quota-only link keeps SIWC selected without moving pool membership or
retargeting automations.
Stored SIWC metadata remains unchanged. While SIWC has no own quota evidence,
fresh quota from a usable linked BPS connection takes precedence over Codex.
Positive primary/secondary observations rank SIWC in automatic rotation.
The ranking reference expires at the oldest window's freshness bound, the
first relevant reset, subscription expiry or access-only token expiry. Failed
reads, recovery, unavailable credentials and reauthentication exclude a source.
Without a scheduler snapshot, automatic pool-card ordering uses the same linked
display observation when fresh; live scheduler ranks and resource evidence remain
authoritative. Reference observations never transfer provider credits or access.
Association does not verify SIWC's workspace or equivalent client allowances.
SIWC cards can show reset credits from a usable, explicitly linked Codex/BPS
connection, independently of that connection's quota windows. The newest known
count wins, including zero. The reset action tooltip identifies the native
connection. Confirmation shows one question and Yes/No buttons; Yes becomes
available after three seconds and requires an explicit click. Redemption and
verification use the native connection's account ID and existing fences
without changing the selected SIWC route or copying counters into its record.
SIWC app limits remain separate. Native reset HTTP rejects SIWC credentials
before constructing a request; a standalone SIWC grant does not provide reset
credit availability or direct redemption support.
A missing subscription date can display a linked Codex/BPS date for the same displayed plan,
with its source in the tooltip; it never changes the saved subscription or access.
Each OAuth connection displays only its own token expiry, including Codex and SIWC.

##### Card refresh and freshness

Card refresh prepares the selected grant separately from linked quota reads,
using the same token authority as dispatch. Desktop explicitly requests models
even with a saved catalog. A skipped quota read is not a successful observation.
Only confirmed authorization loss calls for sign-in; a renewable access-token
deadline or a transport failure alone is not that confirmation.
Both clients show renewal only for a matching generation admitted by the token
authority. A quota or model read alone is not a renewal. This progress is
transient and never changes stored authorization or routing.
Desktop and Hosted share the card frame, section order, value strip and
per-card refresh state. Concurrent reads of different cards settle independently.
SIWC without its own counters or a reported limit has no quota-polling status.
Legacy quota-polling failures do not color its route indicator; linked-reader
failures remain visible on the reference meters. Own model, authorization,
runtime failures and explicit quota evidence keep their existing precedence.
Display plan and quota sources are chosen independently;
quota recency uses the oldest displayed window observation. Windows are not added
or mixed. Own SIWC zero quota, reported limits and
reauthentication remain authoritative. Desktop projects which linked native
connections can supply stored metadata, using the same connection gate for
plan and quota references. Recovery, missing credentials, expired access-only
tokens and authorization failures exclude donors. Quota ranking, per-window caps and
historical display apply their own evidence rules.
Source and observation time are available on hover and keyboard focus, and in
accessible labels. The card indicator shows “Waiting for quota” when the selected
route is waiting on linked BPS. Authorization errors, disabled and recovery
states keep priority.
Reference data is marked stale
after 20 minutes (the core default observation bound), or earlier at a reported
reset/subscription expiry, failed/stale refresh, or missing/future timestamp.
Neither displayed references nor ranking hints grant execution capacity. Stale values retain
their warning and historical-data tooltip; local timers do not poll providers. Manual quota
refresh checks the saved Codex/BPS authorization through its own quota read and
existing renewal flow. It tries another linked reader when the first returns no
usable quota. An expired access-only reader can surface its own sign-in action
without switching SIWC or using its token. Desktop Connections bulk refresh
deduplicates inventory readers. Pool passes explicit member IDs; the command
rejects changed selections and only consults linked readers for those members.
An empty selection never means the full inventory. Group traffic activates linked readers through the refresh
owner's connection-group index without scanning inventory or waiting for a poll.
Linking or detaching methods updates that index without invalidating unrelated reads.

##### Ranking by a linked observation

On Desktop an unselected Excel/BPS connection outside the pool monitors quota
only while its selected pool member can be monitored. It does not poll models.
The normal interval is 15 minutes idle or 10 minutes after activity. New group
traffic requests a background check when the last read is at least five minutes
old. Active quota jobs, including linked readers, use a one-minute interval for
positive remainders below 25%, with the usual periodic spread of up to 30 seconds.
Idle Excel readers use five minutes only for the last positive 1%, a configured
member cap or a matching weekly threshold.
An earlier reset check still wins. Startup uses the remaining interval from the
oldest observed remainder and spreads missing or stale reads over 30 seconds.
Consecutive failed background checks wait 5, 15, 30, then 60 minutes until success.
Manual checks may bypass this additional delay, never Retry-After. Scheduling
does not renew evidence, infer consumption from traffic or extend quota validity.

Reference refreshes update ranking and availability without changing the
selected route or rebuilding the gateway. A fresh zero in an ordinary BPS window
or a fresh explicit BPS limit defers SIWC while the evidence is valid. The expiry
or reset of that evidence is a recheck deadline, not proof of restored quota.
A Codex zero only affects ranking. Own quota, auth, cooldowns, model access and
opaque continuation ownership remain authoritative. Linked evidence never copies
credentials, balances or reset credits. A confirmed SIWC quota refusal brings
forward existing automatic quota checks for linked readers only. It does not
poll SIWC, duplicate an in-flight read, or bypass backoff or Retry-After.
Desktop and Hosted use the same Core projection for linked limits and ranking.
Only the reader selected for ranking can supply a missing subscription deadline
for spending priority. Known plans must agree after normalization (for example,
`chatgpt_plus` and `plus`); a free, expired or forbidden subscription cannot
inherit a deadline. Priority ends before the quota reference expires, even
when the reader's own metadata stays valid longer.

#### Switching the selected connection

The route selector contains only the three clients. Missing connections start
their sign-in flow directly, without a connection-confirmation dialog. Existing
connections switch directly. The account-card menu has no connection-management
entry or dialog. Association still follows completed, validated route sign-in.
Route sign-in notes read and save the original card's existing note owner,
separately from the OAuth reauthentication target. This does not reuse another
client's grant or copy notes into an unverified account. Ordinary new-account
sign-in uses its independent encrypted draft.
On Windows, macOS and Linux, ordinary selection of an unconnected Codex or
Excel/BPS route requests the existing protected automatic-login driver. The
route selector has no right-click sign-in shortcut.
The native command scopes pending attempts by source card independently of
automatic login and the reauthentication target. Manual SIWC and new quota
readers also use the card's route. A new method inherits a dedicated proxy or
explicit direct override only after checking the protected principal and
workspace against all linked grants, before initial account probes. If SIWC
omits shared IDs, the same scoped checks used for a fresh card login apply
before copying the private route. When adding a third method, the existing
native grant and the incoming one must also agree on workspace and user.
Without that proof the attempt stops before publication with
`card_identity_unconfirmed`. Choosing a proxy cannot establish identity.
Inheriting the common route never pins today's common URL.
An explicit sign-in proxy takes precedence for a new connection. Finding an
already saved method while adding a route preserves its own network settings.
Missing email/password falls back to manual route sign-in. The sign-in dialog omits the
automatic-login description and retains its manual continuation action. SIWC
uses manual sign-in. Source removal/recovery stops automation
before another form fill.
Refresh, reauthentication, import, export, and transfer preserve the issuing
client. Legacy credentials without a client hint remain Codex; captured BPS
headers do not establish an OAuth client.
The connection determines the transport; there is no global BPS switch.
Legacy global flags are ignored on read and omitted from settings and runtime
snapshots. Per-account BPS facts remain credential-derived.

### Native Codex access

Native Codex connections support direct account switching, explicitly linked
SIWC plan/quota display, and explicit Desktop pool membership, image-only by default.
An account-card or pool-picker membership action persists `imagePoolEnabled`;
sign-in and import cannot grant this opt-in to a new connection.
Live routing edits cannot enable the account without this opt-in.
Reauthentication preserves existing explicit consent. Startup strips legacy
Codex membership without consent, while retaining saved credentials and notes.
Desktop sets the core host restriction `native_codex_images_only` unless the
persisted `codexTextModelsEnabled` opt-in is true (missing/legacy values default
to false). Without it, native executors publish only the image model and reject
every text dispatch, including after catalog refresh or model-policy edits.
In Computer mode, **Settings → Application → Text models through Codex sign-in** enables the opt-in
only after an explicit risk dialog and a red confirmation button's 10-second
delay. Cancelling or reopening does not grant consent; reopening resets the
delay. Disabling needs no dialog. IPC requires the expected current value and
explicit risk acceptance when enabling. The setup guard, dispatch fences and
existing runtime-rebuild/rollback transaction publish the change; no accounts
are enrolled, removed or reauthenticated, and image access and degraded-route
blocking remain unchanged. The opt-in applies to existing and future explicitly
added Codex members, not SIWC, BPS or API-source routes. Shared core defaults are
unchanged. Eligible text turns use the native Codex Responses endpoint with the
selected account's effective proxy. This is experimental Relay behavior, not an
OpenAI support guarantee.
The [official Codex sign-in guide](https://github.com/openai/codex#using-codex-with-your-chatgpt-plan)
describes ChatGPT sign-in for Codex and separate API-key setup; it does not
establish third-party pool support or a specific model-substitution policy.
Leaving the pool, restoring from trash, or switching routes clears image consent.
Selecting Codex removes the group's pool membership and routing policy;
it can then be added explicitly, with text subject to this separate opt-in.
Enabled account-targeted automations must be edited or disabled first.
SIWC and BPS are pool-only and have no direct-launch button. They do not write
native Codex authentication. Plan names, including Free, do not block sign-in,
import, pool membership, discovery, or dispatch. BPS execution still requires
fresh provider access evidence; a plan name alone does not prove access.
Plan metadata updates invalidate cached access without disabling the account.

Client-login observations use only an unambiguous loopback CDP endpoint. Each
snapshot exchange has one connect/send/reply deadline; control frames and
unrelated responses do not renew it. Observations affect warnings and direct
launch, never saved credentials or pool admission.
CDP discovery bypasses system proxies and does not follow HTTP redirects.
Managed ChatGPT catalog reads also reach the local gateway directly, without
system proxies or HTTP redirects; provider proxy routing is unchanged.

### Model discovery and route evidence

Discovery keeps model inventory and executable-route evidence separate. Names,
`/models` rows, groups and reference entries describe inventory; endpoint access
requires its own evidence. Refresh reads metadata rather than generating answers.
Endpoint declarations retain their origin; address/key changes invalidate evidence.

Catalog rows require a nonempty string identity: `id` in the
[OpenAI](https://github.com/openai/openai-python/blob/main/src/openai/types/model.py)
and [Anthropic](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/model_info.py)
model types, or `name` in the
[Gemini Model](https://github.com/googleapis/googleapis/blob/master/google/ai/generativelanguage/v1beta/model.proto)
resource. Existing compatible `id`/`name` aliases remain supported. An invalid row
rejects that binding's catalog rather than producing a partial or empty inventory.
A genuine empty list remains a successful read; well-formed Gemini models without
`generateContent` support remain outside its generation inventory. Failed refreshes
retain stored models, bindings, prices and capability evidence.

#### Catalog pagination and refresh

Source discovery collects all pages of each binding before accepting its
inventory, prices or endpoint evidence. Messages uses `last_id`/`has_more` and
`after_id`, including the [official SDK's optional-flag fallback](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/pagination.py).
Gemini Models, also used by the Interactions catalog, follows `nextPageToken`
through `pageToken` under the [Models list contract](https://ai.google.dev/api/models#method:-models.list).
Its empty protobuf list may omit `models`; an error object is not an empty list.
All pages share a 4 MiB body budget, 8,192 raw rows (including overlap and filtered
models) and a 30-second deadline per binding, with at most 128 pages and 8 KiB
per cursor. Repeated cursors and unsupported pagination
contracts reject the affected read instead of publishing truncated evidence.
Credentials, protocol headers and the configured origin remain unchanged;
cursors are encoded query values, never redirect URLs. Retry-After from later
pages remains part of the refresh result.

Mixed-source refreshes apply complete binding observations independently. An unread
scope retains only its previously known inventory and catalog evidence; a failed
empty binding stays retryable without inheriting another binding's models.
A successful read of the same upstream protocol supersedes stale alias inventory.
Prices survive only for wholly unread models, not as a fallback for missing or
conflicting fresh prices on overlapping models. Previously known route features
and limits survive absent fields on unread scopes; explicit fresh fields and
complete scope reads replace their own prior evidence. Operator exclusions remain
authoritative. Creation, import, and refresh apply the same catalog updates and
record partial results with a redacted protocol/HTTP error. A partial read warns
on the affected protocol in Connections and Pool, without adding a source-wide
failure or a payment block. Actual runtime blocks retain priority. An import
with no successful read leaves the saved source unchanged. Monitoring retries an
incomplete refresh; a later valid empty scope clears its old observations.
Model-only legacy getters use the same inventory retention without granting routes.
Root-to-`/v1` resolution rechecks earlier reads at the canonical path using their
remaining read-time budgets; a partial result cannot relocate the source or
combine evidence from different API roots.

The renderer preserves Rust's resolved routes, including empty model lists.
Only an unresolved sole legacy native binding may inherit the source catalog.
Invalid adapters, duplicate routes, unavailable model references, and cache TTLs
on non-Messages routes cannot become native-launch or pricing capabilities.

#### Reference metadata and endpoint evidence

Reference metadata supplies model identity, limits, modalities, tools, reasoning,
service tiers, and native-protocol policy. Declared, confirmed, unsupported, and
unknown evidence stay distinct. Missing limits/capabilities remain unknown;
participant metadata does not become universal model truth.

The selected endpoint's generation controls use one typed projection in runtime
preparation and client catalogs. Function-tool, tool-choice, structured-output,
streaming, reasoning and interleaved-system flags match the merged feature map.
An explicit deny from either the reference or endpoint remains authoritative;
declared/confirmed feature evidence may fill unknowns only for that exact route.
Disabling function tools also excludes parallel calls. An evidenced effort list
can establish route-local reasoning support, but does not invent a default effort
or resolve a disjoint reference/route list by choosing a weaker level. The shared
reference and protocol-specific media contract are unchanged.

Pool catalog routes aggregate endpoint evidence only within the same model,
client API and upstream API. Each eligible member contributes its own reference/
endpoint projection; available alternatives union features and valid effort sets.
A feature is unsupported only when every eligible alternative excludes it;
unknown alternatives remain distinct from positive evidence. Disabled, draining,
out-of-pool, credential-unavailable and model-excluded members cannot revive a
capability. Empty resolved effort intersections do not fall back to reference
levels. These snapshot-local observations do not change model-wide metadata or
grant a physical route, and only the projected fields enter client catalogs.

Each projected protocol route carries the most restrictive known token ceilings
among its eligible alternatives. Limits stay scoped by model, client API and
upstream API; missing values remain unknown. They do not replace Model Rules'
reference limits or grant a route. OpenCode constrains its selected SDK group's
context/input/output with these ceilings while preserving smaller custom windows.
Sparse renderer catalog merges retain the same route tuple and existing known
ceilings, filling missing numeric fields without mutating the source summaries.

#### Client catalogs and route limits

OpenCode's initial pool connection and catalog refresh use a fresh streaming
view of the endpoint observations: explicitly non-streaming alternatives are
removed before aggregating features, efforts or numeric limits. General inventory
and pool policy fields remain unchanged. Pooled profiles fill unknown generation
controls from the selected SDK client's resolved alternatives; reference denials
remain authoritative. Explicit effort lists honor the raw saved policy captured
with the same snapshot, even when Model Rules has no reference enum. Empty or
disjoint effort sets stay empty and do not create a default. Both snapshot modes
perform their projection within the bounded worker. Direct connections use one
source snapshot for native SDK bindings and endpoint capabilities. A non-streaming
preferred binding cannot hide a usable alternative; the selected endpoint supplies
the model configuration. A new connection with no compatible streaming model fails
before replacing the client configuration; refresh can remove stale managed rows.

The live Codex catalog uses the requesting key's Responses routes that do not
explicitly exclude streaming, because
[Codex requests streaming Responses](https://github.com/openai/codex/blob/4980f9585a0a2dea0cdc4bb0cee4e631b75fcf5c/codex-rs/core/src/client.rs#L1166-L1172).
Models without such routes are omitted from its picker, not generic inventory.
That same route set supplies API context bounds, efforts, service tiers, and
image/parallel-call restrictions. A feature is removed only when every remaining
alternative explicitly excludes it. This projection preserves other modalities
and native-card ownership; endpoint claims cannot grant image or parallel support
absent from the existing reference/native projection. Managed reasoning-placeholder
normalization resolves the key's model prefix and uses the request's streaming mode
before checking whether the applicable routes expose effort controls.

#### Display groups and account identity

Desktop model rules can group a public ID for display without changing the
source's protocol group, upstream ID, pricing or access. An API source can
override the shared API profile as a whole. Removing its override restores
inheritance. A reference is an exact catalog ID, not a routing alias. For an
unknown variant the editor can suggest one unambiguous base release from
catalog IDs, canonical IDs or aliases. Only a saved choice takes effect. The
actual model and endpoint retain their exclusions and tighter token limits.
Subscription rules can only narrow capabilities, by connection method.
Manual reasoning tokens require a catalog budget control and a bridge to
Messages or Gemini GenerateContent, excluding the official DeepSeek endpoint.
Use the intersection of model, reference and route limits. The configured
value is a default for translated requests without explicit reasoning, not
a mapping from effort levels. A published default is only a hint, not an
override. A selected `deepseek/` catalog reference on
Messages excludes hosted web search without a separate user setting. This
and existing search exclusions remove only optional, unconfigured search
declarations for that attempt; a forced choice, search
history or provider-specific options require a compatible route instead.

For subscription context, use the current owning account card for the exact
model. SIWC and Excel/BPS may use a listed, API-visible bundled Codex window
as a labelled client estimate when no usable account window is available.
This is not evidence of a plan entitlement. Neither an API-only route nor a
missing native Codex card uses that estimate. Mixed routes use the smallest
known account windows and may be capped by a streaming API route; an API
maximum cannot supply an absent account window.

The Codex picker uses the owning native card's title, then a listed SIWC
title for that exact eligible route, then the reference or generated name.
SIWC titles do not supply native transport metadata. For unqualified numbered
GPT IDs, Relay expands exact slug or prefix-free titles (for example,
`GPT-6.3-Astra` or `6.3 Astra` to `GPT-6.3 Astra`). Codex controls compact
labels. Other names, model IDs and aliases stay intact. Published changes to
model rules, account model lists or reference metadata refresh attached catalogs.

#### Reasoning choices and diagnostics

Model Rules lists the provider's fixed efforts. The Codex picker reads `ultra`
and `persistent` independently from `supported_reasoning_levels[].effort`
on the exact native or listed SIWC account card before reference projection.
When that card omits the effort list, Desktop can use the installed Codex
card for the exact ID. An explicit account list, even an empty one, takes
precedence. Unlike Ultra, Persistent always requires a current matching
account card. Neither the model name nor `multi_agent_version` grants a mode.
Picker and turn admission require a single eligible streaming route with tools
and an allowed Max. Admission checks the current card for that route, not the
union of modes in the picker. Ultra uses Max unless the card sets
`multi_agent_reasoning_effort` (for example, XHigh on GPT-6.2 Astra). The
override must also be allowed and routable. Persistent has no fixed effort. A Codex
Persistent turn requires its per-turn marker, disabled fixed effort and clock
namespace. Native requests keep these controls; SIWC translates them to
[persistent reasoning](https://developers.openai.com/api/docs/guides/persistent-reasoning)
with a 24-hour deadline and hosted clock, keeping the client functions.
An explicit pre-execution `Unsupported tool type: clock` rejection of that
translation suppresses Persistent for ten minutes on that SIWC account and
model, including after catalog refresh. It never downgrades the turn, changes
Max or Ultra, or disables a different account. The evidence is memory-only
and scoped to the account's authorization and subscription context.

Direct Codex API profiles use the exact Responses endpoint's controls, effort
intersection, numeric ceilings and service-tier restrictions. They exclude explicit
streaming denials and retain independently declared non-image modalities. Desktop
uses the same in-memory catalog for direct API limits and `relay_context_limits`
from the pool response. Its context policy preserves route ceilings and does not
invent a missing native window. The pool response and the managed file each have
a 4 MiB limit; the managed file omits the transfer metadata.

An authoritative successful empty catalog refresh removes stale rows from the
Relay-owned managed catalog using its normal binding, ownership and atomic-write
checks. Malformed or failed reads preserve the previous catalog. Initial attachment
still requires compatible models; empty refreshes leave profile authentication,
configuration and recovery snapshots intact, and a later valid catalog can recover.

Within the same provider/model scope, a declared effort enum takes precedence
over individual positive effort flags. Nested reasoning and option enums survive
source enrichment and cache reloads; a scalar effort is not a complete enum.
Partial flags remain a fallback when no enum is published. Primary explicit
enums, supported defaults, unsupported evidence, route restrictions and operator
policy are preserved; levels are neither hardcoded by model name nor borrowed
from another host.

Model Rules exposes read-only reasoning diagnostics even when a non-image
model has no effort selector. The existing snapshot supplies the reference
source/model, support flag, control method, reference/runtime levels and pool
policy projection. Unknown evidence, explicit unsupported evidence, non-effort
controls and an empty policy remain distinct. A reference/runtime discrepancy
does not invent a cause or establish provider acceptance. Opening diagnostics
does not probe, refresh discovery or modify model settings; an open dialog
follows updated snapshots. Missing fields remain distinct from empty lists.

#### Endpoint limits and conflicts

Validated source `/models` token limits are endpoint-local restrictions, not
canonical model metadata. `contextWindow`/`context_window`/`context_length`,
`maxInputTokens`/`max_input_tokens`/`inputTokenLimit`, and
`maxOutputTokens`/`max_output_tokens`/`outputTokenLimit` accept positive integers;
conflicting aliases and inconsistent limits stay unknown. Gemini's separate
[input/output limits](https://ai.google.dev/api/models#Model) do not imply a
combined context window; OpenRouter's
[context field](https://openrouter.ai/docs/guides/overview/models) is distinct
from a generation default. On the exact Anthropic API only,
[ModelInfo](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/model_info.py)
defines `max_tokens` as an output ceiling and `lifecycle=retired` as unavailable.
Messages retains the declared image, structured output, thinking and effort
flags. A server tool flag does not prove client tool support. Gemini's `thinking`
flag applies to Generate Content, not an inferred effort menu or Interactions.
These restrictions may narrow a known reference
maximum or fill an unknown one, never enlarge it or grant an endpoint/feature.
Fresh complete discovery replaces old restrictions; address/key invalidation
also removes them. Admission and adapter preparation reject excessive explicit
output limits without clipping requests. API Codex cards use the most restrictive
known limits among the key's available routes; native account cards retain their
own context policy. Input token counts are not guessed from character counts.

Disjoint nonempty source/reference reasoning effort lists are a metadata conflict,
not evidence that reasoning is disabled. No effort is advertised or substituted;
explicit effort controls (including `none`) fail with `adapter_metadata_conflict`
before execution, while an otherwise compatible request without an effort keeps
provider defaults. Explicit unsupported evidence still denies reasoning. This
stage does not ingest participant reasoning/tool capability flags.

#### Endpoint selection

Explicit endpoint configuration and the source's per-model endpoint catalog
take priority over manufacturer defaults. Exact protocol-specific roots such as
[Google's OpenAI-compatible root](https://aistudio.google.com/docs/openai) and
[DeepSeek's Anthropic-compatible root](https://api-docs.deepseek.com/guides/anthropic_api/)
pin the configured protocol for both discovery and dispatch. Discovery ignores
stored bindings for other protocols at a pinned endpoint. Prefer native
forwarding when it supports the request; do not probe with generation. Hosted
tools and their options stay native; a protocol declaration grants no hosted tool.
Discovery recognizes exact catalog paths such as `/responses` and
`/chat/completions` in `supported_endpoints`, and OpenRouter's
`/api/v1/responses`, `/api/v1/chat/completions` and `/api/v1/messages`.
These describe the model, not additional permissions for the credential.
An explicit Interactions path declares that protocol independently of Gemini
Generate Content. Earlier explicit fields and Gemini generation-method
declarations retain precedence. Unrecognized paths grant no protocol.
The configured API origin/prefix remains unchanged. Contract:
[OpenRouter model endpoints](https://openrouter.ai/docs/guides/overview/models#endpoints).
Exact negative evidence and an endpoint pin remain authoritative.
Desktop source editors can fix the upstream protocol for a reference publisher
(`other` covers unresolved publishers). The rule follows new catalog models and
survives refresh; clearing it restores automatic selection. A conflicting pin or
per-model endpoint declaration leaves that model unrouted on this source rather
than silently substituting a protocol. A choice does not confirm generation.
Retained endpoint and feature exclusions win over later positive observations, including
after reload. Complete discovery replaces Catalog-origin evidence only; manual
exclusions remain until removed or the source identity is invalidated.
Feature-only Catalog or Manual observations do not establish endpoint support.
Missing native support uses an available declared upstream through the shared
adapter; it does not silently remove requested features or emulate search as a
client function.
Only without exact source evidence do known identities use the manufacturer
default from `model_metadata/protocol_policy.rs` and `crates/relay-core/catalog/protocol-policy.json`:
OpenAI Responses, Anthropic Messages, Google Gemini, and xAI/Z.ai Chat Completions.
[relay.fast's shared catalog](https://relay.fast/integrations/open-webui) also
provides Chat Completions without a per-model endpoint field. Its permitted
native formats follow the model group when no exact declaration exists;
[Generate Content](https://relay.fast/integrations/gemini-cli) uses `/v1beta` on
the same origin. This profile does not infer Gemini Interactions.
Service profiles and model names cannot recreate an explicitly rejected endpoint.
Unknown identities use their exact endpoint evidence and configured
preferences/fallback. Each Desktop runtime build uses the same resolved routes
for source admission and dispatch. Live membership and key scopes use that
graph; with the gateway stopped, joining uses saved route evidence. A reference
refresh can update ranking and request capabilities, not live bindings.
Continuations keep their bound protocol. Several bindings share one member,
quota, and capacity.

Display identity never rewrites route IDs. Exact qualified IDs precede a unique
leaf; ambiguous leaves stay separate. [Catalog policy](../../crates/relay-core/catalog/README.md)
owns display order and public export. Saved manual order overrides the default;
inventory order and member rotation order are independent.

Standard is the baseline speed. Fast/Ultrafast require model and transport
support; explicit source tiers may narrow the set. BPS carries Standard only.
The pool default is captured once per logical request, explicit client tiers
are preserved, and temporary health does not rewrite configured choices.
