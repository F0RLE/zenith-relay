# Zenith Relay architecture and code map

Relay runs a pool of accounts and API sources for model clients. **Desktop**
runs it on the user's machine. **Hosted** runs a separate installation with
its own users, offers, keys and accounting. A client can call either product;
a Hosted request does not pass through a user's Desktop.

| I want to… | Start here |
| --- | --- |
| Understand the system | [Target architecture](#target-architecture) · [What is implemented](#what-is-implemented) · [How the pieces fit today](#how-the-pieces-fit) · [Repository tree](../README.md#repository-tree) |
| Understand startup and recovery | [Where state lives](#where-state-lives) · [From sign-in to a usable model](#from-sign-in-to-a-usable-model) |
| Follow a generation | [Desktop request](#desktop-request) · [Hosted text request](#hosted-text-request) |
| Find a file and a regression test | [Connections](#connections-and-models) · [Execution](#routing-and-execution) · [Storage and money](#data-money-and-recovery) · [Interfaces](#interfaces-and-client-profiles) · [Operations](#hosted-access-and-operations) |
| Recover an interrupted change or qualify an extension | [Recovery and release checks](#recovery-and-release-checks) |
| Investigate a failure | [Trace a symptom](#trace-a-symptom) |
| Extend Relay | [Add a provider or sign-in method](#add-a-provider-or-sign-in-method) · [Change an existing path](#change-an-existing-path) · [Build and verify](../CONTRIBUTING.md#verification) |
| Decide what to build or test next | [Roadmap index](../roadmaps/README.md) · [Desktop priorities](../roadmaps/DESKTOP.md#delivery-focus) · [Hosted priorities](../roadmaps/HOSTED.md#engineering-priorities) |

## Target architecture

**One engine, two independent products.** A client chooses a Relay address,
a key and an allowed model. It should not have to manage upstream logins,
pick an idle account or change protocol when a member leaves the pool.
If Relay cannot honor the requested model, features or conversation, it must
say so rather than silently change the request.

```text
Desktop UI    → native host → settings, profiles and local storage
Local client  → Desktop gateway + Core → local pool → provider

Owner panel / customer cabinet → management → versioned policy and grants
Hosted client → HTTPS → inference + Core ┬→ approved API source → provider
                                         └→ private account runtime → provider
Hosted roles share PostgreSQL for admission, ownership, evidence and money.
```

This is the **design**, not a deployment diagram for the current build.
In particular, [today's account bridge](#how-the-pieces-fit) runs in control.
[Independent account execution](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution)
is a first commercial release requirement. [Full execution on additional hosts](HOSTED_DEPLOYMENT_TARGET.md#execution-on-additional-hosts)
is a later option, not a prerequisite for a single-host installation.
The roadmaps above own priority and acceptance. The diagram describes
responsibilities, not the order in which to build them.

### Product and storage boundaries

- **Desktop** operates without Hosted. Its native process owns the local
  gateway, optional LAN access, client profiles, [local settings and vault](CORE_AND_DESKTOP.md#desktop-storage)
  and [SQLite request history](USAGE.md#request-records-and-retention).
  Closing the window leaves the pool running; quitting stops it.
  Automatic rollback changes only profile fields that still match what
  Relay wrote. An [explicit restore](APPLICATIONS.md#connection-and-recovery)
  can replace a newer connection. Both preserve chats and unrelated settings.
  A local cost estimate never moves money.
- **Hosted** is a modular backend with independently supervised roles.
  The owner manages supply, eligibility, limits and prices. Customers fund
  their wallets, manage their own keys and inspect usage and charges. They
  buy model usage, not provider credentials. PostgreSQL owns durable decisions,
  usage records and the financial journal. Keep credentials in
  [protected storage](HOSTED_DEPLOYMENT_TARGET.md#persistence-workers-and-recovery).
  Rebuild live routes from committed records, not from browser state.
- **Interfaces** reuse [shared components](../../shared/frontend) for account
  cards, quotas, model controls and request details, not for authorization,
  routing or settlement. The embedded Hosted owner panel is the web panel,
  not another local pool. Pairing, owner sign-in and customer access are
  distinct. Moving an account or copying
  an API source requires an [explicit transfer](CONNECTION_TRANSFERS.md);
  opening the panel does not synchronize inventory.

### Where a decision belongs

Each host embeds `relay-core`. Give each decision one owner across HTTP,
streaming and WebSocket turns. These are responsibilities, not a list of
services to deploy or new directories to create. Extend the
[existing modules](CORE_AND_DESKTOP.md#core-layout) rather than duplicating
policy in a connector, transport or screen.

| Decision | Shared Core | Desktop or Hosted |
| --- | --- | --- |
| Which connections exist? | Connector lifecycle, verified identity, renewal rules and quota observations | Protect credentials, serialize writes and publish inventory revisions |
| What can run? | Catalog, discovery, model identity and feature checks | Expose only the allowed models and routes for this client |
| Where can a turn go? | Routing filters compatible sources; conversation scope constrains ownership | Provide scoped state, current grants, supply policy and limits |
| Which member now? | Scheduler ranks eligible physical members and manages local leases | Admit callers, bound waiting and confirm shared capacity at dispatch |
| What goes on the wire? | Native forwarding or qualified conversion, tools, stream decoding and terminal validation | Enable the exact route and transport; Hosted also fixes the public offer and purchase bound |
| May an attempt start or repeat? | Execution handles sending, cancellation and failure classification within one retry budget | Enforce revocation and authorize each physical attempt |
| What happened? | Report per-attempt usage, timing and certainty | Desktop records local history. Hosted commits evidence and reconciles the wallet and supplier expense separately |

For a [new provider](#add-a-provider-or-sign-in-method), add the adapter and
its capability evidence once. Preserve native features on matching protocols;
the [translation pipeline](PROTOCOLS.md#shared-conversion-architecture)
is for qualified differences, not a mandatory intermediate format.

### From a physical account to a request

Keep **physical resource → authorization → model route → pool membership →
client access** distinct. For example, two sign-ins and five model aliases
on one account do not create ten independent quotas. Count a shared limit
once at its actual provider scope. Keep method-specific permissions, model
restrictions and independent quota windows separate. A missing reading is
unknown, not unlimited or exhausted.

1. **Filter first.** Apply the caller's scope, exact model and capabilities,
   allowed supply class, continuation owner, health, quota and hard limits.
   A saved connection, display name or cached decision grants no access.
2. **Rank within that set.** Respect the configured order or rotation policy.
   Automatic selection can consider load, fairness, stability, quota windows,
   cost, latency and warm context. Speed alone must not starve other eligible
   members. A cache hit is a preference, not ownership. For example, if A
   is busy and an equivalent B is idle, new work can use B. A turn with
   an opaque parent on A may need to wait for A instead.
3. **Recheck before each send.** A busy account, timeout or lost owner
   cannot authorize an unplanned purchase. [Desktop supply modes](ROUTING.md#account-and-api-supply)
   and [Hosted backup consent](HOSTED_TARGET.md#paid-api-fallback-for-subscription-offers)
   intentionally differ. Bound the wait and return an explicit failure
   when no permitted route remains.

### One conversation, several operations

A conversation groups turns. Each new generation is one logical operation
with zero or more physical attempts and one budget. **Clients keep their
transcripts by default.** A socket may hold temporary state but does not
identify an operation. Hosted recognizes a duplicate by its
[scoped operation identity](HOSTED_TARGET.md#idempotency-and-sdk-error-responses),
not by matching prompt text.

| Question | Required evidence |
| --- | --- |
| Can the next turn move to another member? | Complete, portable context accepted by the route. A provider reference or private tool state may still pin the original owner. |
| Can this operation be retried? | No client output, proven non-send or rejection before execution, remaining budget and fresh host permission. A replayable history alone is insufficient. |
| Can a client recover after losing a reply? | A scoped Hosted operation ID can recover status, not the answer, a socket or permission to generate it again. |
| Can the customer be charged? | The [saved tariff, hold and settlement evidence](HOSTED_TARGET.md#execution-and-reconciliation-handoff), not HTTP success, a UI estimate or a count of attempts. |

For example, an agent returns a tool result after its original account goes
offline. Validate the original call ID, result and required native state.
If the next turn is portable, select a compatible member. Otherwise wait
within the existing deadline or reject the continuation before sending.
Never ask the tool to run again to reconstruct missing state. See
[Desktop continuation rules](CONTINUATIONS.md#continuations-errors-and-redaction)
and [Hosted retention and recovery](HOSTED_TARGET.md#durable-continuations-and-restart-recovery).

## What is implemented

Read the code and its tests for the behavior of this checkout. Use the
references below for the rules it must preserve. A test in the repository
is not evidence that it ran on a particular installation.

| Question | Authoritative reference |
| --- | --- |
| How does the local product work? | [Core and Desktop](CORE_AND_DESKTOP.md#contract-map). For Excel sign-in, [Basis Points](BASIS_POINTS.md) describes the observed executor, not a public provider contract. |
| Which contract owns a Desktop change? | [Connections](CONNECTION_LIFECYCLE.md) · [Routing](ROUTING.md) · [Continuations](CONTINUATIONS.md) · [Protocols](PROTOCOLS.md) · [Usage](USAGE.md) · [Application profiles](APPLICATIONS.md) |
| What crosses the Desktop / Hosted boundary? | [Connection transfers](CONNECTION_TRANSFERS.md) distinguishes moving an account, copying an API source and importing a file. Start here for rollback and lost replies. |
| Which sign-ins and API keys exist? | [Connection methods](CONNECTION_METHODS.md) maps the registry, native wires and private-client policy. Registration is not a live grant. |
| What does a subscription connection actually use? | [Subscription use](SUBSCRIPTION_USE.md) describes client emulation, consumed quota and provider permission. Registration is not approval. |
| Why is an API method missing? | [Hosted listeners and build gates](HOSTED_INGRESS.md) maps the public origin to the serving process and distinguishes client WebSockets from worker links. |
| What can a restricted Hosted installation run? | [Server guide](../../hosted/server/README.md#operator-shortcuts), [web app](../../hosted/web/README.md), [management API](../../hosted/server/openapi.yaml) and [inference API](../../hosted/server/inference.openapi.yaml). Configuration and the active grant still apply. |
| What do local tests cover? | [Hosted local coverage](../roadmaps/HOSTED.md#local-coverage) and the [test entry points below](#find-the-owning-code). A synthetic provider can prove request shape, not external entitlement or compatibility. |
| What needs an installed client, provider or operator? | [Desktop acceptance](../roadmaps/DESKTOP.md#current-confirmation-scope), [future connectors](../roadmaps/DESKTOP.md#future-connectors) and [Hosted release criteria](../roadmaps/HOSTED.md#remaining-release-work). Check the exact route and build. |
| What is the intended service? | [Hosted scenarios](HOSTED_TARGET.md#step-by-step-scenario-map) · [Accounting and reporting](HOSTED_ACCOUNTING_TARGET.md) · [Deployment and capacity](HOSTED_DEPLOYMENT_TARGET.md) · [Implementation contracts](HOSTED_CONTRACTS_TARGET.md) · [Web screens](HOSTED_WEB_TARGET.md#screen-inventory) |

The Hosted targets describe the design, not today's deployment.
[Open decisions](HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed) are not defaults.

For example, the [Desktop](CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth)
and [Hosted](../../hosted/server/SUPPLY.md#partner-oauth-switches) partner
flows use issuer settings directly. No positive installation switch is required.
A verification-only sign-in cannot supply a model. A native executor tested
with fixtures does not by itself open a Hosted offer.

## How the pieces fit

```text
Desktop                                       Hosted
  React UI                                      Owner and customer web UI
     │ typed Tauri commands                        │ management HTTP
     ▼                                             ▼
  Native host ── SQLite, local vault            Control ── PostgreSQL, private inventory
     │ publishes runtime                           ▲ signed account dispatch
     ▼                                             │
  Local gateway ◄── local or LAN client         serve-text ◄── customer /v1 client
     │                                             │
     └── Relay Core in Desktop                     └── Relay Core in Hosted
         gateway + runtime                             qualified supplier attempt
```

Both [Desktop](../../desktop/src-tauri/Cargo.toml) and [Hosted](../../hosted/server/Cargo.toml)
link [the same Rust library](../../crates/relay-core/src/lib.rs). It is not a
third server. They share code for protocols, provider behavior, scheduling
and usage, not a running scheduler, a database or permission to send.
Hosted also uses PostgreSQL at request time for reservations, claims and
settlement.

With the [server account link](../../hosted/server/SUPPLY.md#account-bridge-setup),
[`serve`](../../hosted/server/src/main.rs) opens the private inventory and
[starts the listener](../../hosted/server/src/auth/local_accounts.rs).
[`serve-text`](../../hosted/server/src/inference/routing.rs) sends a bound account
attempt through that process. Closing a browser is harmless; replacing `serve`
in this configuration requires a maintenance drain. More text processes do
not remove that dependency. Ordinary API-source traffic bypasses the bridge.

Three boundaries explain most of the tree:

- **Presentation → host.** [Shared UI](../../shared/frontend) renders data and
  invokes callbacks. Desktop owns IPC and local I/O. Hosted web calls the
  server, even when embedded in Desktop. Rendering a control grants no access.
- **Host → Core.** The host supplies storage, credentials and current policy.
  [Core modules](CORE_AND_DESKTOP.md#core-layout) interpret capabilities,
  select among permitted candidates and validate protocol outcomes. A decision
  preview is not a dispatch permit.
- **Logical request → physical attempt.** One client operation can involve
  several selections. A selection is not a send. Track the attempted member,
  dispatch evidence and usage separately from the final client outcome.
  A retry must not create a new budget or silently transfer a continuation.

### Where state lives

**Desktop startup:** [main.rs](../../desktop/src-tauri/src/main.rs) enters
[desktop::run](../../desktop/src-tauri/src/desktop.rs). During normal startup,
[local_pool::initialize](../../desktop/src-tauri/src/local_pool.rs) initializes
protected storage and opens [DesktopState](../../desktop/src-tauri/src/local_pool/state.rs).
Use the [resolved paths](CORE_AND_DESKTOP.md#desktop-storage) rather than
guessing where an installed client or a development profile keeps its data.

**Hosted startup:** [main.rs](../../hosted/server/src/main.rs) selects a role.
First distinguish the [two migration paths](../../hosted/server/README.md#install-locally).
`qualification` alone does not identify the admission rules: a reviewed
tester scope and an operating workspace use the same mode. Check the
[workspace initialization](../../hosted/server/migrations/0004_operating_workspace.sql)
and [management contract](../../hosted/server/openapi.yaml) before diagnosing access.
`serve` handles the site and management, `serve-transfers` accepts approved
secret material, `qualify-text` handles qualification or catalog work, and
`serve-text` serves inference. Check [configuration](../../hosted/server/EXECUTION.md#configuration-and-http)
and the [database baseline](../../hosted/server/README.md#database-baseline)
before diagnosing a missing capability.

| State | Owner and restart behavior |
| --- | --- |
| Desktop connections, settings and history | [Local store](../../desktop/src-tauri/src/local_pool/store.rs) and [SQLite migrations](../../desktop/src-tauri/src/local_pool/store/telemetry_db/migrations.rs). Startup rebuilds live routes from persisted inputs. A usage row is not a recoverable credential. |
| Credentials and keys | [Desktop secret store](../../desktop/src-tauri/src/local_pool/store/secret_store.rs) and [Hosted private storage](../../hosted/server/SUPPLY.md#private-connection-storage) have separate access rules. Sharing a [vault format](../../crates/relay-vault-envelope/src/lib.rs) does not share keys. |
| Live conversations | [Runtime session state](../../crates/relay-core/src/runtime/session_state.rs) distinguishes sockets from reusable continuation handles. A process restart loses the volatile conversations. Restoring the protected agent key does not restore a socket, a provider cache or a chat. |
| Hosted customer operations | [Request storage](../../hosted/server/src/inference/store.rs) and PostgreSQL retain operation, attempt and accounting evidence. Recover pending work from that evidence, not from a browser session or a new generation. |
| External client profiles | [Attachment and recovery](APPLICATIONS.md#application-profiles) own connection settings and protected snapshots. The client's own chat store is not Relay's usage history. |

### From sign-in to a usable model

Follow this example for a **new Hosted API source**. The stages answer
different questions; completing one does not automatically complete the next.

1. **Saved:** is the connection and its private credential available to the
   right installation? Check [source intake](../../hosted/server/SUPPLY.md#add-an-api-source-in-the-admin-panel).
2. **Discovered:** did a [catalog read](../../hosted/server/SUPPLY.md#refresh-the-api-source-catalog)
   observe the model on the current source revision? A name is not proof of execution.
3. **Qualified:** is the exact [generation protocol](../../hosted/server/SUPPLY.md#choose-a-generation-protocol)
   supported for this route? A successful sign-in or a price alone cannot answer this.
4. **Admitted:** did the owner [add the member](../../hosted/server/SUPPLY.md#pool-members-and-activity)
   and allow this model? A pool member can still be paused or unavailable.
5. **Published:** does the active customer's key see the offer and its limits
   in `GET /v1/models`? Read the [published contract](../../hosted/server/inference.openapi.yaml),
   not the operator's inventory. Selection and a final send check still follow.

Desktop has [its own model projection](CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits)
and no customer offer. For example, its [Codex text setting](CONNECTION_LIFECYCLE.md#native-codex-access)
is not the switch for [Hosted account supply](../../hosted/server/SUPPLY.md#server-account-supply).

## Follow one request

### Desktop request

Example: an application calls the local `POST /v1/responses` endpoint with
a pool key. To investigate a failure, stop at the first missing transition.

1. **Make the route visible.** Changing a connection or
   [membership](../../desktop/src-tauri/src/local_pool/commands/pool/membership.rs)
   changes saved state. [Runtime assembly](../../desktop/src-tauri/src/local_pool/runtime/assemble.rs)
   turns it into a `GatewayRuntime`; [synchronization](../../desktop/src-tauri/src/local_pool/runtime/sync.rs)
   publishes policy changes. A saved source can remain visible even when it
   cannot produce a valid runtime route.
2. **Identify the caller and turn.** Start at `router` in
   [gateway.rs](../../crates/relay-core/src/gateway.rs). `network_router` is
   the LAN entry, not Hosted. Follow [client execution](../../crates/relay-core/src/gateway/execution/client.rs)
   through key scope, request controls and [continuation ownership](../../crates/relay-core/src/gateway/continuation.rs).
3. **Find a compatible candidate.** [Runtime selection](../../crates/relay-core/src/runtime/selection.rs)
   narrows the routes. [Admission](../../crates/relay-core/src/runtime/admission.rs)
   and [rotation](../../crates/relay-core/src/scheduler/rotation.rs) reserve
   capacity under the request budget. A required response owner outranks
   a preferred cache hit or a cheaper member.
4. **Prepare and send.** Follow [request execution](../../crates/relay-core/src/gateway/execution/request.rs),
   [preparation](../../crates/relay-core/src/gateway/execution/preparation.rs)
   and [dispatch](../../crates/relay-core/src/gateway/execution/dispatch.rs).
   [Account-only endpoints](../../crates/relay-core/src/gateway/execution/account.rs)
   and [WebSockets](../../crates/relay-core/src/gateway/websocket.rs) have
   their own controllers, not independent retry policies.
5. **Finish the turn.** [Streaming](../../crates/relay-core/src/gateway/streaming.rs)
   and [terminal handling](../../crates/relay-core/src/gateway/terminal.rs)
   distinguish output from completion. [Request observations](../../crates/relay-core/src/runtime/request_usage.rs)
   feed the [Desktop writer](../../desktop/src-tauri/src/local_pool/usage_writer.rs).
   Use the [Usage reader](../../desktop/src-tauri/src/local_pool/commands/usage.rs)
   for display problems. The local API equivalent is an estimate, not a debit.

### Hosted text request

Example: a customer uses a key for an owner-published model. Compare the
[operator walkthrough](../../hosted/server/EXECUTION.md#first-funded-text-request)
with the [funded request test](../../hosted/server/tests/first_funded_request.rs).
The [management router](../../hosted/server/src/http.rs) is not the `/v1` handler.

```text
Client → admit and parse → reserve
  ├─ repeat, conflict or refusal → no new send
  └─ new hold → select within the offer
       ├─ interrupted → release only if the store confirms no claim
       ├─ claim or send uncertain → recover, do not resend on doubt
       └─ confirmed claim → supplier → terminal evidence → reconcile
                                                             ↓
                                                 receipt or pending work

Committed changes → scoped signal → visible Usage reads the row and totals
```

1. **Admit and parse.** In [inference.rs](../../hosted/server/src/inference.rs),
   follow `router` → `generate` → `submit`. Check the client key, admission,
   wire, body and allowed features. A catalog read is not a reservation.
   For an omitted [HTTP output limit](../../hosted/server/EXECUTION.md#http-output-limits),
   follow the opt-in [worker forecast](../../hosted/server/src/inference/sizing.rs)
   and [Core field selection](../../crates/relay-core/src/gateway/hosted/request/default_limit.rs).
   The result caps generation, not the price of a request.
2. **Reserve once.** Check bounded queue room before creating a financial hold.
   `reserve_turn` calls the [store](../../hosted/server/src/inference/store.rs)
   for `reserve_published_text` or the appropriate thread/cache variant.
   For native continuations, check the [retained parent bound](../../hosted/server/migrations/0197_retained_context_and_holds.sql)
   separately from the new turn's [selling tariff](../../hosted/server/EXECUTION.md#text-reservations-and-balance-errors).
   PostgreSQL checks the offer and operation, funds and limits. A duplicate
   or conflicting operation does not authorize another send. A hold is not
   a final charge. Only a complete `New` [reservation](../../hosted/server/src/inference/store/reservation.rs)
   supplies the offer, request and attempt IDs to dispatch.
3. **Select within the offer.** [Routing](../../hosted/server/src/inference/routing.rs)
   uses `RotationEngine` for the scope. `SupplyScope` narrows automatic
   selection to included supply when present. Losing an account while waiting
   does not authorize a paid API fallback. Compare
   [server dispatch](../../hosted/server/tests/request_selection/server_dispatch_cases.rs)
   with [Desktop supply rules](ROUTING.md#rotation-and-member-selection).
4. **Authorize the physical attempt.** The host constructs the bound
   `HostedAttempt`. [Core](../../crates/relay-core/src/gateway/hosted.rs)
   passes `SendFence` into [send_hosted_text](../../crates/relay-core/src/runtime/authorization/dispatch.rs).
   The fence calls `HostedDispatchAuthority::claim`. The store claims
   the candidate using `claim_text_candidate` or `claim_proxied_text_candidate`.
   Find the active definition in the [ordered migrations](../../hosted/server/migrations),
   not just the baseline. An unconfirmed claim is a recovery case, not a retry.
5. **Use the selected transport.** For a [source](../../hosted/server/src/inference/source_route.rs),
   check the vault binding and [outbound policy](../../hosted/server/src/outbound.rs).
   For a [bridged account](../../hosted/server/src/inference/account_dispatch.rs),
   follow the signed, single-use dispatch to the private [account link](../../hosted/server/src/account_link.rs).
   The [standard server link](../../hosted/server/SUPPLY.md#account-bridge-setup)
   and [local development workspace](../../hosted/server/SUPPLY.md#local-account-workspace)
   are different paths. Use the [server link cases](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs)
   when changing the former.
6. **Settle from evidence.** Follow `finish_json` or the [stream pump](../../hosted/server/src/inference/stream.rs).
   The store commits terminal evidence before calling `reconcile_text_attempt`.
   On interruption, `interrupted_turn` asks PostgreSQL to release only an
   unclaimed attempt. An uncertain outcome is not permission to send again;
   `reconcile_due` handles outstanding work. Inspect [late evidence](../../hosted/server/tests/request_selection/text_late_cases.rs)
   and [customer reports](../../hosted/server/EXECUTION.md#customer-reports)
   before changing a receipt. Neither the browser nor Core posts the debit.
7. **Follow the request in Usage.** On admission and subsequent changes,
   [scoped signals](../../hosted/server/src/http/usage_updates.rs) tell the
   [visible list](../../hosted/web/src/features/usage/useUsageUpdates.ts) to
   read again. The signal carries no charge. The [same row](../../hosted/web/src/features/usage/RequestTable.tsx)
   shows the server's current financial state independently of execution.
   A [customer report](../../hosted/server/EXECUTION.md#customer-reports)
   pins a snapshot. [Owner history](../../hosted/server/OPERATIONS.md#owner-usage)
   pins the time range, not the settlement state.

## Find the owning code

Open the rule first, then the implementation and the nearest regression case.
For Rust, `name.rs` usually declares the children in `name/`. Integration
scenarios are grouped by test target, for example [Core gateway](../../crates/relay-core/tests/gateway.rs)
and [Hosted request selection](../../hosted/server/tests/request_selection/main.rs).
See [file organization](CORE_AND_DESKTOP.md#file-organization) for conventions.

### Connections and models

| Change or question | Start in code | Regression case |
| --- | --- | --- |
| [Sign-in choices and access](CONNECTION_LIFECYCLE.md#connector-registry-and-grant-types) | [Registry](../../crates/relay-core/src/providers/connectors.rs) · [switches](../../crates/relay-core/src/providers/access.rs) | [Partner flows](../../crates/relay-core/src/providers/partner/tests.rs) · [vault grants](../../hosted/server/src/vault/grants/tests/partner_cases.rs) |
| [Linked sign-ins and renewal](CONNECTION_LIFECYCLE.md#account-bundles-and-linked-authorizations) | [Token authority](../../crates/relay-core/src/accounts/token_authority.rs) · [host credentials](../../desktop/src-tauri/src/local_pool/accounts/credentials.rs) | [Concurrent renewal](../../crates/relay-core/src/accounts/token_authority/tests/renewal.rs) · [removal](../../crates/relay-core/src/accounts/token_authority/tests/slot_removal.rs) |
| [Quota and balance freshness](CORE_AND_DESKTOP.md#quota-and-balance-observations) | [Refresh scheduler](../../crates/relay-core/src/scheduler/refresh.rs) · [quota limits](../../crates/relay-core/src/quota/limits.rs) | [Account observations](../../desktop/src-tauri/src/local_pool/accounts/quota_refresh/tests.rs) · [source reads](../../desktop/src-tauri/src/local_pool/refresh/sources/tests.rs) |
| [Model identity and display order](../../crates/relay-core/catalog/README.md) | [Metadata](../../crates/relay-core/src/model_metadata.rs) · [catalog](../../crates/relay-core/src/catalog.rs) | [Identity](../../crates/relay-core/tests/accounts/model_identity.rs) · [Hosted order](../../hosted/server/tests/request_selection/catalog_order_cases.rs) |
| [Discovery versus usable routes](CONNECTION_LIFECYCLE.md#model-discovery-and-route-evidence) | [Discovery](../../crates/relay-core/src/sources/discovery.rs) · [capabilities](../../crates/relay-core/src/sources/capabilities.rs) | [Endpoint restrictions](../../crates/relay-core/src/sources/capabilities/tests/catalog_paths.rs) · [model visibility](../../crates/relay-core/tests/scheduler/model_visibility.rs) |
| [Hosted pool and publication](../../hosted/server/SUPPLY.md#pool-members-and-activity) | [Qualification](../../hosted/server/src/qualification.rs) · [public model reads](../../hosted/server/src/http/public_models.rs) | [Publication](../../hosted/server/tests/request_selection/model_publication_cases.rs) · [suspension](../../hosted/server/tests/request_selection/model_suspension_cases.rs) |

### Routing and execution

| Change or question | Start in code | Regression case |
| --- | --- | --- |
| [Member selection and capacity](ROUTING.md#rotation-and-member-selection) | [Scheduler](../../crates/relay-core/src/scheduler/rotation.rs) · [Hosted admission](../../hosted/server/src/inference/admission.rs) | [Mixed supply](../../crates/relay-core/tests/accounts/mixed_rotation.rs) · [Hosted selection](../../hosted/server/tests/request_selection/routing_cases.rs) |
| [Retry, cooldown and failure scope](ROUTING.md#admission-and-retry-limits) | [Attempt state](../../crates/relay-core/src/gateway/execution/state.rs) · [rejections](../../crates/relay-core/src/gateway/execution/rejection.rs) | [Attempt safety](../../crates/relay-core/tests/scheduler/physical_attempt_safety.rs) · [pre-output fallback](../../crates/relay-core/tests/scheduler/pre_output_fallback.rs) |
| [Wire conversion](PROTOCOLS.md#shared-conversion-architecture) | [Binding](../../crates/relay-core/src/protocol/adapter/contracts/source.rs) · [portable model](../../crates/relay-core/src/protocol/adapter/translation/model.rs) | [Protocol matrix](../../crates/relay-core/tests/gateway/protocol_matrix.rs) · [Hosted boundary](../../crates/relay-core/tests/hosted_execution_boundary.rs) |
| [Tools and replay](PROTOCOLS.md#tool-catalog) | [Tool policy](../../crates/relay-core/src/tool_policy.rs) · [BPS executor](../../crates/relay-core/src/gateway/execution/basis_points.rs) | [Tool policy](../../crates/relay-core/tests/gateway/tool_policy.rs) · [parallel calls](../../crates/relay-core/tests/gateway/parallel_tools_admission.rs) |
| [Cache and response ownership](ROUTING.md#cache-keys-and-session-affinity) | [Session state](../../crates/relay-core/src/runtime/session_state.rs) · [Hosted affinity](../../hosted/server/src/inference/cache_affinity.rs) | [Identity](../../crates/relay-core/tests/continuation_identity.rs) · [Hosted cache](../../hosted/server/tests/request_selection/responses_cache_affinity.rs) |
| [Stream failure and recovery](CONTINUATIONS.md#transport-recovery) | [Streaming](../../crates/relay-core/src/gateway/streaming.rs) · [WebSockets](../../crates/relay-core/src/gateway/websocket.rs) | [Stream safety](../../crates/relay-core/tests/scheduler/stream_safety.rs) · [Hosted terminal cases](../../hosted/server/tests/request_selection/text_terminal_cases.rs) |
| [Images](ROUTING.md#native-image-operations) | [Core](../../crates/relay-core/src/gateway/images.rs) · [Hosted images](../../hosted/server/src/inference/images.rs) | [Account images](../../crates/relay-core/tests/accounts/native_images.rs) · [funded images](../../hosted/server/tests/request_selection/image_generation_cases.rs) |

### Data, money and recovery

| Change or question | Start in code | Regression case |
| --- | --- | --- |
| [Desktop state and secrets](CORE_AND_DESKTOP.md#state-and-secret-boundaries) | [Local store](../../desktop/src-tauri/src/local_pool/store.rs) · [vault](../../desktop/src-tauri/src/local_pool/store/vault.rs) · [secret store](../../desktop/src-tauri/src/local_pool/store/secret_store.rs) | [Persistence](../../desktop/src-tauri/src/local_pool/store/tests.rs) · [runtime sync](../../desktop/src-tauri/src/local_pool/runtime/tests.rs) |
| [History and retention](USAGE.md#request-records-and-retention) | [SQLite telemetry](../../desktop/src-tauri/src/local_pool/store/telemetry_db.rs) · [Hosted history](../../hosted/server/src/history.rs) | [Retention batches](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/retention_batches.rs) · [usage reports](../../hosted/server/tests/request_selection/usage_report_cases.rs) |
| [Hosted limits and holds](../../hosted/server/EXECUTION.md#text-reservations-and-balance-errors) | [Sizing](../../hosted/server/src/inference/sizing.rs) · [reservation](../../hosted/server/src/inference/store/reservation.rs) | [Caps, retries and insufficient funds](../../hosted/server/tests/request_selection/workspace_dispatch_cases/adaptive.rs) |
| [Live Usage and fixed reports](../../hosted/server/EXECUTION.md#customer-reports) | [Snapshot reuse](../../hosted/server/migrations/0144_usage_report_capacity.sql) · [refresh](../../hosted/web/src/features/usage/useUsageUpdates.ts) | [Before and after settlement](../../hosted/server/tests/request_selection/usage_report_cases/monthly.rs) · [customer](../../hosted/web/tests/e2e/application/customer-usage-controls.spec.ts) · [owner](../../hosted/web/tests/e2e/application/hosted-owner-usage.spec.ts) |
| [Diagnostics and exports](USAGE.md#diagnostic-exports) | [Desktop export](../../desktop/src-tauri/src/local_pool/commands/recovery.rs) · [Hosted export](../../hosted/server/src/http/usage_export.rs) | [Filtered export](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/usage_export.rs) · [request diagnostics](../../hosted/server/tests/request_selection/request_diagnostic_cases.rs) |
| [API equivalents and tiers](USAGE.md#price-provenance-and-service-tiers) | [Core pricing](../../crates/relay-core/src/pricing.rs) · [equivalent](../../crates/relay-core/src/usage/api_equivalent.rs) | [Local pricing](../../desktop/src-tauri/src/local_pool/store/telemetry_db/tests/pricing.rs) |
| [Purchase cost versus selling price](../../hosted/server/EXECUTION.md#owner-economics) | [Private valuation](../../hosted/server/src/accounting.rs) · [attempt store](../../hosted/server/src/inference/store.rs) | [Supplier rates](../../hosted/server/tests/request_selection/supplier_tariff_cases.rs) · [purchase limit race](../../hosted/server/tests/request_selection/purchase_limit_race.rs) |
| [Wallet credits and refunds](../../hosted/server/EXECUTION.md#wallet-credits) | [Payments](../../hosted/server/src/payments.rs) · [PostgreSQL](../../hosted/server/migrations) | [Posting](../../hosted/server/tests/payments_postgres.rs) · [refund race](../../hosted/server/tests/request_selection/refund_race.rs) |
| [Hosted data recovery](../../hosted/server/OPERATIONS.md#upgrade-and-disaster-recovery) | [Database](../../hosted/server/src/db.rs) · [vault](../../hosted/server/src/vault.rs) | [Backup](../../hosted/server/tests/backup_recovery.rs) · [isolated restore](../../hosted/server/tests/request_selection/restore_cases.rs) |

### Interfaces and client profiles

| Change or question | Start in code | Regression case |
| --- | --- | --- |
| [Desktop action](CORE_AND_DESKTOP.md#desktop-workspace) | [Pages](../../desktop/frontend/src/features/relay/pages) → [typed IPC](../../desktop/frontend/src/features/relay/api) → [registration](../../desktop/src-tauri/src/desktop.rs) → [commands](../../desktop/src-tauri/src/local_pool/commands) | [UI tests](../../desktop/frontend/tests/unit) · [Desktop journeys](../../desktop/frontend/tests/e2e) |
| [Hosted page](../../hosted/web/README.md#structure) | [Features](../../hosted/web/src/features) → [HTTP client](../../hosted/web/src/api) → [server](../../hosted/server/src/http.rs) | [API integration](../../hosted/web/tests/integration) · [browser journeys](../../hosted/web/tests/e2e) |
| [Account modes in the owner panel](../../hosted/web/README.md#connections-and-desktop) | [Server capability](../../hosted/server/src/auth.rs) → [session parser](../../hosted/web/src/api/owner/ownerSession.ts) → [connection actions](../../hosted/web/src/features/owner/connections/SavedConnections.tsx) | [Server versus local workspace](../../hosted/web/tests/unit/accounts/server-account.test.ts) |
| [Shared control](../CONTRIBUTING.md#ui-development) | [Components](../../shared/frontend) · [styles](../../shared/frontend/styles) | [Shared fixtures](../../shared/frontend/test-fixtures) · [boundary checks](../../scripts/check/shared-frontend.test.mjs) |
| [Client attachment and restore](APPLICATIONS.md#connection-and-recovery) | [Profiles](../../desktop/src-tauri/src/local_pool/profiles) · [snapshots](../../desktop/src-tauri/src/local_pool/profiles/snapshots.rs) | [Rollback](../../desktop/src-tauri/src/local_pool/profiles/repair/tests/rollback.rs) · [restore](../../desktop/src-tauri/src/local_pool/profiles/snapshots/tests/recovery.rs) |
| [Desktop owner sign-in and saved pairing](../../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices) | [Connection form](../../desktop/frontend/src/features/relay/pages/hosted/HostedConnection.tsx) · [owner session](../../desktop/frontend/src/features/relay/shell/useHostedAdmin.ts) · [device client](../../crates/relay-hosted-device/src/lib.rs) · [native host](../../desktop/src-tauri/src/launcher/hosted_device.rs) | [Desktop flows](../../desktop/frontend/tests/e2e/integrations/hosted-device.spec.ts) · [paired device](../../hosted/server/tests/paired_device.rs) |
| [Move an account or copy an API source](CONNECTION_TRANSFERS.md) | [Desktop job](../../desktop/src-tauri/src/local_pool/account_move.rs) · [local handoff](../../hosted/server/src/auth/local_accounts/handoff.rs) · [source copy](../../desktop/src-tauri/src/local_pool/hosted_copy.rs) · [intake](../../hosted/server/src/transfers.rs) | [Transfer checks by layer](CONNECTION_TRANSFERS.md#verification) |

### Hosted access and operations

| Change or question | Start in code | Regression case |
| --- | --- | --- |
| [Owner confirmation](../../hosted/server/OPERATIONS.md#owner-confirmation) | [Setup](../../hosted/server/src/setup.rs) · [authentication](../../hosted/server/src/auth.rs) | [Passkeys](../../hosted/server/tests/owner_passkeys.rs) · [owner recovery](../../hosted/server/tests/owner_recovery.rs) |
| [Maintenance or an API pause](../../hosted/server/OPERATIONS.md#owner-operations) | [Transitions](../../hosted/server/src/auth/service.rs) · [readiness](../../hosted/server/src/auth/service/readiness.rs) · [separate API switch](../../hosted/server/migrations/0006_customer_api_access.sql) | [Confirmation and replay](../../hosted/server/src/auth/tests/owner_service.rs) · [in-flight requests and payments](../../hosted/server/tests/request_selection/customer_access_cases.rs) |
| [HTTP availability](HOSTED_INGRESS.md) | [Control](../../hosted/server/src/http.rs) · [inference](../../hosted/server/src/inference.rs) · [local setup](../../hosted/server/src/setup.rs) | [Registration and client contracts](../../hosted/web/tests/unit/contracts/hosted-api.test.ts) · [edge cases](../../hosted/server/tests/request_selection/edge_proxy_cases.rs) |
| [Customer access](../../hosted/server/OPERATIONS.md#customer-access) | [Identity](../../hosted/server/src/identity.rs) · [access](../../hosted/server/src/access.rs) | [Identity](../../hosted/server/tests/customer_identity.rs) · [key pause](../../hosted/server/tests/request_selection/key_pause_cases.rs) |
| [Probes and health](../../hosted/server/OPERATIONS.md#runtime-probes) | [Runtime probes](../../hosted/server/src/probes.rs) · [model monitor](../../hosted/server/src/model_monitor.rs) | [Health](../../hosted/server/tests/request_selection/health_probe_cases.rs) · [monitor](../../hosted/server/tests/request_selection/model_monitor_cases.rs) |
| [Workers and load](../../hosted/server/README.md#add-a-remote-worker) | [Primary](../../hosted/server/src/inference/workers.rs) · [worker binary](../../hosted/worker/src/main.rs) · [link protocol](../../hosted/worker/src/lib.rs) · [adaptive admission](../../hosted/server/src/inference/admission/adaptive.rs) | [Worker link](../../hosted/worker/src/tests.rs) · [remote worker](../../hosted/server/tests/request_selection/remote_worker_cases.rs) · [proxy capacity](../../hosted/server/tests/request_selection/proxy_capacity_cases.rs) |

In the remote-worker topology a single active `serve-text` primary owns client sockets, scheduling,
supplier TLS and settlement. Trusted workers can process request and response
content or carry an approved encrypted connection. They are not extra pools,
credential stores or automatic failover primaries. Follow the [deployment
guide](../../hosted/server/README.md#add-a-remote-worker). Qualify [multiple
inference processes](../roadmaps/HOSTED.md#execution-topologies) separately.

### Recovery and release checks

Use the implementation and regression links above for the local change.
Then follow the relevant roadmap for evidence that the local test cannot provide.

| Starting point | After an interruption | Before extending support |
| --- | --- | --- |
| [Sign-in, discovery and membership](#connections-and-models) | Reopen the host's saved grant. Compare its generation with the pending operation before accepting a late callback. A missing observation must not become a fresh reading. | Check [each connector](CONNECTION_METHODS.md#from-registration-to-execution) in its own host. [Hosted supply](../roadmaps/HOSTED.md#qualify-one-additional-route) also needs an approved endpoint, route and price. |
| [Selection, tools and streams](#routing-and-execution) | Locate the last physical attempt and its continuation owner. If dispatch is uncertain, recover status rather than replaying input. | Run the [wire matrix](../CONTRIBUTING.md#protocol-compatibility-matrix) before the [installed-client conversation](../roadmaps/DESKTOP.md#qualify-one-route). Test a lost parent and a denied send. |
| [History, payments and reporting](#data-money-and-recovery) | Read the original operation and ledger entries before retrying a projection. For a missing refund reply, [look up the merchant effect](../../hosted/server/src/payments/refunds.rs); don't submit another refund. | Reconcile the receipt, wallet and supplier valuation separately. Check [reporting scope](../roadmaps/HOSTED.md#h12--usage-reports-export-and-retention) and the [commercial evidence](../roadmaps/HOSTED.md#h17--end-to-end-paid-product-acceptance). |
| [UI, profiles and transfers](#interfaces-and-client-profiles) | Recover the host's operation or protected snapshot. Do not infer ownership from a visible card or erase the original on an unknown result. | Test the [two clients](CONNECTION_TRANSFERS.md#verification) separately, then the [installed profile](../roadmaps/DESKTOP.md#client-and-provider-acceptance). Shared controls cannot grant permissions. |
| [Server access, workers and storage](#hosted-access-and-operations) | Recover the transition receipt. Keep the old primary fenced during [restore](../../hosted/server/OPERATIONS.md#fence-an-isolated-restore); a worker cannot take over the vault. | Recheck the [listener](HOSTED_INGRESS.md#extending-a-route), [topology](../roadmaps/HOSTED.md#capacity-drill) and [recovery procedure](../roadmaps/HOSTED.md#h16--deployment-operations-and-recoverable-release) on the intended installation. |

## Trace a symptom

- **“I signed in, but the model is missing.”** Check the [credential type](CONNECTION_LIFECYCLE.md#connector-registry-and-grant-types)
  and follow [the route to visibility](#from-sign-in-to-a-usable-model).
  If the model appears in the key's catalog but not the application, inspect
  [profile projection](../../desktop/src-tauri/src/local_pool/profiles/catalog.rs)
  before changing discovery or rotation.
- **“There is only one candidate. Why did it wait?”** Distinguish the size
  of the final set from time spent evaluating routes, waiting for capacity
  and acquiring permission. Compare [attempt timings](CONTINUATIONS.md#attempt-telemetry-and-timeouts)
  with the [rotation rules](ROUTING.md#rotation-and-member-selection).
  A missing quota observation is not a measured zero.
- **“It streamed, then failed. Can it run again?”** Check the last physical
  attempt and what reached the caller. Only a proven non-send or rejection
  before execution, with no client output, can permit another candidate.
  An unknown outcome is not permission. Follow the [failure contract](CONTINUATIONS.md#continuations-errors-and-redaction).
- **“The price or charge is wrong.”** First identify the figure: local
  equivalent, supplier cost, customer hold or settled debit. For Hosted,
  compare the reserved tariff, physical attempt and terminal usage before
  investigating the projection. Never derive a debit from a UI total.
- **“Restoring a profile undid a later change.”** Separate automatic rollback
  from an explicit restore. The former must not replace a newer sign-in; the
  latter reapplies the saved connection. Check both with intervening edits
  and confirm unrelated settings and chats survive.

## Add a provider or sign-in method

First decide **what the new integration changes**. A new way to obtain a
credential is not a new wire protocol, a new scheduler or a reason to put
provider-specific logic in both hosts. Check the [current registry](CONNECTION_METHODS.md#sign-in-registry)
before adding another adapter.

| New input | Reuse first | What it does not grant |
| --- | --- | --- |
| Another login flow for the same issuer and grant | [AccountConnector and alternate flows](../../crates/relay-core/src/providers/connectors.rs) | A second capacity slot or wider model access |
| A personal login | `Target::Personal` in the registry | A pool route |
| A subscription account with its own model route | [Account adapters](../../crates/relay-core/src/providers/chatgpt/connector.rs) and [account runtime](../../crates/relay-core/src/runtime/build/accounts.rs) | Automatic membership or a customer offer |
| An API key or endpoint-bound grant | [Key contracts](../../crates/relay-core/src/providers/keys.rs), [partner grants](../../crates/relay-core/src/providers/partner.rs) and [source binding](../../crates/relay-core/src/sources/connector.rs) | Approval for a sibling endpoint, protocol or billing class |

For example, to support a new OAuth issuer on an existing Messages endpoint:

1. **Classify the grant.** Check the [connector references](../CONTRIBUTING.md#account-connector-references).
   Identify the principal, endpoint, renewal mechanism, allowed use and
   billing class. If only authentication is established, stop at sign-in.
2. **Implement the issuer once in Core.** Reuse [browser and device flow
   support](../../crates/relay-core/src/providers/partner/login.rs) where it
   matches. Bind the grant to the verified identity and destination. Register
   its target and [access policy](../../crates/relay-core/src/providers/access.rs).
   Cover cancellation, expiry, wrong identity, stale refresh and disabled access.
3. **Adapt persistence in each intended host.** Desktop owns [connection
   commands](../../desktop/src-tauri/src/local_pool/commands/connections.rs)
   and protected storage. Hosted separates [intake](../../hosted/server/src/transfers/partner.rs)
   from [vault grants](../../hosted/server/src/vault/grants.rs). Do not promote
   a descriptor, imported label or client request to a verified grant.
4. **Bind only the supported endpoint.** Reuse the existing Messages codec.
   Keep URL and authorization in the source connector, not a copied converter.
   Test one authorized request and a rejected cross-endpoint request with
   [synthetic dispatch fixtures](../../crates/relay-core/src/providers/keys/dispatch.rs).
   Include stream termination, a tool call and result, usage and failure cases.
5. **Qualify each host separately.** A Desktop conversion test does not enable
   Hosted. [Source preparation](../../crates/relay-core/src/runtime/build/sources.rs)
   binds one supplier wire. A [different client wire](CONNECTION_METHODS.md#hosted-client-and-supplier-protocols)
   requires its own qualification. Verify the actual host's key scope, offer,
   claim and settlement before advertising a new route. Track missing external
   registration or live acceptance in the [Desktop](../roadmaps/DESKTOP.md#future-connectors)
   or [Hosted](../roadmaps/HOSTED.md#qualify-one-additional-route) roadmap.

## Change an existing path

- **Protocol:** extend the [shared converter](PROTOCOLS.md#shared-conversion-architecture)
  rather than translating separately in each HTTP handler. Test native and
  converted paths separately, including unsupported fields, history, terminal
  errors and usage. Start with the [local matrix and its limits](../CONTRIBUTING.md#protocol-compatibility-matrix)
  before the [conversation acceptance checks](../../.agents/skills/relay-protocol-adapters/references/acceptance.md).
- **Rotation or quota:** put shared policy in Core and feed it host evidence.
  Test preview, reservation, cancellation, concurrent dispatch and restart.
  Do not add a second ranking rule in a UI list or a server worker.
- **Persistence:** append migrations. Review delayed writes, secret references,
  upgrade and recovery together. Keep [private data](../README.md#local-artifacts-and-private-data)
  out of fixtures and distinguish diagnostics from credential-bearing exports.
- **UI:** pass typed data and callbacks into a shared control. Keep app state,
  transport and permissions with each host. Exercise the same interaction in
  both clients, then test their intentional differences.

Finish at [verification](../CONTRIBUTING.md#verification) and
[Hosted checks](../../hosted/server/VERIFICATION.md#verify) as applicable.
Update the [owning contract](../CONTRIBUTING.md#documentation-policy) with the
change. Update this map when navigation changes, not after each test run.
