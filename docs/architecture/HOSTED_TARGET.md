# Hosted: target service architecture

This document defines the **target service**. An operator supplies permitted
capacity and sets retail prices. Customers fund a wallet, call models from
their own applications with Relay keys and inspect the cost of each request.
A future [Image Studio](#entering-studio-with-a-relay-key) would use the same wallet.
See the [Relay target architecture](README.md#target-architecture) for the
decisions shared with Desktop.

**Current scope:** a [restricted server](../../hosted/server/README.md)
and [server-backed web app](../../hosted/web/README.md) are implemented.
The local [funded request tests](../../hosted/server/tests/first_funded_request.rs)
exercise the shared core and PostgreSQL wallet; they do not qualify public paid access.
The [current modes](HOSTED_DEPLOYMENT_TARGET.md#service-modes-and-public-condition) do not include `live`.
For a runnable sequence, start with [the restricted controls](../roadmaps/HOSTED.md#funded-request-regression-checks),
not the target launch walkthrough.
For the current handlers, stores and test cases, follow the
[running server's request path](README.md#hosted-text-request).
Compare [local coverage](../roadmaps/HOSTED.md#local-coverage) with
[remaining release work](../roadmaps/HOSTED.md#remaining-release-work).

| To trace | Start here |
| --- | --- |
| A user or owner action | [Scenarios](#step-by-step-scenario-map) · [Browser routes](#navigation-and-screen-responsibilities) · [Screen design](HOSTED_WEB_TARGET.md#screen-inventory) |
| Who runs a generation | [Service roles](#service-shape) · [Account execution](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution) · [Additional hosts](HOSTED_DEPLOYMENT_TARGET.md#execution-on-additional-hosts) · [Auxiliary workers](HOSTED_DEPLOYMENT_TARGET.md#remote-body-workers) |
| Authority to act | [Identity](#identity-and-account-channels) · [Keys](#authentication-and-keys) · [Owner confirmations](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action) · [Desktop scope](#desktop-hosted-scope) |
| A model request | [Inventory](#pools-connections-and-model-access) · [Admission](#request-lifecycle) · [Continuation and recovery](#durable-continuations-and-restart-recovery) |
| A charge or correction | [Wallet and costs](HOSTED_ACCOUNTING_TARGET.md#customer-balance-and-provider-expense) · [Worked examples](HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks) · [Operator views](HOSTED_ACCOUNTING_TARGET.md#usage-and-operator-views) |
| A figure in a report | [Time windows](#overview-and-chart-layout) · [Metric definitions](#metric-and-money-semantics) · [Live updates and exports](#usage-model-and-key-interactions) |
| A deployment or change | [Deployment](HOSTED_DEPLOYMENT_TARGET.md#data-and-deployment) · [Capacity](HOSTED_DEPLOYMENT_TARGET.md#capacity-and-server-sizing) · [Contracts](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map) · [Open decisions](HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed) |

## Step-by-step scenario map

These scenarios follow one installation from setup to closure. The
[roadmap](../roadmaps/HOSTED.md#engineering-priorities) gives the order in which to build and test it.

| Scenario | Action and result | Owning packages |
| --- | --- | --- |
| SC-01 | **Install and establish ownership.** [Local setup](HOSTED_DEPLOYMENT_TARGET.md#owner-setup-and-readiness) initializes PostgreSQL and the vault and enrolls the first owner with a passkey. The owner may then add [Google, Telegram and 2FA](#administrator-sign-in-and-recovery) for admin sign-in. Customer sign-in, payment verification and recovery are configured separately. The installation starts in `setup`; registration, funding and inference are closed to the public. | H02, H03, H05, H07, H08, H15–H17 |
| SC-09 | **Turn a connection into an offer.** In [Connections](#from-connection-import-to-first-offer), the owner adds a supported account or API source directly, or confirms a Desktop transfer with its effective proxy. A new connection stays outside the pool until admitted in **Members**. **Pool → Model rules** manages catalog order, tariffs and publication. Source policy belongs to pool rotation settings. The owner tests the offer with allowlisted identities in `qualification` and opens `live` only after the [launch checks](#delivery-and-acceptance) pass. | H03–H05, H07, H09, H12, H15; H16/H17 for public opening |
| SC-02 | **Go from the landing page to a working client.** A visitor can inspect public prices without signing in. [Verified sign-in](#first-customer-request-walkthrough) creates or reopens one personal workspace and wallet. The customer chooses a granted model, tops up in **Balance** and issues a key in **Keys**; funding and issuance can happen in either order. Only a verified payment credits a top-up. The external client takes the inference base URL, Relay key and model ID; the cabinet does not send the generation. | H04, H06–H10, H12–H14 |
| SC-03 | **Execute and account for a request.** [Admission](#request-lifecycle) authenticates the key, checks the route and reserves a bounded amount at the saved tariff. The shared core leases physical capacity and needs a server acknowledgement before each provider send. Accounting [settles or releases the hold once](HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks); a lost response does not authorize another generation. **Usage** groups the net charge and observed tokens by request start, while **Balance** shows when the journal entry posted. | H01, H04, H07–H10, H12, H14 |
| SC-04 | **Explain a result or investigate a failure.** From **Overview**, a customer opens the matching **Usage** interval, inspects a request or exports the same filtered totals. The owner can use its [safe reference and attempt timeline](HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics) to distinguish a provider failure, missing evidence and pending settlement. Neither view can read prompts or replay the request. **Status** shows model observations, not a diagnosis of one charge. | H12, H14, H15, H16 |
| SC-06 | **Change the offer.** The owner [publishes a new revision](HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough) in **Pool → Model rules**. Increases can be immediate or scheduled; planned removals require advance notice. Existing holds keep their saved tariff and historical requests are not repriced. | H04, H07, H09, H12, H14, H15 |
| SC-05 | **Notify customers.** An owner may also draft a [service notice](#customer-notifications-and-delivery) in **Notifications**. Saving a draft sends nothing. Confirmed publication creates one in-app notice per eligible recipient; reading it changes only that customer's read state, not the tariff, balance or access. | H03, H06, H08, H12, H14–H16 |
| SC-07 | **Maintain and recover.** In [maintenance](HOSTED_DEPLOYMENT_TARGET.md#maintenance-and-recovery-walkthrough), the server refuses new dispatches and funding intents but drains or reconciles accepted work and still handles payment callbacks. After an isolated restore, reconcile money and reapply revocations before reopening. Closing Desktop is not a server shutdown. | H03, H05, H08, H10, H15, H16 |
| SC-08 | **Migrate or close the installation.** [Migration](HOSTED_DEPLOYMENT_TARGET.md#service-closure-and-migration-walkthrough) leaves only one installation authorized to dispatch, renew credentials or act on money. Permanent closure stops sales, accounts for remaining funds and preserves scoped receipts, exports and support under the reviewed retention policy. Changing mode does not erase obligations. | H03, H04, H05, H08, H12, H15–H17 |

The [screen inventory](HOSTED_WEB_TARGET.md#screen-inventory) specifies what
each tab can do. The [implementation contract map](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map)
owns the API, data and state transitions. The [scenario evidence checklist](../roadmaps/HOSTED.md#scenario-evidence-checklist)
defines how to verify the outcomes above, including failure and recovery.

## Specification before implementation

Define each contract once, covering ownership, failure policy and customer
meaning. Link to its owning section from other documents.

This guide and its [contract map](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map) define the target;
[the detailed delivery plan](../roadmaps/HOSTED.md#hosted-implementation-work-packages)
owns ordered work packages, dependencies and acceptance. [Core and Desktop](CORE_AND_DESKTOP.md)
describes the shared runtime. The [server guide](../../hosted/server/README.md)
describes the restricted installation.

Before implementing a work package, its specification must identify:

1. User/owner scenario, scope, explicit exclusions and dependency identifiers.
2. Existing code to reuse, new module/file names, callers and authority boundaries.
3. Every persistent entity and field: type, meaning, required/null/default behavior,
   key, uniqueness, index, tenant reference, sensitivity, retention and deletion.
4. Writes/readers, transaction boundaries, lock order, version checks, deduplication
   and recovery after interruption before/after each external effect or commit.
5. States and allowed transitions, actor/guard, terminal evidence, deadlines and
   the distinction between execution, accounting and customer presentation.
6. API method/path, authentication, permission, request/response fields, errors,
   pagination, idempotency, limits, compatibility and sanitized synthetic examples.
7. UI routes, controls, disclosure, loading/empty/stale/error/denied states,
   localization, accessibility and browser caching/logout behavior.
8. Configuration names, validation, secret delivery, deployment/version compatibility,
   migration, backup, rollback/roll-forward and operator recovery steps.
9. Audit and metric events, safe support diagnostics, threat/abuse cases, monitoring
   and how to detect a partial failure without exposing customer content.
10. Named positive, negative, concurrency, crash and compatibility checks, expected
    observable results and the evidence needed for acceptance.

Apply the list to the slice being delivered. The
[first in-process proof](../roadmaps/HOSTED.md#dispatch-regression-cases) has no
database, public API or money movement; it needs a trust boundary and observable
send counts, not a production schema or merchant. A slice that *does* introduce
persistence, an API or money must resolve those contracts before writing them.
Use the [decision register](HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed) for
unresolved facts. A design decision and a passing implementation test are separate gates.

Trace each scenario from the screen action through server authorization, the
transaction and any external effect, to the result and recovery check. If one of
these disagrees with the contract, correct the owning section and its test plan
together. Design approval does not establish provider permission or prove a restore.

## Decision

Build a multi-user service around `relay-core` as a **modular monolith**:
one versioned backend with separately runnable roles, initially on one host.
Split supervision where a restart must be isolated, not one network service
per module. PostgreSQL owns durable Hosted decisions; provider secrets use
protected storage with keys outside the database.

Keep the source in the existing `zenith-relay` repository. The default landing page
and customer cabinet are a separate `hosted/web/` application with their own build/tests
and optional deployment artifact; operators can instead connect their own site.
See [application boundaries and deployment choice](#one-repository-and-deployment-choice).

Reuse the existing protocol, routing, scheduler, and stream semantics. Do not
fork the codec engine or scatter Hosted-mode conditions through Desktop.
Use the [Hosted server](../../hosted/server/README.md) and the
[implementation map](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map) for component boundaries.
The retired personal-server runtime is removed; Hosted is a separate implementation.

### First release and commercial model

The first public release is a complete paid product, not an administrator-panel
demo. The operator supplies account/API-provider capacity; customers buy model
token usage through Relay keys, not provider credentials or ownership of an
account. Provider quota limits available supply; it is not a fungible customer
token balance. Customers see model tariffs, their money balance, limits, usage,
and charges. Never promise unlimited capacity or sell unverified quota estimates.

ChatGPT is the target initial account family, not a claim of permission to
sell that capacity. If it cannot qualify, an API-source-only offer requires
an explicit change of launch scope. Claude and other account families are
subsequent connectors, introduced into Desktop and server together through the
shared lifecycle. A generic Messages endpoint is not a Claude subscription
connector. Each family must qualify its own sign-in/import, token renewal,
entitlements, quota, execution, usage, recovery, and commercial permission.
Customer Google/Telegram sign-in is separate from these upstream credentials.

The target product is multi-provider, not a ChatGPT-only pool. The initial
qualified family limits launch support, not the domain model. Keep provider
account family, issuing client/sign-in method, API source and model publisher
distinct. Additional families reuse shared lifecycle and scheduling contracts;
they do not masquerade as Codex/SIWC/BPS connections or introduce a second engine.
Quota is a shared concept for subscription accounts; its units, scope, windows
and observation methods are provider-specific. Missing quota telemetry means
unknown, not no quota or unlimited capacity. Additional/manual quota resets and
reset credits are optional capabilities, separate from normal quota renewal.
Authentication methods and credential renewal follow each provider's qualified
connector contract, not a common ChatGPT credential shape. Subscription expiry
and transfer support also remain connector-qualified.

Public release includes customer registration/sign-in, account recovery, model
catalog and prices, payment/top-up, scoped request keys, working inference,
usage/receipts, owner management, support diagnostics, and tested operations.
Implementation milestones can be private and incremental; none alone satisfies
this release definition. Customer BYOK charging, account resale, subscription
bundles, and a marketplace are not part of this first offer.

## Product boundaries

- Website and Telegram are clients of one identity/account API, not separate
  balances, user registries, payment truth, or key logic.
- Applications call inference directly with scoped keys. Desktop can open the
  [same Hosted owner panel](#desktop-hosted-scope); it is not an inference hop.
- Capacity is explicitly platform-shared, workspace-private, or shared by grant.
  Importing a credential does not make it public or commercially usable.
- Provider/product permission, region, credential type, and supported billable
  usage must be reviewed before offering a shared paid route. Working personal
  subscriptions or BYOK keys are not permission to pool/resell them.
- Hosted owns its database, credentials and inventory independently of
  Desktop's local store and any other service. Local qualification uses
  synthetic customers and separate test credentials and funds.
- No identity spoofing or sharing concealment.

## Service shape

The roles below share contracts, not unrestricted access to each other's
data. The browser submits a change; only committed policy governs dispatch.

| Module | Owns |
| --- | --- |
| Identity/workspace | People, linked identities, sessions, ownership, membership |
| Management | Operator pairing, configuration revisions, audit, transfers |
| Inference | Key authentication, grants/admission, `relay-core`, streams |
| Catalog/grants | Public model projection and exact runnable route access |
| Accounting | Tariff snapshots, reservations, journal, settlement/payments |
| Usage | Logical requests, physical attempts, safe user/operator reports |
| Account runtime | Private account inventory, serialized renewal and the exact authorized upstream account attempt |
| Vault and background jobs | Protected source bindings, bounded maintenance, payment and request reconciliation; no independent authority to retry a generation |

Inference does not depend on a running Desktop, website, Telegram client or
owner session. The first commercial deployment must also tolerate a compatible
management-only restart while serving [account traffic](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution).
That requirement does not cover loss of the host, database, edge or account
runtime, or a change requiring [installation maintenance](HOSTED_DEPLOYMENT_TARGET.md#maintenance-and-recovery-walkthrough).

## Ownership model

A user is a person; a workspace owns keys, connections, pool policy, grants,
usage, and a wallet. Registration creates a personal workspace. Staff/operator
roles are distinct from workspace membership; collaboration roles can wait.
A grant permits access but cannot override provider entitlement, route features,
physical quota, or health.

Tenant records carry `workspace_id`; references use tenant-scoped composite
foreign keys. Server-side action authorization is mandatory even with RLS.
Workspace context is transaction-local and never trusted from request JSON.
Private credentials cannot be listed, exported, or used across tenants.
Ownership transfer is audited, not a label change.

### Owner and customer permissions

The installation owner controls platform capacity and commercial settings.
Start with explicit owner and customer roles; do not invent a partially enforced
staff role. Delegated operators require a separate action-permission matrix before
being enabled. Workspace ownership never confers installation ownership.

| Action | Installation owner | Customer |
| --- | --- | --- |
| Add, inspect, reauthenticate, disable, park, trash, restore, or remove platform connections | Yes, audited; secret-bearing actions require fresh verification | No |
| Edit pool membership/order, routing, proxies, model enablement, reasoning/context/tier rules and prices | Yes, using the shared revisioned validation | No |
| View active model/member work and platform-wide redacted usage | Yes | Only own requests, limits and usage; no upstream inventory |
| Issue/revoke request keys | Audited restriction or emergency revocation of a customer's key; no issuing, revealing or replacing secrets on the customer's behalf. Use a separate customer session for own keys | Own workspace only |
| Manage identity methods, payments, tariffs, limits and security | Yes; privileged changes require fresh verification | Own linked identities, sessions and account settings only |
| Credit, refund, or adjust a wallet | Through the accounting journal with actor/reason/reference | Request a top-up/refund; never choose a journal credit |
| Read/export provider secrets | Explicit confirmed operation, fresh verification, no-store and audit | Never |

Suspension blocks new requests and key issuance without deleting financial
evidence. Revocation is checked at admission; cancellation of already dispatched
work is explicit and cannot imply zero provider expense. Customer deletion follows
the retention policy, not a cascading deletion of requests or money records.

### Operator interface and customer cabinet

The Hosted web owner panel preserves the current local-pool controls and
semantics, not a simplified replacement. Desktop embeds that same owner panel;
its [paired-device permissions](#desktop-hosted-scope) are separate.
The server-side interface has no local application launcher/profile attachment.
Preserve Desktop Computer-mode application integrations and LAN access.

| Area | First-release responsibilities |
| --- | --- |
| Overview | Rolling platform statistics including posted customer charges; drill into Usage or a specific blocker. |
| Connections | API sources, proxies and trash/recovery, plus accounts and automations where supported. Edit an API's purchase rates and selling prices together. Saving a source keeps it in inventory. |
| Pool | Members: admission, member settings, active work and rotation. Model rules: display order, tariffs and publication. |
| Usage | Investigate a logical request, attempts, timings and settlement. Physical expense is separate from the customer's charge. |
| Notifications | Draft, review and publish an in-app service notice; inspect delivery. |
| Referrals | Review payout requests and record externally completed payouts. |

Setup, owner security, paired devices, support cases, refunds and audit have
[contextual entry points](#owner-browser-navigation). These are privileged
operations, not additional everyday destinations.

Parking means removing pool membership while retaining the connection and its
protected credentials; disabling, draining, trashing and permanent removal remain
different actions. Drain fences new dispatch/refresh owners before destructive
changes; in-flight outcomes must not resurrect a removed connection. Price edits
create a new tariff revision and never rewrite already reserved requests.

For [static API sources](../../hosted/server/SUPPLY.md#api-source-lifecycle),
the revisioned lifecycle retires physical bindings and check attempts on park,
trash or restore without changing secret slots. A published offer retains its
anchor and tariff and can route through other already admitted compatible
supply. A hold pins binding IDs; fresh evidence and a separate admission can
qualify a restored source only for new holds.
Permanent removal requires drained trash and [owner confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action). It
revokes both secret slots in the same transaction as the receipt, keeping
historical references and existing settlement. Vault cleanup is separate;
an older backup must remain fenced until removals are reapplied.

Per-member model policy belongs to the saved source and exact model ID, not
an inventory or tariff revision. Owners can edit current provider-listed models
before admission as well as checked supply. A confirmed batch pins the
qualification scope, source lifecycle and model-policy revision and revalidates
its model IDs. Blocks survive catalog refresh, rechecks and readmission.
They filter text supply at reservation and image offers at planning, with
both checked again under the physical-source lock at dispatch. Price inputs
and permits already committed stay unchanged.

Active counts come from current runtime ownership, not requests started in the
last minute. Display logical requests separately from physical attempts/queued
work; show timestamp and stale/unavailable states rather than a fabricated zero.
Read-only dashboard refresh must not probe providers or rebuild the runtime.

The customer cabinet contains sign-in/linked identities, available models and
prices, balance/top-up/receipts, API keys and connection instructions, own usage,
sessions and support. It does not expose operator pool controls. A user-labelled
request means the authenticated key's assigned user, not a name supplied in JSON.

### Desktop Hosted scope

**Relay Hosted** restores a valid session without prompting or shows the server
connection form. **Sign in** opens the owner panel in Relay. When the server is
unavailable, the visible form retries with backoff without requesting a passkey.
Editing the address cancels the retry. Selecting **Relay Hosted**
again returns to the connection form without signing out. Appearance follows Desktop.

The embedded pane uses the same Hosted pages and APIs as the browser. It has no
Tauri commands. Its profile is isolated by server origin, including the port.
Authentication and certificate validation stay in the WebView. Only a verified
owner session supplies the sidebar sections. The pane follows Desktop appearance.

WebView2 prompts for a passkey and shows the second factor inline. WebKit uses
the server's full sign-in form, including configured alternatives to passkeys.
The WebKit bridge accepts only typed presentation state from the selected
server's admin pages on a per-view channel. Older macOS versions without
separate persistent WebKit data stores use a temporary profile.

On Windows, a local or remote HTTPS owner panel can register a separate
installation key. Registration and revocation require owner confirmation.
The private key stays in Desktop's protected store, scoped to the origin and
installation. This proves possession of a key, not hardware or binary integrity.
Pairing, a client header and a WebView capability flag never authorize secrets.

In strict mode a provider operation requires the owner session, CSRF and a
one-use signed challenge (at most 60 seconds) over the server, installation,
grant, method, path and exact request bytes. The form uses a temporary private
pane. Only its intercepted callback for the approved attempt may be signed.
Hosted exchanges and stores its own grant. A failed pane or missing callback
approval retires the attempt. If a submitted callback loses its response, the
panel checks the original attempt instead of submitting the callback again.
An unavailable required window
route stops sign-in; no server proxy secret is sent to Desktop. Startup cleanup
of temporary profiles requires a disposable marker, released lease and no
live WebView using the directory.

The browser retains owner and customer login, ordinary management, quota and
pool controls. Only the embedded owner pane offers provider sign-in, including
reauthentication, linking a new method and signing in for quota. The browser
shows authorization failures as status text, can switch saved methods and
offers file import/export where the workspace permits it. This is a UI
distinction, not an API authorization check. Strict mode denies provider credentials, secret notes and
credential transfers without installation approval, including at the separate
upload worker. External device flows and legacy paired copies are unavailable
in this mode. Installation trust never enables a disabled workspace feature.

Paired-device operations are separate from the embedded owner session.
The target device console exposes only the sections and actions granted:

| Area | Desktop responsibility |
| --- | --- |
| Overview | Server-wide request/token/error statistics, generation speed and pool availability; distinguish active logical requests from physical attempts and show stale/unavailable data honestly. |
| Usage | Server-wide request history with period/model/status filters and safe request/error details; no separate customer pages or customer-account administration. |
| Connections | Inspect approved inventory and prepare supported transfers for separate owner approval. |
| Pool | Inspect membership and prepare inclusion/removal. The owner confirms the reviewed change. |

Existing pairings
can be checked or forgotten on the connection screen and do not unlock owner
navigation.
Sections without a grant do not request server data.

Here an account means a provider connection, not a Hosted customer identity.
Saving a connection does not silently admit it to the pool. Removing membership
retains the saved connection and its protected credentials; it is not deletion.
Advanced routing/model policy, prices and other pool configuration remain in the
web owner panel rather than expanding these basic Desktop controls.

Customer creation/list/detail/administration, customer balances and keys, payments,
refunds, tariffs, installation/security settings and service administration are
owner-panel surfaces. They are not part of the device console.
This boundary does not remove the customer's own key/balance controls from the
separate web customer cabinet.

**Connection and authority.** The operator selects a server and completes explicit
owner-approved device pairing. Show the active server identity before reads or
mutations. Grant only the approved overview/usage/connection/pool operations,
with bounded lifetime and revocation; owner identity is not a blanket admin grant
to the paired device. The backend enforces the allowlist on every request, including
direct calls to excluded customer, key, money and settings endpoints. Preserve
revision checks, fresh verification and audit for permitted mutations; hiding
navigation alone does not establish the boundary.

**Local separation and transfer.** Switching modes neither uploads local accounts
nor replaces local profiles, and does not stop the local API. Adding a local
connection to the server requires selection, a source/destination preview and
explicit confirmation under the [transfer contract](#local-and-hosted-pool-transfer).
Preserve credential ownership, recovery and unsupported-family checks; do not
invent automatic synchronization or source deletion. Inference runs on the server
and remains available when Desktop is closed.

**Implemented boundary.** The [Desktop form](../../desktop/frontend/src/features/relay/pages/hosted/HostedConnection.tsx)
accepts a server origin for owner sign-in and can check or forget an existing
pairing. It has no invitation input for new device enrollment. The device
protocol binds one installation to `connections.read` and optionally
`overview.read`, `usage.read` and a pool-review grant. The
invitation fixes the selected permissions; approval must match it. Existing
pairings keep their original grant. Native code keeps the device secret in the
OS credential store and sends it only to the reviewed origin. The server
checks installation, owner authority, expiry and the specific grant on each
read. **Forget** is local; **Revoke** ends the grant on the server.

Overview shares the local summary and chart layout but reads only server data.
The paired device offers the three [rolling windows](#overview-and-chart-layout),
not the owner's All time view. Requests and measured input/output are grouped by request start;
queued/dispatched work and in-flight attempts describe current activity, not a
period total. Usage exposes a bounded
history with safe request details, not the owner's diagnostic or financial DTO.
Neither read contacts providers or extends the grant. In compatibility mode a [paired device](../../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices)
can also prepare a [separately approved static source copy](../../hosted/server/SUPPLY.md#copy-desktop-api-sources). With the optional
grant, Desktop [prepares one pool review](../../hosted/server/SUPPLY.md#change-pool-membership-from-desktop)
at a time. The web owner confirms the reviewed device and source
snapshot. Inclusion admits only current exact-model checks; exclusion uses
the existing park transition. Neither operation accesses provider secrets or
changes prices or publication.

Pool capacity is a point-in-time count of distinct admitted sources in the
active scope. Ready means at least one current published, compatible route can
fit its published request bounds and is not blocked or busy. Occupied sources
are counted separately. This is known scheduling state, not uptime or a probe.
Outside an active scope the pool metric is unavailable.

Overview speed divides the sum of visible output tokens after the first token
by the sum of observed first-to-last text-delta durations. Include only paced
streams with a matching successful terminal, final output usage and explicit
reasoning count. Mixed output, buffered bursts and relay-imposed waits between
text chunks do not supply samples. A rolling window groups samples by
terminal observation time, shows the sample count and leaves speed unavailable
when none qualify. The last 30 days of samples contain only timings and counts,
not text or customer identifiers in the Desktop response. Reading the snapshot
does not claim capacity or send inference. `/device/overview/series` uses the
same `overview.read` grant as `/device/overview/metrics` and `/device/overview`.
Desktop shows only totals if the server lacks the series endpoint.

## Reference-derived implementation decisions

Implement the selected patterns and failure cases in Relay's own frontend and
runtime. Qualify money, security and protocol behavior against Relay's contracts
and official provider specifications; upstream implementations supply reference
patterns and tests.

### Pinned reference inventory

Use these immutable snapshots for reproducible comparison. The source locations
identify what was inspected, not files approved for copying. Re-check a changed
revision and its applicable notices before using any additional source.

| Reference snapshot | Inspected source areas | Selected value and license review inputs |
| --- | --- | --- |
| [New API](https://github.com/QuantumNous/new-api/tree/603a5ceb55908cc24b509aca2caa6fc956c9958c) | `web/src/features/dashboard/`, `wallet/`, `pricing/`; `service/billing_session.go`; `model/quota_reserve_test.go` | Customer journey, usage dimensions and reservation failure cases. Review AGPLv3 `LICENSE` and the UI attribution requirements in `NOTICE`; no frontend import. |
| [Sub2API](https://github.com/Wei-Shaw/sub2api/tree/8f2cbb53d9d1c40e1865b07ac460571f7d4c48de) | `frontend/src/views/admin/ops/`; `backend/internal/service/ops_errors.go`, `billing_inflight_reservation.go` and its tests | Account operations, error drill-down and long-running reservation lifecycle. `LICENSE`/README declare LGPL-3.0-or-later; also review the README commercial-operation disclaimer before any code reuse. |
| [LiteLLM](https://github.com/BerriAI/litellm/tree/8d2e7dca263fe91b5c28900ac4f322a5c47a4124) | `litellm/proxy/management_endpoints/key_management_endpoints.py`; `ui/litellm-dashboard/src/app/(dashboard)/budgets/` | Key policy and budget usability. Root `LICENSE` distinguishes MIT material from the separately licensed `enterprise/` tree; do not assume a documented feature is MIT-licensed. |
| [Bifrost](https://github.com/maximhq/bifrost/tree/2ec9294bbcc7454e3e445ce36eea93c04edaeba5) | `ui/app/workspace/agent-logs/views/agentLogDetailsSheet.tsx`; `plugins/logging/contentpolicy_test.go`; `framework/logstore/contenthidden_test.go` | Correlated request detail and tests separating content retention from visibility. Review root Apache-2.0 `LICENSE` and applicable dependency notices; no imported UI or logging defaults. |
| [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/tree/3f0cef010e4ad20279500e6b0f18060b6f3f37cc) | `sdk/cliproxy/auth/conductor_cancellation_test.go`; `internal/runtime/executor/codex_executor_retry_test.go` | Cancellation, quota/capacity classification and transport-specific test scenarios. Review MIT `LICENSE` and file/dependency notices; not a replacement engine or provider specification. |

### Selected patterns and owning packages

1. **Complete customer workflow — New API; H12/H13/H14.** Adopt the functional
   progression from overview and authorized prices to a scoped key, usage detail
   and billing history. Preserve one time/model/key filter context between charts,
   tables and bounded exports. Current wallet/active counts remain independent of
   historical filters; missing coverage, pending charge and empty data are distinct.
   Use the Balance and Security sections of `/app/profile`. Implement this with
   the [original Relay design](#original-relay-design), not source page components.
2. **Operational drill-down — Sub2API; H07/H12/H15.** Connect current model/account
   availability and concurrency to scoped error trends, request/attempt detail and
   permitted operator actions. Saved, parked, disabled, draining and removed remain
   separate states. Account quota exhaustion, model capacity and transient limits
   must not collapse into one broken-account label. Display stale/unknown evidence
   honestly; opening a dashboard never probes or refreshes credentials implicitly.
3. **Understandable key policy — LiteLLM; H09/H14/H15.** Present key name, assigned
   user, expiry, permitted operations/models and effective limits together. Explain
   units, scope and reset semantics; distinguish a period spending budget, request/
   token rate limit, concurrency ceiling and current wallet funds. Keys cannot
   multiply their workspace budget. Server-side admission owns enforcement, and a
   UI estimate or cached counter cannot authorize spend. Enterprise team hierarchies
   and additional roles are not introduced by this comparison.
4. **Correlated, privacy-safe diagnostics — Bifrost; H12/H14/H15/H16.** Follow one
   authorized request reference from the customer explanation to the
   [owner API's event timeline](../../hosted/server/OPERATIONS.md#owner-usage),
   component health and current settlement state. Distinguish
   execution outcome from accounting outcome. Metrics, logs and reports derive from
   the same identifiers and evidence; absent events are not an invented root cause.
   Hidden content is not deleted content. Follow our [data policy](HOSTED_ACCOUNTING_TARGET.md#initial-data-policy)
   and [diagnostic contract](HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics), not a reference's
   default payload retention or client-controlled logging switches.
5. **Failure-oriented connector qualification — CLIProxyAPI; H01/H07/H10/H11.**
   Adapt the scenarios, not assumed provider behavior: quota versus capacity,
   cancellation while waiting for ownership, refresh/removal races, transport
   failure before/after send, streaming terminal evidence and continuation identity.
   Qualify only advertised transports/capabilities. Run them against Relay's shared
   core and synthetic fixtures; ambiguous execution or visible output never becomes
   permission to retry on a new account. Use official contracts where available
   and separately identified observed evidence for account-specific transports.

The following checks make the adopted patterns executable requirements. Extend
the existing package tests.

| Required case | Owning packages | Expected proof |
| --- | --- | --- |
| Parallel keys and a stale/missing cache | H04, H09 | One durable workspace balance/budget; a cache snapshot or unavailable optional cache cannot bypass the required PostgreSQL reservation or permit a duplicate debit. |
| Long stream, cancellation and delayed settlement | H03, H09, H10 | Lease/timeout expiry alone cannot free money while execution/accounting remains unresolved; duplicate completion closes the same operation at most once. |
| Quota exhaustion versus capacity/rate limit | H01, H07, H10 | Correct source/model classification without unjustified credential disablement; alternate dispatch still needs proven pre-execution rejection/not-sent and no client output. |
| Cancelled ownership wait or late refresh | H01, H07 | No leaked gate, stale credential resurrection or new dispatch by a revoked owner; unrelated eligible work remains live. |
| Chart/detail/export and wallet reconciliation | H12, H14 | Same authorized dimensions and coverage; changing history filters cannot change the current wallet, and unknown/partial usage is never shown as zero-cost evidence. |
| Error detail with forbidden content | H12, H14, H15, H16 | Synthetic secrets/markup/customer content cannot appear in routine logs, UI, exports or support copy; authorization and expiry apply to every detail lookup. |

### Reuse and acceptance boundary

For each selected pattern, the owning package records: the pinned reference and
relevant files, the problem it solves, Relay's adaptation, contract differences,
affected callers/data boundaries and named acceptance tests. H00 reviews this
mapping; H17 verifies the resulting behavior.

Default to Relay-owned implementation of these requirements, reusing our core and
existing suitable utilities. No imported gateway, Go/Python sidecar, mandatory
Redis, external analytics store or additional billing service is introduced by
this reference inventory. Keep the recommended first-production stack unchanged.
Before adapting an upstream fix, establish whether its failure is possible in
Relay and add the applicable regression case. Language/runtime-specific workarounds
are not portable requirements; Rust does not by itself prevent incorrect async
ordering, duplicate accounting or unsafe retries. Record an already-excluded case
as such rather than adding redundant machinery. Source comparisons do not establish
a better scheduler, lower latency or higher provider cache-hit rate.
In particular, an optional reference implementation's fail-open in-flight cache
reservation is not our durable financial admission contract.

If an isolated non-visual source reuse is later proposed, identify its exact files/
revision, dependencies and rights holders; review applicable licenses, retain
notices, and handle it as third-party material under [CONTRIBUTING.md](../CONTRIBUTING.md#license-and-contributor-agreement).
Do not describe it as newly authored/assigned Relay code. Upstream access and
commercial permissions remain separate HD-01/HD-02/HD-09 launch decisions; an open
source license or working connector does not close those decisions.

## Customer website

This section specifies the planned first-release customer website. A customer registers,
funds access, obtains connection credentials, understands usage and manages their
account without installing Desktop. Operator controls have their own interface.
Implementation slices are tracked in the [Hosted roadmap](../roadmaps/HOSTED.md#customer-website-implementation-slices).

### Frontend application boundary

Build the default Relay site and cabinet as the `hosted/web/` application
inside the existing `zenith-relay` repository, against the Hosted API. It is the
reference client for [operator installations](#public-source-and-operator-installations).
Keep the Desktop application independent.
Reuse transport-independent Relay formatting, i18n, accessible interaction and
chart utilities where suitable; do not inherit Desktop page layouts/styles or
import Tauri commands or local account state. The backend must also support an
operator's own website without deploying the default web application.

### Original Relay design

This contract defines routes, permissions and data meanings, including for
custom sites. Branding changes presentation, never authority. For the
default site follow the [product brief](../../hosted/web/PRODUCT.md),
[design system](../../hosted/web/DESIGN.md#overview) and
[screen flows and review cases](HOSTED_WEB_TARGET.md#design-handoff-and-acceptance).
Keep Desktop independent.

### One repository and deployment choice

The repository contains Desktop, `relay-core`, `hosted/web/` and `hosted/server/`.
The web package has its own manifest, build commands and tests. Separate
builds and deployment do not require separate repositories. A normal backend build
or installation must not require building or running the default website.

Keep the customer frontend replaceable, not embedded as a mandatory part of the
server executable. It is our maintained, community-contributable reference client;
operators can use it or implement their own website/cabinet against the same API.
Shared repository ownership lets API and client changes be reviewed and tested in
one change, without allowing frontend imports of backend business logic or secrets.

| Owner | Responsibility | Must not own |
| --- | --- | --- |
| Backend/core modules in `zenith-relay` | Shared engine, Hosted backend, customer API/schema, identity, catalog, accounting and backend operations | Customer HTML/theme implementation or an obligation to run the default frontend |
| `hosted/web/` application | Default landing, API guides, policy pages, optional Image Studio, customer and owner UI, typed API client and independent artifact | Database access, wallet calculation, provider secrets, authentication verification or a second backend |
| Installation configuration | Chosen frontend, domains, branding, legal/support links, registered login/payment integrations and pinned compatible artifacts | Changes to shared authorization, money or request-execution rules |
| Operator's custom website | Alternative customer presentation using the documented Hosted customer API | Direct access to the database, vault, operator management credentials or private engine interfaces |

An operator using a release or building a fork has the same two frontend deployment choices:

1. **Default website:** install the backend and a pinned compatible web artifact
   built from `hosted/web/`, configure the domain/branding and integrations, then use the
   included landing page and complete cabinet. The published artifact works without source edits.
2. **Custom website:** install the same backend without the default web artifact;
   connect the operator's frontend through the published customer contracts. The
   backend has no runtime/package dependency on the web application. Uninstalling or
   replacing frontend assets does not delete accounts, balances, keys or history,
   stop reconciliation workers or change inference routing.

An operator can also retain an existing landing page and link to the default
cabinet; that is composition of these paths, not another identity/wallet system.
Custom navigation may differ, but authorization, charge disclosure, recovery and
other required customer capabilities do not become optional. The full cabinet
specification below remains the acceptance baseline for the default distribution.

### Neutral branding and configuration

The stock site defaults to **Relay** and reads the operator's
[name and logo](../../hosted/server/README.md#name-and-logo) from installation
configuration. It uses the same identity in the browser tab,
public pages and both cabinets. Other installation-specific presentation and
integration settings belong in documented, validated configuration:

- Theme tokens, default locale and landing-page copy/assets need useful neutral
  defaults rather than an empty UI.
- Public hostname/base paths and support, help, status, privacy and terms links;
  required commercial/legal details are completed by the operator before launch.
- Presentation of available login/payment methods from backend capabilities;
  a branding setting cannot enable an unconfigured integration.

Prices, enabled models, grants, money, payment status and usage remain server-owned
data, not editable website constants. Public runtime configuration contains no
client secrets, merchant keys, management credentials or customer data. Use typed
configuration and static assets, not arbitrary operator-provided executable HTML/
JavaScript. Validate link schemes and escape rendered text. A custom implementation
can own its presentation code without turning the backend into a theme/plugin host.

Use the explicitly configured same-origin customer API and integration endpoints.
Missing or incompatible configuration fails clearly, without an automatic fallback
to another deployment. Preserve provenance, license and attribution notices when
reusing code; configurable branding does not remove those obligations.

<a id="public-web-and-private-operator-deployment"></a>

### Public source and operator installations

Hosted Relay is a public, self-hostable system. Operators can run an upstream
release or fork the repository, change the web client or server, and build and
run their own service under the [project license](../../LICENSE). A downstream
change does not need an upstream merge to ship.

Each operator owns their domain, customer accounts, provider connections, payment
integration and data. A fresh installation starts with its own owner and stores,
and uses only explicitly configured integrations. The public release builds
and runs without any operator's private services, source or data.

| Surface | What ships in public Relay | What belongs to the operator |
| --- | --- | --- |
| API connection guide (`/docs`) | Explain how to choose an offered protocol/model, create a Relay key in **Keys**, configure the external client and find the request in **Usage**. Examples use placeholders and this installation's inference URL. | Domain and support destination. Advertise only this installation's models, protocols and prices. |
| Policies and support (`/legal`) | Provide a document layout and navigation for privacy, terms, payments/refunds and support, readable before sign-in and checkout. | Publish reviewed text or links for the actual seller. The public template is not a policy; missing required disclosures block paid opening. |
| Image Studio (`/studio`, when offered) | Provide an optional image client. Offer Generate only for an authorized, priced image operation; expose editing, uploads or masks only when supported. | Enable the qualified offer. Studio uses the same workspace, wallet, limits and Usage as external clients; it has no separate balance or merchant. |
| Brand and payments | Neutral assets, [payment method builder](HOSTED_ACCOUNTING_TARGET.md#payment-method-builder), server adapter contract and checkout. | Own branding, legal copy and merchant accounts. Credentials are write-only or supplied by deployment secret reference; never include them in source, API responses or public configuration. |

Ship reusable, redistributable defaults. Keep private operator code, migration
tools and cutover plans in a separate private codebase, not a branch of the
public repository. Keep credentials, customer records and backups out of Git.

### Entering Studio with a Relay key

**Target only.** The [server](../../hosted/server/src/http.rs) returns
`studio_enabled: false` and the [web client](../../hosted/web/src/api/public/publicConfig.ts)
requires that value. An image API offer does not enable a Studio page.
Public information (`/`, `/#pricing`, `/docs`, `/legal`, `/status`) requires
neither sign-in nor a key. The proposed Studio flow is:

1. Open the tool. Without a valid customer session, go directly to `/login` and
   return to the validated tool path after sign-in. With a valid session, skip login.
2. Choose one of the customer's eligible keys by name and masked prefix. If the
   account has no keys, replace the picker with **Create key**, linking to
   `/app/keys`. The cabinet requires sign-in, not a pre-existing key. Only explicit
   confirmation there issues a key. The customer stays in **Keys** after creation.
   When they return to Studio themselves, they select the key without pasting its secret.
   A failed key lookup is not an empty list. Creating a key cannot restore a missing model grant.
3. Choose an eligible model, review its rate and explicitly submit. Only submission
   can reserve funds or dispatch. The Studio handler requires the customer session
   and CSRF protection, resolves the selected nonsecret key ID within that workspace
   and enforces its live scope and limits through normal Hosted admission. A
   revoked, expired or foreign key cannot dispatch; never substitute another key.
   Public inference endpoints still require their normal inference credential.

Studio is optional per installation. Before enabling it, qualify the Studio
handler under HD-08, the image tariff and reservation bound under HD-06, and
the receipt in Usage against the selected key. After a lost response, check
execution and charges by request reference; do not promise to recover the
image or generate it again automatically. Keep prompts, uploads and results
out of browser persistence and diagnostics.

### API compatibility and fast deployment

The Hosted backend owns a versioned customer API/schema for session, catalog, keys,
wallet, payments, usage and safe reports. Publish that contract with supported
versions and synthetic examples so another frontend can integrate without importing
backend code. It is a dedicated Hosted contract. The default web
client uses that same public customer contract, without privileged shortcuts or
private endpoints available only to the default frontend.

Initially publish separately built backend and web artifacts from the same tested
Relay release/revision; separate packaging does not require a second release cadence.
Record their API compatibility and qualify supported mixed-version pairs before
allowing independent upgrades or rollback. Detect incompatible contracts/capabilities
with an actionable error; never substitute fabricated data or silently change monetary meanings. Backend
updates need regression coverage against the supported default web versions and
customer-contract tests applicable to a custom client. Customer API/schema changes
run the relevant backend and web checks together; path-filtered CI must not skip
client compatibility merely because only backend files changed.

Supply an installation recipe that pins a supported backend/frontend pair and
offers the default web artifact as an optional service/static deployment. Keep
backend/data/worker services independent of this choice. Use separately built,
versioned static or container artifacts from the same repository, not a Git
submodule or a requirement to compile the frontend from source on the server.

The recommended production topology remains same-origin behind Caddy: route the
registered API paths before default/custom web assets. Independently deployed
applications do not require cross-origin browser requests. Preserve the existing
session, CSRF, origin and passkey boundaries; do not enable wildcard credentialed CORS or shared
parent-domain cookies to make a custom site work. An actually cross-origin setup
needs its own explicit supported authentication/origin contract and acceptance,
not an arbitrary API URL entered into an untrusted webpage.

### Community workflow and web acceptance

Make `hosted/web/` a clear contribution area in the existing repository: app-specific
README/quick start, local development with synthetic fixtures, configuration
reference, compatibility information and tests. Reuse the repository's contribution,
security-reporting and release policies.
Community pull requests can improve layouts, accessibility, translations, charts
and client integrations; coupled API changes are reviewed in the same pull request.
Preserve the existing license and applicable attribution notices. A shared source
repository never weakens backend trust or accounting boundaries.

Use normal reviewed changes and pinned releases, not live installation of arbitrary
community scripts/themes. No new marketplace or plugin system is required. Before
the default website is accepted, demonstrate that:

- A clean installation obtains a usable landing page/cabinet from released artifacts
  with documented operator settings, without source edits.
- The configured domain/brand works without unconfigured URLs, login registrations,
  tracking, support destinations or payment assumptions leaking into the deployment.
- The backend works with a minimal independent test client when the default website
  is absent; replacing assets preserves wallet, key, session and usage ownership.
- Both integration paths enforce the same customer isolation and financial contract;
  a frontend change cannot broaden grants, create credits or reveal provider inventory.
- Supported release pairs, incompatible-version errors, upgrades and frontend rollback
  are tested without rolling back database state or weakening backend policy.

Develop `hosted/web/` inside Relay with the [original Relay design](#original-relay-design).
Review provenance for first-party ports and reusable dependencies; do not import
third-party reference-project pages/assets. Review source/assets, examples,
build configuration and release artifacts for secrets, customer data and
unconfigured external integrations before publication.

### Deployment origin

The operator configures the installation's HTTPS origin through
`server.public_origin`; no particular domain is part of the product contract.
The default website and a custom website use the same Hosted API and authorization
rules. An operator can set branding and origin through configuration alone.

The initial topology serves customer routes, starting at `/app/overview`, and the
Hosted API from the configured origin with distinct registered paths. A separate
API hostname is not required. Configure customer-login callbacks and allowed
origins for this deployment, and validate the administrator WebAuthn RP ID/origin
relationship explicitly. Use host-only session cookies without parent-domain sharing.

Qualify DNS/TLS, callback URLs, passkeys and deep links before launch. Origin/RP ID
changes follow the documented revalidation procedure; neither the engine nor the
reusable frontend contains a hardcoded deployment hostname.

### Navigation and screen responsibilities

Public entry explains the token-based service, enabled login methods, published
prices and connection requirements, with privacy/terms/support links. A login
button is shown only for a configured method. Public model information contains
no upstream inventory and does not promise access beyond the customer's grants.
After sign-in, return to the validated customer destination, or open Overview
in the personal workspace if there was none.

Public `/` is one document with an introduction, `/#pricing` and `/#connection`,
followed by a footer linking `/docs` and `/legal`; `/login` owns customer sign-in.
Pricing uses `GET /public/models` under the Hosted API prefix, not the
authenticated catalog or browser fixtures. The [opt-in public read](../../hosted/server/EXECUTION.md#public-model-prices)
returns all active owner-published text models, their catalog publishers where
known, protocol, current retail terms, publication revision and effective time.
The browser filters and paginates the snapshot in server order. Without an owner
order, recent successful usage ranks models when there is a sufficient aggregate
signal; otherwise sort by descending input-plus-output rate. An official comparison needs matching operator-supplied
reference rates, a source and an expiry. Both price lists use the
[same comparison policy](../../hosted/server/EXECUTION.md#public-model-prices)
for their own offers. A current exact catalog quote is not an official price.
The server calculates savings on input and output for matching published
context bands. Both lists expose the active retail cache-read and applicable
cache-write rates, but only the customer list includes scheduled changes.
The projection exposes no usage totals, customer grants, provider
inventory, capacity or credentials. Customer access and runtime readiness remain
independent. Empty publication and read failure are distinct states.

Customer navigation and target actions:

| Section | Target route | Content and primary actions |
| --- | --- | --- |
| Overview | `/app/overview` | Usage and posted spend for a rolling period; current activity and important notices. |
| API keys | `/app/keys` | Create, label, restrict, rotate and revoke own keys; show masked metadata and last use, never a stored full secret. |
| Usage | `/app/usage` | Filtered logical request history and aggregates, safe request detail, settlement state and bounded CSV or diagnostic JSON export. |
| Models and prices | `/app/models` | Read-only authorized catalog, supported protocols/capabilities and current published tariffs. |
| Model status | `/app/status` | Authorized model rows and [observed history](#model-status-history); catalog presence is not a health observation. |
| Profile | `/app/profile` | Balance: funds, holds, top-ups and payment history with individual receipts and refunds. Referrals: invite and attribution, pending and available rewards, API credit transfer and payout requests. Account & security: name, email linking, password recovery, authenticator, account-closure support and sign-out. |

Keep the six primary destinations and their order in the [web route registry](../../hosted/web/src/features/app/routes.ts).
Existing `/app/billing?id=…` links still open the same wallet entry.
`/app/overview?panel=account`, `/app/profile?tab=security` and
`/app/profile#account` still jump to Account & security (`/app/profile#security`).
The public guide, policies and optional Studio are [site destinations](#public-source-and-operator-installations),
not more cabinet tabs.
The
[customer profile contract](../../hosted/server/OPERATIONS.md#customer-profile)
defines tier and refund accounting, payout prerequisites and manual owner settlement
at `/admin/referrals`.
Connection instructions belong at key issuance and support in context; `/app/help`
is not a destination. Account recovery must remain reachable without restoring a Help or Settings sidebar entry.
Browser route names do not rename the Hosted API's `/wallet` and `/account` resources.

Use one desktop navigation and a compact mobile equivalent. Profile sits at the
bottom of navigation; sign-out stays in the profile panel. The header holds
page context, Balance, bell, language and theme.
Start with the personal workspace;
do not advertise team management or organization switching before its permissions
exist. Operator navigation stays separate and cannot be exposed by a customer-side
role toggle. There is no Connections/account inventory, pool editor, provider-cost
report, Applications launcher or Prometheus/Grafana access in the customer cabinet.

### Owner browser navigation

These are browser routes, distinct from control API paths under `/api/hosted/v1`.
`/admin` redirects a verified owner to `/admin/overview`, otherwise to `/admin/login`;
it cannot exchange a customer session for owner authority. Initial owner creation
remains the server-local ceremony. A public browser page cannot claim installation
ownership. H13/H15 and the [design screen inventory](HOSTED_WEB_TARGET.md#screen-inventory)
use this table instead of introducing competing route names.

| Destination | Target browser route | Responsibility |
| --- | --- | --- |
| Owner sign-in | `/admin/login` | Passkey, or a linked Google, Telegram or email identity with an owner authenticator code; no public admin registration |
| Overview | `/admin/overview`, `/admin/overview?tab=workers` | Rolling statistics, [profit](../../hosted/server/EXECUTION.md#owner-economics), maintenance notices and [Servers](HOSTED_WEB_TARGET.md#servers-and-execution-roles). Legacy `/admin/economics` opens Overview. |
| Connections | `/admin/connections` | Accounts, API sources, proxies, automations and trash; saving inventory is separate from pool admission |
| Pool | `/admin/pools`, `/admin/pools?tab=models` | Members: membership, current work, rotation and model routing. Model rules: catalog order, tariffs and publication. Legacy `/admin/models` opens Model rules. |
| Usage | `/admin/usage`, `/admin/usage/requests/{request_id}` | Filterable request list and a shared receipt with execution, usage, charge and safe error details |
| Notifications | `/admin/notifications` | Owner drafts and confirms in-app service notices; publication is separate from saving or delivery |
| Payment methods | `/admin/payment-methods` | Save top-up preferences, review refunds; check and publish methods only with a supported merchant integration |
| Profile | `/admin/profile` | Shared account settings, owner authentication, and sessions for the owner and their linked cabinet |
| Access (context) | `/admin/connections?tab=api#desktop-access` | Paired devices. Restrict/revoke a customer key only from its authorized support case. |
| Customer case (context) | `/admin/customers/{workspace_id}` | From an exact workspace filter in Usage or a refund case. Inspect, suspend, reinstate or close that workspace; no directory or impersonation |
| Payment case (context) | `/admin/payments` | Payment methods → Refunds, or an exact payment reference from support. Reconcile, review a refund or record an audited adjustment |
| Setup / maintenance (context) | `/admin/operations/setup`, `/admin/service` | Readiness and guarded service mode changes |
| Referrals | `/admin/referrals` | Review current requests, take them into processing and record completed external transfers |
| Settings (context) | `/admin/settings` | Setup step → corresponding configuration. No general preferences dashboard |
| Audit (context) | `/admin/audit` | From the changed object, operation or incident; inspect attributable history, never edit it |

Primary navigation includes Overview, Connections, Pool, Usage, Notifications
and Referrals. Installations without the runtime workspace also show Payment
methods. Profile, Customer cabinet and API documentation sit below the main
sections. The embedded Desktop owner panel uses this navigation, not the
limited device console. Direct URLs still pass through the
server page gate, and every control request checks owner authority.
Other rows are protected task destinations for the paid service (e.g. setup,
refund review or access recovery), not extra sidebar pages to scaffold now.
Tabs/sheets use validated browser state and opaque authorized IDs; they do not
grant direct access to API families or secrets. An exact-reference lookup is
authorized and audited; it never searches across installations or grants the
requester's authority to the owner. H05/H07/H08/H09/H15 own these permissions.

### Overview and chart layout

See [WS-03](HOSTED_WEB_TARGET.md#ws-03--overview) and
[WS-13](HOSTED_WEB_TARGET.md#ws-13--owner-overview) for customer and owner
interactions, and the [design system](../../hosted/web/DESIGN.md#hosted-charts) for rendering.
Current wallet/activity is separate from historical filters. Reports retain
unsettled requests and incomplete usage; chart/table navigation preserves filters.

Overview defaults to 24h and offers rolling 7d and 30d windows. Count full
hours or days back from server `as_of`, not from calendar boundaries.
Owner Overview also offers All time over retained coverage, with an adaptive
step, bounded bucket count and the last interval clipped at `as_of`.
Carry exact UTC `[from, to)` into Usage on drill-down. An explicit Today
filter in request history starts at midnight UTC; it is not the 24h chart.
Server buckets and accessible tables share these bounds. If only calendar-day
aggregates survive, mark unsupported edge intervals partial/unavailable rather
than prorating totals. Coverage is authoritative: request detail expires under the
[data policy](HOSTED_ACCOUNTING_TARGET.md#initial-data-policy), while older daily aggregates may remain.
Disable unavailable drill-downs and explain the retention boundary. A custom range
must not imply that deleted request detail, latency distributions or key/model
dimensions are reconstructable from a coarser aggregate.

Keep a chart and its accessible table on the same read and filters. Carry
the interval and model into Usage. A [customer report](../../hosted/server/EXECUTION.md#customer-reports)
also carries its revision. An [owner drill-down](../../hosted/server/OPERATIONS.md#owner-usage)
can reflect a more recent settlement. Where supported, filter by own key
and logical outcome; retain safe historical labels for revoked keys.
Optional previous-period comparison uses an equal complete UTC window and is
unavailable for incomplete coverage or a zero baseline, not an invented percentage.
Show an explicit group for smaller series if the chart is truncated; table totals
must still reconcile. Viewing or refreshing a chart never issues model requests.

### Metric and money semantics

| Metric | Customer-visible definition |
| --- | --- |
| Requests | Unique admitted logical requests, not physical provider attempts or duplicate idempotency hits. Pre-dispatch admission rejections are separately labeled activity, never extra generations. |
| Outcomes | Canonical execution outcome; HTTP 200 or an open stream alone does not prove completion. Separate active, completed, incomplete, failed, cancelled and uncertain states. |
| Completion rate | Completed logical requests divided by terminal requests with known outcomes; disclose the denominator, exclude active/uncertain work and show unavailable for an empty denominator. |
| Tokens | Server-normalized components with their completeness/overlap semantics. Never add cached input twice or reasoning again when already included in output; unknown is not zero. |
| Cache hit share | Sum cache-read tokens, including measured zeros, and divide by total input tokens over those same requests. Exclude requests with no cache measurement. No samples or zero input means unavailable. |
| Usage cost | Net posted customer debits attributable to the selected logical requests, including request-linked compensating entries; exclude holds, top-ups, unrelated wallet adjustments and provider expense. |
| Available / reserved | Authoritative current wallet snapshot. Reserved funds are temporarily unavailable, not an additional posted charge; pending top-ups are not available money. |
| Latency | Report completion duration and first-token timing as distinct measurements, each with its sample count. Derive percentiles from the applicable recorded samples. |
| Active / queued | Current tenant-scoped ownership snapshot with an observation time, not requests created during the last chart bucket. |

Usage reports attribute requests, tokens and request-linked charges to logical
request start time. All views disclose the reporting range and data `as_of`;
late usage/settlement or a compensating entry can revise a historical bucket.
Wallet history instead uses journal posting time. Explain that these time bases
differ, so a day's wallet movement is not necessarily that day's generation cost.
Settlement state is independent of execution outcome: failed/uncertain execution
does not imply free usage. Display final, estimated, pending and waived/released
states according to the accounting contract, with an explanation of the basis.

Use server-supplied normalized totals and charge breakdowns, not browser billing
or the Desktop API-equivalent estimate. Carry money as exact integer microUSD
encoded without JavaScript-number precision loss, with currency and tariff revision.
Follow the [rounding/display policy](HOSTED_ACCOUNTING_TARGET.md#initial-tariff-and-wallet-policy), including
six-decimal small charges. A headline can be compact only if the exact value is
available. Missing price/usage, expired detail and a genuinely empty bucket are
different states; draw zero only for a confirmed, fully covered empty bucket.

### Usage, model and key interactions

Use one logical request per row. Filter and paginate on the server. The
[customer receipt](HOSTED_WEB_TARGET.md#ws-04--usage-and-safe-request-detail)
separates execution from the hold or posted charge. Only the
[owner API](../../hosted/server/OPERATIONS.md#owner-usage) exposes physical
routing details. A sanitized User-Agent is a label, not proof of identity.
Neither role receives a prompt or answer archive through Usage.

Overview and rolling Usage react to scoped commit signals, not a history
polling loop. A signal invalidates the visible data; it contains no price.
Follow the [customer](HOSTED_WEB_TARGET.md#ws-04--usage-and-safe-request-detail)
and [owner](HOSTED_WEB_TARGET.md#ws-20--usage-errors-and-request-details)
rules for paging, reading a receipt and returning to live updates.

Customers can export CSV or diagnostic JSON; owners export diagnostic JSON.
Export the authorized selection independently of pagination. Include exact
UTC bounds and usage/settlement completeness. JSON
adds retained diagnostics scoped to the role, one format legend, and
file-local references in place of IDs. Oversized selections get no partial
file. These [direct downloads](../../hosted/server/EXECUTION.md#customer-reports)
do not copy request content or create a retained artifact. Queued jobs for
larger or retained aggregate exports are a separate proposal, not a way
around today's download limits.

The model catalog comes from the Hosted authorized projection. Show public model identity,
supported protocol/capabilities, current price per million tokens and relevant
context/cache/service-tier bands. Display only the published operation's formats;
the text operation lists text input and output even when the reference model supports media.
Distinguish no grant, temporary capacity trouble,
disabled model and missing price without leaking pool capacity or account details.
New tariffs affect new reservations. The server retains the original tariff
for settlement; the receipt never recalculates a charge from today's catalog.

Retail comparisons are optional server publications, not browser arithmetic.
Match the reference model, component, tier, context band, currency, unit and
effective period. Without current comparable evidence, show only the retail
price; never infer a discount from the model name or a Desktop estimate.

Key creation shows the full secret once after confirmation, only in transient page
memory with an explicit copy action. Losing it requires rotation, not reveal. The
key list contains prefix/label, scopes, limits, expiry and last use. Exclude
revoked keys before pagination, not from usage history or exact issuance lookups.
Requested permissions cannot exceed workspace grants; limits cannot multiply the
wallet or workspace budget. Confirm revocation and explain that it blocks new
admission without promising cancellation/refund of already dispatched requests.
Connection examples contain placeholders unless the user explicitly copies the
just-issued secret; never put keys in links, analytics, browser storage or logs.

### Customer journeys and exceptional states

Use the canonical [first-request](#first-customer-request-walkthrough),
[money](HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks), [identity](#identity-and-account-channels)
and [diagnostic](HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics) flows. The dashboard cannot
auto-run paid tests, resend uncertain generations or infer credit from redirects.
Deleting a key/account does not erase financial obligations.

Every page has loading, empty, partial, stale, unavailable and forbidden states.
Never substitute demo data or zero balances after a fetch failure. Keep last-known
safe data visibly stale where appropriate, with observation time and manual retry.
Use bounded polling only while visible, with backoff and server retry guidance;
stop on sign-out or workspace/session changes. Cancel obsolete filter requests so
late responses cannot overwrite another range or show a previous account's data.
Do not introduce a separate realtime service just for graphs.

### First customer request walkthrough

SC-02 is the default cabinet journey. The same server-side rules apply to a custom
site; no privileged default-frontend shortcut is allowed.

| Step | Customer action and server effect | Visible result and recovery |
| --- | --- | --- |
| 1. Visit `/` | Scroll to public prices and the API connection steps. The footer links to the guide and policies/support. Start/Open cabinet targets `/app/overview`; a missing session requires `/login`. | Seeing a public price creates no account, grants no access and spends nothing. Empty publication, closed registration and service interruption are distinct. |
| 2. Sign in and choose | Use a configured login method. A verified callback creates or restores the personal workspace and wallet. In **Models**, compare the granted offers and copy the exact model ID/protocol. | Cancel returns safely; repeat callback returns the same account. With no usable offer, explain the restriction or point to Status/support; do not suggest topping up to unlock a missing grant. |
| 3. Fund in **Balance** | Select amount/method, review the server quote, confirm once and complete the provider's checkout. Return to the same payment detail. | Pending is not spendable. A confirmed journal credit changes available funds once and supplies the receipt. A lost return can be recovered from payment history. |
| 4. Create in **Keys** | Name the inference key; optionally narrow supported limits/expiry. Issue and explicitly copy/store the secret from the one-time result. | Only the masked record survives dismissal. Creation and funding can occur in either order; neither sends inference. Lost issuance is recovered by operation, not a second automatic key. |
| 5. Configure the external client | In the client's custom provider settings enter the public **inference** base URL for that protocol, the Relay key as its API credential, and the model ID. Keys keeps the nonsecret setup fields reachable later. | Copyable examples use placeholders; never paste an upstream credential or use the management API origin/path as the inference base. If the client cannot speak an offered protocol, stop here rather than promising compatibility. |
| 6. Use the model | The user sends a real request from that client, not from the landing or cabinet. An admitted generation gets one logical ID and bounded hold. | Read the response in the client. For proven rejection correct funds in Balance, key in Keys, or model in Models. After a timeout with possible execution use the original ID/status or matching idempotency claim; do not promise an answer replay. |
| 7. Reconcile in **Overview → Usage** | Select a rolling window/model, open a bucket, then its request. Compare execution, tokens and posted charge or pending hold. Export that filtered snapshot if needed. | Usage groups by request start; Balance lists postings by posting time and can link back to the request. **Status** answers whether the model has observations, not whether this particular request was billed. |
| 8. Return or retire a client | Subsequent visits open Overview or an authorized deep link. Use Usage's safe request reference for support; reissue a key in place and update the client with the new secret. | Past requests/receipts remain readable. Revoking the key blocks new use; browser sign-out does not revoke client keys or cancel existing work. |
| 9. Close the personal workspace | Save receipts and contact configured support from **Account security**, with the workspace reference. Request any eligible refund separately before access ends. The owner verifies the request and confirms closure on that exact case. | Browser sessions and keys stop working, and queued requests cannot dispatch. Already sent requests and accepted payments reconcile under their original references. Closure is neither a refund nor instant erasure; other workspaces keep operating. |

If key issuance committed but the response was lost, identify the resulting key
by the same operation without disclosing its secret; explicitly revoke it and issue
a replacement only on a new confirmed action. A page reload is not that action.
The Relay key authenticates the client; an `Idempotency-Key` identifies one
logical request within its scope. Repeating the same prompt with the same Relay
key alone is a new request. If the client did not supply an idempotency key and lost the response,
check Usage before deciding whether to submit a **new** request.
Enter the cabinet directly. An empty Overview can point to Funding and Keys;
key issuance provides the base URL and a placeholder configuration. No welcome
dialog, automatic top-up or first-use generation. Telegram can link to this
panel and support without owning a second customer-management interface; keep
legacy fulfillment available until existing obligations have been reconciled.
Explain "available", "reserved", "charged" and "pending" in
each supported locale beside the relevant values, with the [money examples](HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks).

### Customer notifications and delivery

SC-05 uses the customer header bell plus contextual
banners. Financial history remains authoritative;
a notice or notification-provider acknowledgement never changes money or proves
that a person read a message. Operator outage alerts continue to use the documented
monitoring stack and independently reachable destination, not this customer feed.

Launch default: in-app notices are available to every customer. External customer
delivery is optional, explicit opt-in, and limited to a verified recipient through
an operator-enabled qualified channel. Do not infer email permission from a login
claim or Telegram messaging authority from sign-in. No arbitrary customer webhook
URL, automatic marketing subscription or automatic support-data upload.

| Event | Recipient and trigger | Content/action and deduplication |
| --- | --- | --- |
| Balance low | Own workspace, after a committed balance change crosses its configured threshold | Available/held distinction and Billing link; one notice per low-balance episode, rearm only after confirmed recovery above the threshold |
| Payment confirmed or needs attention | Intent owner, after the authoritative transition | Safe payment reference and committed/pending/failed meaning; unique intent/state version, no provider payload or full payment details |
| Reconciliation needs attention | Request owner, when the domain marks a delay/issue requiring action | Safe request reference and honest pending/settled state; no fabricated "free request" or resend button |
| Account security change | Affected user, after identity link/unlink, recovery or session/key revocation | Safe action/time and link to own account controls; never the new credential, identity token or complete key |
| Scheduled price/model/service change | Affected authorized workspaces, after approved publication | Exact effective time, affected public models and next step; unique announcement/revision, no private account inventory |
| Owner service notice | Customers eligible when the owner confirms publication; recheck access before delivery | Bounded text in an approved template, once per recipient and published revision. The web UI renders inline bold and at most one link to an approved customer page. In-app only; no external recipient, HTML or arbitrary URL. |

In `/admin/notifications`, saving a draft has no recipients or outbox effect.
Publication uses the owner session, expected revision, operation ID and a server-side
audience cutoff. Later registrations do not inherit that broadcast. Discard
unpublished drafts freely; never rewrite a published message in place.
For manual broadcasts only, an amendment appends an immutable correction and
advances the displayed revision without changing audience, read state, delivery
time or expiry. Retraction removes the broadcast, its corrections and inbox
entries but retains operation receipts until normal pruning. Automatic notices
follow their domain plan; a price change must be cancelled before rescheduling.
The [qualification implementation](../../hosted/server/OPERATIONS.md#in-app-service-notices)
commits the notice, its inbox items and the operation acknowledgement together.
A failed transaction leaves a draft and no recipients;
after a lost response, retry the same operation. Public audiences require durable
outbox checkpoints and delivery rechecks rather than a larger transaction.
Informational text cannot publish a tariff or substitute for its required notice.

The low-balance threshold is a positive editable microUSD amount chosen by the
customer; unset disables that optional trigger rather than inventing a universal
minimum purchase. A temporary reservation may trigger a notice, which must say
that some funds are held. Do not send a notice for every failed request or attempt.
Routine alerts have cooldowns; lifecycle/security notices retain their distinct
event identities rather than disappearing into a money-warning bucket.

Delivery steps: commit the domain transition with an idempotent notification-outbox
entry; project one recipient-scoped in-app notice; enqueue optional external delivery
through existing durable jobs; recheck the recipient binding/consent and expiry;
call the channel outside database locks; record sent/failed/unknown evidence.
An unavailable optional delivery channel never rolls back a payment or retries
inference. Missing outbox insertion is retried with the same domain operation;
outbox processing can be rebuilt from the committed event without another effect.

External delivery is at-least-once where the channel cannot deduplicate: use its
idempotency facility when available, otherwise disclose possible repeated delivery
after lost acknowledgement. Never claim exactly-once human delivery. Keep bounded
retry/backoff/expiry and one logical notice per recipient/event/channel. Unsubscribe,
recipient change, workspace revocation and stale announcement recheck before send;
mark no-longer-eligible deliveries suppressed. Reading/marking a notice read is not
settlement, incident resolution or authorization to contact a different recipient.

Store only typed message keys/allowlisted values and protected recipient references.
Notice links are same-origin route templates with server-authorized object lookups,
not bearer-token URLs. Keep in-app notices 30 days and terminal delivery metadata
14 days by proposed default; unread state does not extend retention. The original
journal/security/audit evidence follows its own policy. Show when a notice is old,
superseded or no longer actionable instead of rendering a stale promise as current.

### Web data boundary, accessibility and acceptance

Anonymous, customer and owner responses are separate server projections.
Never send private inventory to customer JS and filter it there. Tests can
stub API responses; the application never fabricates a balance, key, tariff
or session on failure.

The frontend needs versioned Hosted contracts for session/workspace, catalog,
wallet snapshot/journal, payment intent/status, key management, request page/detail
and aggregate reports. These are required capabilities, not invented routes in
a shipped Desktop API. Reports return normalized filters, coverage,
bucket granularity, `as_of`, completeness and pagination metadata. `as_of` fixes
the time range, not the state of late corrections. Pin a committed read-model
watermark across charts, request pages and exports; recheck authorization on
every read. If that snapshot expires, require a fresh query instead of mixing
revisions or holding a database transaction open across browser requests. Authorization
and monetary calculation stay on the server; user-supplied workspace/key/model IDs
are selectors to validate, never authority. Sensitive responses use no-store.

For the restricted installation, the report ID pins committed request
visibility and the exact time bounds in PostgreSQL. Report registration
coordinates with receipt changes per workspace; the first change saves the
visible prior receipt in the disposable report cache. Charts, pages and export
read the same versions. Totals for frequently used filters have a bounded cache;
a new filter still reads the matching source rows. See
[report limits](../../hosted/server/EXECUTION.md#customer-reports). The cache is
not the ledger or a substitute for retained aggregates.

Keep server-revocable HttpOnly sessions with CSRF protection for mutations. Store
no tokens, keys, balances, request history or payment data in localStorage,
IndexedDB or service-worker caches; in-memory caches are keyed by authenticated
scope and cleared at sign-out. Only non-sensitive presentation preferences may
persist. Public static asset caching must not cache authenticated API responses.
Embed no third-party session replay or analytics that captures customer data.

Support English (default/fallback), Russian and Simplified Chinese, light/dark themes, narrow/mobile screens and keyboard
navigation using the original Relay web design. Provide visible focus,
descriptive form errors, reduced-motion behavior and tables/text alternatives to
charts; color alone never conveys outcomes or balance restrictions. Keep filters
and destructive/payment confirmations usable without pointer hover.

Before calling the cabinet complete, verify with synthetic accounts and focused
frontend/API acceptance:

- A clean browser can register, fund access, create a key and inspect the first
  request; an existing account can return with its correct wallet and history.
- Cross-workspace IDs, revoked/expired sessions and stale responses cannot expose
  another customer's keys, payments, aggregate totals or request detail.
- Charts, summary cards, tables and exports agree for the same snapshot, including
  retries, overlapping token components, unknown usage, late settlement and refunds.
- Duplicate payment callbacks cannot credit twice; pending redirects cannot show
  a funded balance, and repeated key actions cannot expose a previous secret.
- UTC boundaries, empty/partial periods, retained aggregates versus expired detail,
  zero-denominator comparisons and unavailable latency are represented honestly.
- Balance/usage API failures, revoked keys, suspension, capacity errors and lost
  login sessions have actionable UI without paid retries or leaked diagnostics.
- All customer routes work in each shipped locale and both themes on mobile and with keyboard;
  refresh/deep links preserve authorization and charts have equivalent tables.

Use mocked fixtures only in tests/development and label previews accordingly.
Full live identity/payment/provider acceptance remains a separate authorized release
gate. [Image Studio](#public-source-and-operator-installations) is a separate
customer workflow, not a paid test button in the cabinet. General chat/playground,
team management, saved conversations and subscription bundles remain outside this scope.

## Identity and account channels

Customer federation is in the first release. The installation owner configures
enabled methods: Google, Telegram, and a standards-based OIDC provider for a
self-managed identity system. One enabled, verified method is sufficient for a
deployment; support and test the three integration paths before public release.
Additional methods are explicit adapters, not arbitrary scripts or a promise that
every identity service is compatible. Provider settings/secrets belong to the
owner and vault, not to unauthenticated customer input.

Keep [administrator sign-in](#administrator-sign-in-and-recovery) separate.
Enabling Google or Telegram for customers never enables the method for owners or
grants an administrator session. Telegram sign-in is distinct from a Telegram
bot; a bot uses the same account API and cannot maintain a second wallet or
authenticate a raw user ID.

Use each provider's verified server-side login contract. OIDC binds a short-lived,
single-use authorization attempt to the configured issuer/client/redirect and
browser session, with state, PKCE where applicable, and nonce/token validation.
Validate signature, issuer, audience and expiry using a maintained library.
Telegram uses its supported OIDC authorization-code flow with PKCE and validated
ID tokens; a forwarded profile or chat ID is not proof of login. Its configured
bot represents the login application, not a separate customer account store.
Allowlist destinations and callback origins; do not discover/fetch arbitrary
customer-supplied identity endpoints. Login tokens are not provider-pool secrets.

External identities have a unique `(provider, subject)` linked to internal
`user_id`. Linking requires an authenticated account or approved one-time
challenge, never a matching display name/email. Telegram IDs and payment
callbacks are not authentication by themselves.

First successful registration atomically creates one user/personal workspace.
Concurrent callbacks cannot create duplicate wallets. Linking a second method
requires a fresh authenticated session and proof of the new identity; a previously
linked identity cannot move to another user implicitly. Never merge on email.
Allow unlinking only with a verified remaining method. Normal recovery uses the
identity provider or another linked method; support does not reset ownership from
a matching email or Telegram name. Disable a provider only after warning about
affected users and preserving an explicit recovery path. Blocked users remain
blocked across all linked identities and their active sessions are revoked.

Browser sessions use secure HTTP-only cookies and CSRF protection. Sessions
are bounded/revocable; recovery and unlinking cannot orphan the owner.
Payment intents resolve the owning workspace server-side.

**Customer access.** Suspension, reinstatement and closure each advance the
workspace owner's authorization epoch. A stale cookie or key cannot be reused
after reinstatement. New sign-in, customer writes, request reservation and
dispatch recheck the epoch under the customer lock. A reserved request that
cannot dispatch releases its hold; a committed dispatch permit retains its
settlement rules. The access receipt records the actor, workspace, operation,
expected epoch, reason and time. It neither modifies the
wallet nor initiates a refund.

**First restricted sign-in.** The installation pins the configured OIDC clients,
issuers and endpoints. Google and Telegram have separate customer callback paths
and credentials, independent of owner sign-in. `/login` starts a three-minute
code flow with PKCE S256, state, a browser-bound provider choice and nonce where
the issuer supports it.
In setup a verified subject receives only an opaque review ID (ten minutes).
No name, email, login token, wallet or session is created from that ID. The
tester gives the ID to the owner over a trusted channel. The owner confirms the
exact IDs, revision and operation with [owner confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action). This opens
only the named customer-identity qualification scope for up to 24 hours; it is
not readiness evidence for payments or inference. Ordinary maintenance retains
history access for already enrolled testers until that scope expires, but
fences new paid work and key issuance. `/login?review=1` returns a review ID
without a session. A new approval replaces the preceding scope.

A second verified login against the current scope creates the user, workspace,
empty wallet, external identity binding and session in one transaction, or reuses
the existing binding. Scope and user revocation, the provider configuration,
installation epoch and deadlines are checked on session reads. Matching emails
never identify a returning customer. Subject keys are versioned keyed digests
of the registered authority and case-sensitive subject; do not replace the digest
key to recover access. A custom OIDC issuer uses RS256, a single audience and
same-origin endpoints. Named adapters use fixed endpoints and the provider's token
authentication.

An alternative sign-in proof links to the same canonical subject. Relay
requires a recent session, a fresh proof from the chosen provider, and
same-origin confirmation by the same session. Linking is allowed only in the
current qualification; the transaction refuses reassignment, active reviews
and parallel duplicates. Later sign-ins use the canonical subject's scope,
workspace and 2FA policy.

Implementation references: [Google OpenID Connect](https://developers.google.com/identity/openid-connect/openid-connect)
and [Telegram Login/OIDC](https://core.telegram.org/bots/telegram-login).
Revalidate provider configuration and library behavior at implementation time.

## Authentication and keys

| Credential | Boundary |
| --- | --- |
| Account session | Human account operations |
| Inference key | One workspace's model/request scope; no management access |
| Operator session | Action-scoped management, preferably device-paired and short-lived |

Inference keys have a non-secret prefix and high-entropy secret with a one-way
verifier. Show the secret once. Record scope, assigned user when applicable,
limits, expiry, revocation, and last use. Rotation creates a replacement first;
revocation affects new requests without rebuilding runtime. A key narrows grants,
never broadens them. Provider keys never authenticate Relay clients.

### Abuse controls and compromised access

H05/H06/H09/H16 specify numeric bounds and fixtures for these Hosted trust boundaries before
exposure; a generic "rate limited" checkbox is not sufficient.

| Boundary | Required control and visible behavior | Required failure case |
| --- | --- | --- |
| Anonymous login/setup | Bound ceremony starts, challenge size/lifetime and failed verification; generic unauthenticated errors, no public owner reset | Repeated guesses or fabricated user identifiers do not enumerate users or lock a victim out indefinitely |
| Registration/linking | Verify identity before creating durable customer objects; bound attempts and pending challenges; linking never trusts matching email | Repeated callbacks create one identity/wallet and cannot consume unlimited storage |
| Customer API and inference | Enforce key + workspace + installation bounds, queue age, request/body/export sizes and fair scheduling | Many keys do not multiply one workspace's allowance or starve other eligible workspaces |
| Stolen customer key | Owner can revoke the exact key; customer can do so through the own-key action; invalidate cached authorization before further dispatch | Revocation races queue/dispatch correctly; it cannot silently erase in-flight usage or release money twice |
| Owner/session compromise | Revoke affected owner/device authority, stop extended capture, rotate affected credentials through the vault and audit recovery | A revoked device/session cannot continue mutations using cached capabilities or stale fresh proof |
| External integration addresses | Only owner-configured, reviewed purposes/destinations; credentials bound to the selected destination, redirects and outbound policy | A caller cannot turn a request/model/payment/login field into an arbitrary server-side fetch or forward a secret to another host |

Reuse the bounded core scheduler. H09 qualifies starvation/queue behavior with mixed workspaces and both
short and long streams. Separate unauthenticated abuse controls from customer money
and inference counters; an attacker cannot assign charges or sanctions using a
supplied workspace ID. Do not trust arbitrary forwarded client-address headers.
The [restricted customer sign-in profile](../../hosted/server/OPERATIONS.md#sign-in-limits)
keeps start and callback budgets separate and leaves per-source enforcement at
the trusted ingress.

The outbound policy is installation-owned and purpose-scoped: provider/API source,
identity metadata, payment adapter and notification channel. H16 specifies allowed
schemes/ports, DNS resolution and redirect handling, proxy ownership, credential
forwarding rules, and blocked local/internal/metadata destinations. A deliberately
self-hosted private provider needs an explicit reviewed exception, never a blanket
"allow private network" switch available to customers. Validate the actual connected
destination, not only an initial URL string. Changed DNS/redirect targets must not
reuse approval for a different destination. No new generic URL tester or log viewer.

The closed native text slice pins a public IPv4 and HTTPS hostname per
source. Optional HTTPS proxies require a separate pin, host, port and saved
revision. CONNECT uses the numeric supplier address; inner TLS authenticates
the supplier hostname. Discovery, probes and paid execution share the
policy. A proxy error never authorizes a direct send. See
[outbound approval](../../hosted/server/EXECUTION.md#direct-https-outbound-approval).
Local fixtures do not qualify an operator's real route or the H16 gate.

Use short-lived, restricted abuse counters; define TTL, cardinality and cleanup
before collecting client-address derivatives. They are not request history or a
permanent tracking database. Public quotas/backoff messages remain safe; limits
cannot turn into a bypass for payment/webhook verification or mandatory settlement.
Missing security/authorization state fails closed for affected operations, while
authenticated history and recovery remain available where their own checks pass.

### Administrator sign-in and recovery

Passkey sign-in remains the default. An existing owner can
[enable authenticator 2FA](../../hosted/server/OPERATIONS.md#require-an-authenticator-code)
to require a code after a passkey sign-in and allow
[linked Google, Telegram or email identities](../../hosted/server/OPERATIONS.md#owner-profile)
as alternative first proofs at `/admin/login`. None can sign in without the code.
These options do not change customer or Desktop authentication.

**First owner.** Provision the installation owner through an explicit server-local
setup operation, not the first public registration. A short-lived, one-use setup
authorization binds the installation, setup session, and first credential
registration. Installers print a private HTTPS link after verifying the public
route. Put the authorization only in the link fragment, never in the HTTP URL,
logs or configuration. The browser removes it from the address before rendering
and sends it only as a same-origin setup bearer. Only the temporary setup process
can accept it. Verify the new passkey before atomically creating the owner/credential
binding. Concurrent setup, failure, or restart must not create
another owner or reopen completed setup. A passkey proves identity, not authority:
server-side owner/admin roles authorize every management action; workspace ownership
does not grant installation-wide administration.

**Passkeys.** Use a maintained server-side WebAuthn library, not
custom signature verification. Configure a stable RP ID and an explicit HTTPS
origin allowlist; never derive trusted origins from untrusted proxy headers.
Use discoverable credentials for sign-in without an email/password. Server-issued
cryptographically random challenges have bounded lifetimes, bind the operation
and setup or authentication session, and are consumed atomically once, including
failed verification attempts. Verify challenge, ceremony type, origin, RP ID,
credential/user binding, signature, and user-presence/user-verification flags.
Require user verification for administrator credentials and assertions; unsupported
authenticators fail clearly rather than falling back to weaker authentication.

**Profile links.** New links use [owner profile methods](../../hosted/server/src/identity/owner_profile.rs)
with the configured identity providers. A verified email link is a first proof,
not a second factor. A method linked only in the customer cabinet cannot
authenticate the owner.

**Existing separate Google and Telegram registrations.** These use their
[own clients and callbacks](../../hosted/server/OPERATIONS.md#existing-separate-owner-sign-in-registrations).
Bind each short-lived
attempt to the browser, provider and purpose (sign-in or link). Sign-in resolves
only an active owner link for the verified issuer and subject, then rechecks the
owner role and current policy; it cannot register an owner. Linking requires an
existing owner session, CSRF, [owner confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action) and proof of the new
identity. Neither a customer link nor a matching email or username counts.
The callback verifies the code and redirects with an HttpOnly one-use finish
cookie. A same-origin POST consumes it within 45 seconds (and before the
attempt expires). The callback itself never issues an owner session. The
server stores keyed registration and subject tags, not upstream tokens; an
OIDC session is bound to its active link rather than to a passkey. Disabling 2FA
suspends provider sign-in without removing the links.

**Optional 2FA.** Enabling requires a recent passkey sign-in and a code from the
new authenticator. Replacement requires both codes; disabling requires a code
from the current authenticator. Setup material is returned only during
enrollment, with `no-store`. PostgreSQL holds the seed encrypted under a separate
host key and bound to the origin, owner and factor. Losing that key cannot
bypass the enrolled factor. No SMS, email or Telegram message fallback.

When enabled, the first proof rotates the Secure, HttpOnly, SameSite=Strict
attempt cookie for two minutes with no admin session. Check six digits in the
current or adjacent 30-second steps, at most five checks per attempt and ten
per active factor in a two-minute window persisted across restarts. The final
transaction rechecks the installation and owner epochs, login revision, active
passkey or owner link, active factor and expiry. It advances the accepted time
step and issues the session together, so two attempts cannot both use the same
step.

**Storage and sessions.** Store credential IDs, public keys, opaque user handles,
owner bindings, library-required counter/backup metadata, and revocation state in
PostgreSQL. Relay never receives or stores a passkey's private key. Follow the
library's synced-passkey and counter semantics; a zero or unchanged signature
counter alone is not universal proof of replay. Issue a new bounded, server-revocable
session only after every required sign-in step, with Secure/HttpOnly cookies,
an explicit SameSite policy and CSRF protection. Recheck authorization on each
action. Changing owner identity links or 2FA invalidates existing
owner browser sessions and pending sign-in attempts. An inference key or
provider secret cannot create an administrator session.

**Passkey management and recovery.** Adding a backup requires a recent passkey
sign-in and verification of the new key. Revocation requires a recent sign-in
with a different active passkey, ends sessions that used the revoked key and
transactionally preserves at least one usable credential. Loss of all passkeys,
the enrolled app or its storage key requires audited server-local recovery.
Verifying a replacement passkey keeps the same owner, revokes previous
passkeys, sessions and paired devices, invalidates pending attempts, and clears
the factor and owner identity links. Relink explicitly after recovery. No
public reset endpoint or permanent master-key login.
Bound pre-authentication requests and retained challenges; audit credential and
role changes without storing assertions, setup secrets, or session tokens.

Before exposing the panel, acceptance must establish:

- Setup authorization is single-use and expires; concurrent setup and restarts
  cannot take over an existing installation or leave an owner without a credential.
- Wrong origins/RP IDs, missing user verification, invalid signatures, expired or
  replayed challenges, and foreign/revoked credentials cannot establish a session.
- Supported synced and device-bound passkeys work, including supported zero-counter
  behavior; key registration/revocation cannot cross users or elevate roles.
- Alternative methods require pre-linked owner accounts and active 2FA. Unlinked subjects, customer
  callbacks, wrong issuer/audience and replay never create an admin session.
- With 2FA enabled, no method issues a session before the code succeeds. Wrong,
  expired or reused codes, including parallel submissions, cannot bypass it.
- Session fixation, CSRF, revocation, stale privilege checks, and missing fresh
  verification cannot bypass management boundaries. Provider outages leave passkey
  sign-in available under the same 2FA policy; recovery cannot revive revoked access.
- Inference keys stay non-administrative, and diagnostics/backups expose no
  private auth material.

Implementation references: [WebAuthn](https://www.w3.org/TR/webauthn-3/),
[server-side registration](https://developers.google.com/identity/passkeys/developer-guides/server-registration),
[server-side authentication](https://developers.google.com/identity/passkeys/developer-guides/server-authentication),
[Google OIDC](https://developers.google.com/identity/openid-connect/openid-connect),
[Telegram OIDC](https://core.telegram.org/bots/telegram-login) and
[TOTP](https://www.rfc-editor.org/info/rfc6238/). Recheck supported libraries and
provider contracts before enabling each method.

## Pools, connections, and model access

A route is available only under the authenticated grant/key, an enabled member,
compatible endpoint/credential/features, and current quota/health policy.
The same model has different readers:

| Reader | Source and limit |
| --- | --- |
| Anonymous visitor | Hosted `GET /public/models`: deliberately published offers and retail tariffs only. A listing is not a grant. |
| Signed-in customer | Hosted `GET /models`: the workspace's authorized catalog, with applicable prices and context bands. [Status](#model-status-history) has a separate observation history. |
| External inference client | `GET /v1/models` on the inference base: usable public IDs for **this key** and supported surface. A narrower key can legitimately list fewer models than its owner's cabinet; no wallet, prices or upstream inventory. |

Serve these reads from scoped server projections of core discovery and policy.
The existing [Desktop model handler](../../crates/relay-core/src/gateway/request/codex_models.rs)
can refresh account access and load client-specific manifests. Do not mount it
as a Hosted read-through to providers: opening a picker cannot probe an account,
generate traffic on its behalf or grant access. Apply current authorization even
when the catalog snapshot is cached.

Effective input limits combine model/route evidence, grant, key, and service
limits; output is independent. Unknown hard limits are not advertised guarantees.
Route identity includes public/upstream model, endpoint, protocol, adapter,
evidence, and revision. Aliases/protocol bindings do not multiply physical capacity.

### Model status history

`/app/status` uses current customer catalog grants for its rows and H12 observation
history for its cells. H07 reconciles core discovery by stable model identity:
an unseen model enters owner inventory without a frontend release. It reaches
each customer/public projection only when that projection's own grant/publication
rules pass. Losing a grant removes the customer's row, including cached history.
An open tab picks up changes on its next authorized refresh; an old tab cannot
keep a revoked grant usable for dispatch.

`GET /models/status` returns models in catalog order with their publisher, one
server UTC anchor and half-open rolling bins (48 × 30m or 28 × 6h).
Initial qualification uses the same authorized
listing projection for both routes. The publication epoch survives price changes,
but a withdrawal and republication start a new epoch. Every read reauthorizes the
session and catalog; the browser clears prior rows when it rechecks.

Service evidence is a completed 30-minute UTC slot attested for that publication
by a qualified monitor. Intersect only slots inside the publication and complete
at the read anchor. A fully covered interval displays its observed state, or
degraded for mixed states. Any gap keeps the interval neutral and the tooltip
distinguishes partial coverage from no observation. Availability is fully
operational time divided by monitored time, with partial coverage disclosed.
Catalog checks, absence of errors and customer requests cannot fill slots.
The restricted installation has an opt-in PostgreSQL grant for a separate
monitor login. It lists configured publication epochs even when no supplier is
ready, and accepts an attestation only for a completed slot inside the current
epoch and scope. An unrecorded slot can be written for one hour after it ends;
an identical retained receipt can be recovered, but never overwritten. Cleanup
retains slots that overlap the 7-day window. Web and inference credentials cannot
attest. The optional [collector](../../hosted/server/EXECUTION.md#model-status)
matches raw, independently produced Prometheus outcomes to exact publication
IDs. A slot requires one fresh, explicitly timestamped result in every UTC
five-minute bin from a single series. All successes are operational, all
failures unavailable, and a mix degraded. Incomplete or ambiguous coverage
does not attest a slot. The collector only reads private loopback telemetry
and cannot send inference. Live probes and alerts need deployment qualification.

Requests are durable logical receipts started during the current publication
and belonging to the caller. A validated on-time completion counts even without
a latency measurement. Before receipt coverage there is no count; within it
zero is meaningful. Cache uses observed cached/nonzero input pairs, taking
accepted late usage over earlier evidence, and reports sample coverage. Latency
is the mean observed time from post-reservation dispatch preparation to a
validated successful JSON or streaming completion, rounded to milliseconds.
Measure it on the worker's monotonic clock, before settlement or client
delivery of the terminal. Count each logical completion once and disclose
sample coverage. Missing, incomplete, failed and unconfirmed results do not
supply a sample. Model-status latency covers at most the last 168 hours; timing
rows with a generation sample are retained for the Desktop 30-day window.
Neither is a financial record or a service availability observation.
The snapshot allows 64 listed models and scans at most 8193 workspace receipts;
over 8192 receipts, usage metrics remain unknown instead of showing truncated
counts. No physical member, foreign traffic or private model is exposed.
Reading this or `/public/status` never sends a probe. Public status follows
the owner-published price catalog by default, including paused and temporarily
unroutable publications but not drafts or withdrawals. An explicit restriction
still limits disclosure. Paused access or no eligible supply overrides the last
observed state without writing a monitoring slot. Only a matching observation
supplies an interval timestamp. See [public status](../../hosted/server/EXECUTION.md#public-model-status).

### Shared rotation and Hosted admission

Use one core selection policy for Desktop and Hosted. Connectors supply typed,
fresh quota evidence in the provider's units and scope; quota-aware selection
does not require an additional reset capability. The scheduler does not assume
ChatGPT quota windows, manual resets or subscription deadlines for other families.
Missing evidence stays unknown and cannot grant capacity or an expiry/reset
preference. Connector-qualified admission remains authoritative when a provider
does not report numeric quota.

Separate two responsibilities: Hosted bounds and fairly admits work across
workspaces/keys; the shared core selects a qualified connection for admitted work.
Many keys cannot multiply a workspace allowance, and healthy account rotation
does not prove fair customer admission. Qualify both under H09 without duplicating
the core scheduler.

The restricted text worker checks local pressure, optional rolling RPS and
queue or lane saturation before looking up a key. It never caches authorization.
Pending key checks provisionally take room in the working window and any
rolling rate budget. A five-second lookup includes waiting for database
capacity. Recheck pressure and tenant limits under the admission lock after
authentication. Only then count the arrival and admit the body. Key checks,
scoped customer reads and quotes share at most the pool size minus one SQL
connections (minimum one). Idle sockets have a separate memory budget.
Pending upgrades are bounded by free sockets and the working window.

The first host sample sets the working window to the rounded-down geometric
mean of available CPU parallelism and memory slots, bounded by memory and
the process ceiling. Without both readings, start at the pool size or the
lower ceiling. Reserve 128 MiB and budget 32 MiB per turn plus four copies
of the recent input high-water mark. A system without RAM counters may
recover to its pool baseline, but losing a previously available counter
cannot expand the window. Images and token counting can borrow idle slots,
together leaving one place for text on windows larger than two. Image
admission also budgets for encoded data and a full-resolution RGBA16 decode.
The window grows under demand with fresh CPU data and known memory headroom,
up to 1024 or a lower operator ceiling. Every
two seconds the executor evaluates CPU, memory, I/O stalls, free vault
space, network utilization where measurable, SQL contention and queue
bytes. A full SQL pool sampled once while queries make progress stops growth,
not admission. Repeated saturation, a stall or a high share of slow operations
counts as pressure. Sustained pressure halves the window; critical pressure stops new
admissions without terminating active work. Stale data cannot expand it.
On Windows, CPU deltas, available memory, interface byte rates and filesystem
capacity are measured locally. No network utilization percentage is assumed
without a link speed. Linux also considers cgroup and stall measurements.
Parking releases the working slot but retains the workspace and hard process
allowances. Resuming has priority over new work and requires a fresh quote;
it cannot extend the original deadline. A critical stop can drain already
admitted work one at a time. Extra queue allowance requires spare memory.
Waiting is bounded by twice the window, the hard process ceiling and available
memory. Count pending reservations and registered inputs together, before SQL.
Limit one workspace to half the retained bytes, allowing one larger input
within the process bound. For ordinary text, three measured intervals between
claims under continuous demand can inform a pre-hold refusal for the same
workspace, wire, model and stream mode. Never infer permission from this estimate.
The [optional ceilings](../../hosted/server/EXECUTION.md#automatic-admission-and-manual-ceilings)
only restrict Auto. A full HTTP limit returns
429 without creating a hold. Text JSON is limited to 4 MiB before and after
normalization, including after WebSocket decompression. The SSE bridge retains
at most 4 MiB of serialized history per socket, shared by up to eight lanes.
PostgreSQL enforces shared workspace limits under the existing wallet and
claim locks. The initial monitor pass attempts a non-queued pulse before
serving. Only current-epoch executor reports younger than ten seconds
contribute to the combined window. Concurrent holds are bounded by twice
that window; dispatch leaves a place for another tenant above two slots.
Without reports the fallback is 20 open holds and two active dispatches.
Manual ceilings and the 1024 safety bound still apply. Unresolved sends
retain their dispatch slots until reconciliation. A local close wakes one
ranked workspace head per identical known supply set without spending a
dispatch turn. Peer workers receive an empty PostgreSQL notification and
can recheck up to the available slot width; polling covers missed signals. While all
workspace slots are occupied, a live waiter refreshes its place without
rebuilding the supplier list. A free slot always needs a new quote. Under the physical
supplier lock, PostgreSQL orders authorized requests waiting for that same
supplier across workers: by queue entry and last confirmed dispatch between
workspaces, then by queue entry within each workspace. Waiters expire after
one second without a refresh. This does not change supplier selection, pricing,
or the retry fence.

A plain API source defaults to one physical slot. The [owner's rotation
editor](../../hosted/server/EXECUTION.md#first-funded-text-request) can select
Auto or approve a ceiling (1–32) for one credential and proxy revision,
never for a grant or local account. Auto also caps growth and admission at
the fresh executor window, falling back to one without a report.
A shared window starts at one and adds a slot after four successful
completions per current slot under contention on the same binding. It keeps
at most 16 recent service times per source. Compare claim to terminal evidence
with the median of at least two samples from the last five minutes for the
same binding, stream mode, cache-hit state and input/output size bands.
An increase of both 50% and 25 ms resets the streak and pauses growth for
30 seconds. It is not proof of a provider fault: this interval also includes
local processing and transport. A supplier incident or extended cooldown
halves the window, with one recovery trial at a time.
Old completions cannot clear a newer incident. Quote width is advisory:
the source lock, active and uncertain sends, workspace limit, proxy capacity
and purchase bounds still govern the final claim. Revocation and probes
continue to test for **any** outstanding send.

An optional rolling minute is keyed by physical account or API source,
not model, process or workspace. Only configured members record claims.
The existing supplier lock serializes the final check and purchase; the
transaction records one position on dispatch, not on quote or replay.
Expiry is checked at admission independently of batched maintenance.
An RPM edit preserves the concurrency window. Account roster updates and
new model bindings both project the saved rate. The owner revision includes
configured limits and binding revisions, not transient load. The owner read
reports occupancy and pressure with the roster; it omits stale executor
observations. No polling loop or extra per-request client read is required.

For a proxied text route the dispatch transaction also serializes on an
installation-specific HMAC of the saved route. It counts active generations
and bounded auxiliary operations, not waiters. Closing the transport releases
the proxy slot but never frees an uncertain supplier or financial hold.
Short checks and cache operations have separate expiring permits. The shared
window starts at four or a lower configured ceiling. A slow connection or
tunnel under contention reduces the destination's window first. Distinct
congested destinations can reduce shared capacity. Recovery is additive.
Different models on one endpoint are not independent votes. The executor
measures continuous transfers separately from connection phases, supplier
TLS, first-token latency and token gaps. Only the first sustained transfer
per connection and direction votes (at least 256 KiB over at least 10 ms,
no gap above 100 ms). Multiply rate by observed occupancy to approximate
aggregate throughput. Under contention, three of four samples below one
third of baseline halve the window. A healthy window can restore one slot.
Bandwidth feedback expires after 60 seconds. No synthetic speed tests are sent.

All strategies first preserve authorization, route compatibility, physical limits,
[paid fallback consent](#paid-api-fallback-for-subscription-offers),
[API purchase limits](HOSTED_ACCOUNTING_TARGET.md#api-purchase-limits), provider waits, execution certainty
and continuation ownership. Within those constraints, Automatic balances
independent work and fresh expiry/resource evidence while retaining eligible
warm conversations. Expiring first prioritizes
fresh deadlines for independent work; round-robin/request shares and primary/reserve
retain their explicit user-selected meaning. Reuse the current core definitions
in [Core and Desktop](ROUTING.md#pool-and-execution), not another Hosted scoring formula.

The restricted text worker pins the mode and member order on the hold.
Round robin uses the core's reservation cursor per model in the process; holds
with different policy revisions share that cursor but apply their pinned order.
The local reservation is visible to parallel selections; the database claim
commits it. A refused claim releases its provisional turn. A restart resets the
cursor. This is not a global sequence or a guaranteed dispatch share.

HTTP Responses executors share an optional five-minute preference in 4,096
direct-mapped, unlogged PostgreSQL slots. Match the full digest of the scoped
cache label, key, model, scope and admission epoch, never just the slot. Save
only opaque request references and times alongside the digest. A completed
and settled request with final supplier evidence can refresh its own route;
a busy-owner spillover can record a spare without renewing the original.
The current quote must still contain the item and rate revision. A cache miss
or skipped write grants nothing and the table is not a conversation store.

For paid API supply, Automatic chooses the lowest estimated purchase cost among
stable, interchangeable routes for the requested offer. Hosted supplies approved
[source rate cards](HOSTED_ACCOUNTING_TARGET.md#api-source-rates-and-the-public-tariff) to the shared selector.
First enforce the grant, exact operation/tier, required features, ownership,
capacity and current health. Stability needs fresh qualification or observed
success under the route's health policy; an unknown route or one in cooldown
does not win on price. Compare each remaining source's **whole** rate card using
the same prepared input and output budget. Use the conservative cost unless
a recent matching cache read on the same source and rate revision supports
a lower estimate for ranking only. Affinity alone proves no saving. A busy,
cheaper warm route can get one recheck within 25 ms without holding a dispatch
slot. Only equal estimates compete on soft stability, measured first-output
latency, load, affinity and fair turns. With one suitable source use
it; with none, use the existing bounded wait/unavailable path. A cost change
cannot move a pinned turn, authorize a retry after an uncertain send, or change
the customer's tariff. This API preference does not redefine account rotation.

The [supplier recovery policy](../../hosted/server/SUPPLY.md#pool-members-and-activity)
narrows both the quote and final claim for future work. Only explicit upstream
failures on a claimed API binding count. A receipt for that attempt or an
older, closed request can settle the bill but cannot certify recovery.

The restricted API pool supports **Automatic** (default), **Round robin**, and
**Primary & reserve**. The last mode uses core `Failover` on ready bindings in the
confirmed physical-source order, bypassing cost rank, not purchase caps,
cooldowns, model blocks or permits.
New members follow the saved order, sorted by source ID. An edit binds the current
qualification scope, policy and member snapshot to one operation and receipt.
Each hold pins the committed policy revision beside its existing supply IDs.
Subsequent edits never change a held request's rank or a dispatched attempt.
Parked sources cannot serve; a source readmitted under the same ID can retain
its rank. A new qualification scope starts in Automatic.

Qualify correctness separately from efficiency. Compare policies on matched
synthetic workloads before permitted live measurements: completed/rejected work,
queue delay, starvation, member switches and unused expiring capacity. Measure
provider-reported cached tokens, first-output/end-to-end latency and supported
cost evidence separately. An affinity hit is not a provider cache hit. Current
thresholds are versioned heuristics, not an established optimum or proof of
superiority to another implementation. Explain decisions through existing bounded,
opt-in diagnostics, not continuous trace capture or a new mandatory UI panel.

### Paid API fallback for subscription offers

This is an explicit **offer policy**, not a second try after an account wait.
In Automatic mode, once the [worker](../../hosted/server/src/inference/routing.rs)
has narrowed a request to an account or other included grant, losing that
capacity while queued [cannot authorize a purchase](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs).
The separate [backup tests](../../hosted/server/tests/request_selection/text_supply_cases.rs)
seed quota observations in PostgreSQL; they do not prove a live connector
can supply that evidence.

**Off by default.** In **Pool → Members → Pool rotation settings → Model routing**, the seller
confirms the primary supply class and any named backup API connections.
An empty backup list means off. Discovery, member order, rotation
presets and **No Relay limit** do not grant permission. A replacement source
cannot inherit approval by reusing a label. An API-only offer uses its approved
APIs directly. A subscription offer without a current qualification for its
exact offer revision is not listed; it does not become API-only. The owner can
still remove backup approvals after qualification is lost.

| Subscription state for a new request | Dispatch decision |
| --- | --- |
| A compatible subscription can serve it | Use the subscription. One exhausted member is not enough if another can serve. |
| All enabled subscription routes otherwise qualified for this offer have fresh, connector-confirmed quota exhaustion | With consent, consider only the approved, stable APIs qualified for the same offer. Without consent or a usable API, take the ordinary bounded wait/unavailable path. |
| No matching subscription remains, or the only evidence is stale quota, a busy slot, an unclassified `429`, a timeout or an auth failure | Do not spend on an API on that basis. A missing reading is not evidence that quota ran out. |

Apply rotation **within** the permitted supply class. For a paid attempt, check
the request's admitted source scope against the current owner policy and
recheck exhaustion, grants, capabilities, region and [purchase limits](HOSTED_ACCOUNTING_TARGET.md#api-purchase-limits)
at the pre-send permit. A backup needs a positive monthly purchase limit with
enough remaining headroom, and no purchase component may exceed the request's
held selling rate. Changing the supply policy fences older queued requests, not
an attempt already committed.
This switch does not authorize subscription overage, credit purchases or quota resets.

A subscription rejection can lead to a paid send only with proven
pre-execution rejection or non-send, replayable input, no client-visible output
and valid ownership. Respect the remaining retry budget and scoped provider
waits. Never move an opaque continuation or retry an uncertain
send. Once quota recovers, new independent requests use subscriptions again.
An in-flight stream finishes on its route; a new turn pinned to a now-disallowed
route gets the existing continuation error, not a silent migration.

Keep one logical request, one customer hold and its original selling tariff.
Record the consent revision, exhaustion evidence reference and purchase cost
basis on the paid attempt in owner Usage. Customers see their normal receipt
or a capacity error, not the supplier's identity or a prompt to top up their
own wallet because the seller ran out of funds.

Alongside qualified API connections, the standard build supports opt-in
[primary-host account supply](../../hosted/server/SUPPLY.md#server-account-supply)
for HTTP Responses (JSON/SSE) and native image generation and edits. The
selected executor, plan and account rules determine capabilities, not an
additional Hosted sign-in allowlist. Control retains the grant and checks
each single-use dispatch against the model and current inventory. Images
reserve a per-result tariff and use the shared account scheduler, never a
text quote or a provider purchase. The text process has only a private, authenticated loopback link
for this path. Remote egress workers never receive the account grant.
Synthetic dispatch coverage is not [HD-01](HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed)
approval: real shared supply still requires exact qualification, quota
evidence and permission for the intended use.

### Pool model controls and catalog order

The web owner panel retains local-pool management semantics for every qualified
account/API-source family. Its capabilities come from the backend; the browser
does not calculate eligibility, rotation order or effective prices. The paired
Desktop console retains its [limited scope](#desktop-hosted-scope); parity here
means the full web owner panel versus local Computer-mode controls.

Keep these controls distinct:

| Control | Authoritative effect |
| --- | --- |
| Connection membership, enable/drain and per-member model rules | Determine which saved capacity may serve an eligible request; saving a connection does not admit it. |
| Pool-wide model enablement | Combine with member rules, grants and qualified routes. Effective disablement fences new admission/dispatch; it does not delete history, reprice reservations or silently cancel dispatched work. |
| Public catalog publication | Controls which safe descriptors/offers are exposed; visibility alone grants neither route access nor execution capacity. |
| Retail tariff and supported context/service-tier variants | The seller sets [a markup or fixed selling rates](HOSTED_ACCOUNTING_TARGET.md#api-source-rates-and-the-public-tariff) and publishes one tariff per offer. The serving route does not set the customer's price. |
| Company/model display order | Changes presentation only, never member rotation, eligibility, capacity or billing. |

Group models by validated catalog publisher/company identity, for example OpenAI,
not by the serving account's sign-in method, gateway address or a guessed name
prefix. A mixed-model API source can contribute to several publisher groups.
Unresolved publisher metadata stays neutral rather than inventing an attribution.

The backend owns one revisioned `modelDisplayOrder` of complete company blocks,
including paid sources and account models from the primary host or the local
workspace. Owners can reorder whole groups and models within their own group;
dragging cannot change a model's publisher. Reset restores the default order.
Keep disabled models and the relative order of saved rows. PostgreSQL supplies
publisher blocks and saved positions. On reads and writes, `relay-core` inserts
new account models inside each block using the same catalog order and merge
as Desktop. A read does not pin the new rows. Paid inventory keeps its discovery
order for unsaved rows, independent of local bindings. Append new groups after
saved groups and reject stale writes. Member editors and source prices follow
the owner layout. Customer Models, Status, key choices and `GET /v1/models`
keep the applicable relative order after their own access filtering. Search
and collapse do not rewrite it.

Show the model's readable name, effective state, currency and price unit
(per million tokens or per image); retain the exact ID for copying/details. Keep input, cache and output rates
and applicable variants distinguishable. Blank/unknown is not free, and an enabled
switch does not imply a runnable paid route. In **Pool → Model rules**, open a model
to see its effective rates and edit its tariff. **Connections → API providers →
Edit → Models** opens the pricing controls in source context. H04 owns tariffs;
H07 owns grants, order and activation.

For the standard shared offer the owner approves a revisioned audience policy
once, not a list of individual customers to add to a pool. H07 applies it to eligible
existing and newly registered workspaces and rechecks it on reads and dispatch.
A private/restricted offer still needs its own explicit grant. Discovery can match
an already approved exact offer, but cannot create a new tariff, grant or permission.
Removing access also invalidates stale key/catalog views; it does not rewrite receipts.

## Provider onboarding and native API surfaces

A connector records provider/product, credential kind, region, exact API/version,
features, limits, usage/quota method, pricing, permission review, and revision.
Revalidate its official contract at implementation time; provider/example URL
tables are not evidence that a model or plan supports a surface.

Pin the **client contract** at publication and the **supplier protocol** on
each qualified route. Use native forwarding when they match. When they differ,
require an explicitly qualified conversion through the shared Core codecs.
For example, the [restricted HTTP matrix](CONNECTION_METHODS.md#hosted-client-and-supplier-protocols)
includes Responses to Claude Messages on a specific included grant. This
does not enable the reverse direction, every tool or the account bridge.

Qualify each direction, model, connection revision, feature profile and
delivery mode separately. Check the expanded request bound, tool calls and
results, continuation ownership, terminal events and native usage through
settlement. A sign-in, catalog refresh or Desktop test cannot enable a server
route. Reject unsupported semantics before a send; never drop fields or
change the published protocol to fit an available supplier.

Versioned mappings must establish the same underlying model and model provider;
a matching public name is not enough. The [paid API backup](#paid-api-fallback-for-subscription-offers)
is a separately qualified route for the same offer, not a substitute model or
a credential swap. Credential rotation stays within the same provider, product,
model, surface, compatible capabilities and retry contract. Relay keys are
replaced with only the selected vault credential at the provider boundary.

Do not sell a route without permitted commercial use, supported billable usage,
a valid tariff, and finite enforceable reservation bounds. Otherwise keep it
private/BYOK-only where permitted, or disabled for paid serving.

### Server-side provider connection onboarding

The owner has two explicit entry paths: authorize/import a supported connection
directly into Hosted, or transfer a selected local connection through the
[preview/apply/recovery flow](#local-and-hosted-pool-transfer). Neither requires
Desktop to remain an inference or renewal hop. Provider connection sign-in is
separate from the owner's passkey and the customer's Google/Telegram/OIDC identity.

For direct onboarding, choose a qualified family and method. Hosted owns the
authorization attempt, binds it to the authorized actor, installation, connector,
intended principal/target and expiry, and validates completion before vault storage.
Browser consent remains available only on compatible installations before
strict activation. In strict mode use the [trusted Desktop pane](#desktop-hosted-scope).
Exact redirects, registration and renewal must be qualified for each provider. A local-only
flow is not automatically valid on a server: offer a qualified transfer or sign-in
method, not an invented callback or silent grant reuse.

Cancellation, timeout, duplicate completion and replacement fence older attempts.
Expired or terminal attempts discard temporary exchange secrets and retain only
the bounded safe outcome required by the authentication/audit retention policy.
Reauthentication preserves the intended connection's settings and rejects a
different principal unless an explicit replacement operation is approved. Persist
the issuing authority and credential generation; coordinate refresh through the
existing ownership boundary. Browser persistence, logs and normal API projections
never receive provider secrets. A saved connection remains outside the runnable
pool until explicit admission and exact-route qualification succeed.

### From connection import to first offer

SC-09 starts after [owner provisioning](HOSTED_DEPLOYMENT_TARGET.md#owner-setup-and-readiness). An owner
opens **Connections** on the named installation. Choose the entry path according
to where the credentials already live; never ask for a customer's Relay key.

| Starting point | Owner action | What can be saved |
| --- | --- | --- |
| A new provider account connection | **Accounts → Add** → qualified connector and issuing method → approved provider consent. If the connector supports file import, explicitly select its supported credential file instead. | Match the verified provider principal and issuing method, not a display name/email. File input is bounded and transient. No scanning browser profiles, cookies or local app folders. Do not import renewable credentials still managed elsewhere outside the fenced transfer flow. |
| An API provider | **API providers → Add** → label, allowed base URL/protocol, write-only provider credential and intended proxy/direct route. Review observed models or declared IDs awaiting qualification. | One source with a protected credential reference. Editing a label is not reauthentication; changing endpoint, credential or proxy invalidates relevant observations. A typed model ID is not proof of support. |
| An existing Desktop connection | Choose the transfer supported by that destination. Review the installation, selection, proxy and effect on the original before confirming. | A paired device can copy eligible static sources in compatibility mode. The [local account move](CONNECTION_TRANSFERS.md#local-account-move) is a different path. For remote OAuth, require [one refresh owner](CONNECTION_TRANSFERS.md#future-remote-transfer) and independent qualification or use supported destination sign-in. |

1. **Preview.** Show the destination, safe source/issuer label, the effective
   proxy (specific, inherited or explicitly direct), dependencies and the effect
   on the source. For a batch, mark each row new, already present, conflicting
   or unsupported. Select only eligible rows. A preview may stage expiring
   protected input for a direct, explicitly submitted import; Desktop transfer
   preview sends **metadata only**. Neither admits, publishes or overwrites. Any provider check
   with an external effect is a separately named action.
2. **Confirm.** Bind the selected item IDs, intended principal/target, destination
   revision and proxy mapping to one operation. An unchanged duplicate is a no-op
   and retains its existing settings/membership; a different identity, authority
   or binding is a conflict, not a merge by name or host. Resolve it explicitly or
   skip the row. Confirm against the latest revision before committing any change.
3. **Read the result.** Report each row as saved outside pool, unchanged, blocked,
   awaiting ownership verification or failed, with a safe reason and operation
   reference. A durable write failure is not “saved.” After a lost reply/restart,
   look up that operation; retry only proven failed rows after a fresh review.
   Cancel/expiry discards unused staged secrets, never a committed credential or
   the only recoverable OAuth generation. The [proxy contract](#preserve-the-effective-proxy-during-transfer)
   applies through discovery, renewal and dispatch, including after Desktop closes.
4. **Admit.** In **Pool → Members → Add member**, choose from saved inventory,
   review and confirm. A Connections shortcut opens the same membership action.
   Adding from inside the picker returns to the selection; it neither admits
   silently nor resumes a paused member. Membership is not evidence of a runnable
   route. A blocked member shows the repair target, not a green activity light.
5. **Offer.** Reconcile core discovery; an unseen model appears in the owner's
   publisher group. In **Pool → Model rules**, open the model, validate the applicable
   price components/bands and audience, then review and publish. The published
   tariff changes on activation. Public listing, customer grant,
   key eligibility and [observed status](#model-status-history) are separate reads.
   A missing tariff or permission stops at the owner; no frontend model constant,
   made-up rate or backfilled green interval.

SC-09 ends when a qualified client request can be admitted under the approved
offer. Importing inventory must also be useful on its own: the owner can stop
after step 3, sign out, and later find the parked connection without having sold
anything.

The [compatibility-mode copy path](../../hosted/server/SUPPLY.md#copy-desktop-api-sources)
previews up to eight native Responses sources for one destination and saves them
one at a time. The pairing grant reads inventory;
it cannot write. In **API sources** at `/admin/connections?tab=api#desktop-access`, the owner uses a
[one-use confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action) to approve a ten-minute grant for the exact installation,
device revision, source, and reviewed route. Desktop confirms separately, checks the approval
and re-reads the saved source. A change to the reviewed address, key or proxy
requires a new review. A private transfer worker commits the connection and
receipt with its vault slots; the browser handles only review metadata. Resolve
an uncertain write with the same operation. Local model rules, prices, and
membership are not part of this copy.

## Request lifecycle

### Paid ingress and dispatch boundary

Hosted registers an allowlist of method, path, operation and transport at the
server, not the whole [Desktop/LAN router](../../crates/relay-core/src/gateway.rs).
A qualified text offer pins one [client API](#provider-onboarding-and-native-api-surfaces).
The [HTTP handler](../../hosted/server/src/inference.rs) recognizes Responses,
Chat Completions, Messages, Gemini Generate Content and Gemini Interactions.
The [key catalog](../../hosted/server/inference.openapi.yaml) returns exactly one
`supported_endpoint_types` entry per text model. `wire_api` is omitted for
Responses. [Supplier selection](../../hosted/server/src/inference/routing.rs)
checks the approved native binding or exact conversion. It cannot switch
the offer's protocol or inherit the [Desktop conversion matrix](PROTOCOLS.md#shared-conversion-architecture).
The [account bridge](../../hosted/server/SUPPLY.md#server-account-supply)
has its own narrower operation set.
A new core route, alias or WebSocket upgrade is closed until it has its own
authorization, grant, finite bound and evidence contract. Catalog/status reads
cannot cause inference. Do not translate customer credentials to a shared local
key or create independent per-tenant schedulers that each count the same member.

Pass a server-created workspace/key/request context to the shared execution
path. Before **every physical generation send**, including an eligible retry or
connector-internal generation, obtain a host acknowledgement for the fenced
attempt against the same logical request and approved bound. If the fence or its
commit cannot be confirmed, do not send. If a send may already have happened,
reconcile the original attempt; a lease expiring is not proof of non-execution.
The core [usage callback](../../crates/relay-core/src/usage.rs) is an observation,
not a durable pre-send permit, a payment receipt or proof of non-execution when absent.

A client WebSocket upgrade authenticates a transport, not future turns. Each
generation on it needs current key/grant/mode checks and a distinct request and
reservation. Recheck before send even on reused upstream sockets. Control frames
do not create billable generations. Do not reuse a handshake idempotency key for
multiple turns; leave paid client WebSocket closed until the exact client has a
qualified turn correlation, duplicate/reconnect and status contract.

The [current Responses listener](HOSTED_INGRESS.md#responses-websocket) is
for loopback qualification only. The worker tunnel on a public domain does not
open customer WebSockets. Durable recovery below is a target, not a guarantee
that a reconnect restores an upstream parent.

Gemini [text continuation](../../hosted/server/EXECUTION.md#gemini-text-continuation)
binds a fingerprint of the provider token and original request to the key and
qualified supplier in PostgreSQL for up to five minutes across workers.
The terminal record and fingerprint are committed together. Each hop makes its own reservation;
the output limit stays cumulative and prior output contributes to the input
bound. A missing binding can recover an accepted operation's ID, not dispatch
on another route. Stream reads and delivery stay within the saved close window.

Cache writes use independent selling rates and purchase revisions. Each
admission and send checks the exact supplier, workspace, transport, TTL
combination and prewarm evidence. Reserve for a write or miss, never for an
assumed hit. Zero-output operations have no output reserve. Settle ordinary
input, reads and writes by TTL from provider usage, not the requested cache mode.

### Execution and reconciliation handoff

Track execution, client delivery and accounting separately. Delivery is
an observation about the connection, not another wallet or execution state:

```text
execution: received → admitted → reserved → [queued] → dispatched → [streaming]
           → completed | incomplete | failed | cancelled | uncertain
delivery:  no output yet → [partial output] → write finished or interrupted
accounting: none → held → settled | released
                      → held_for_reconciliation → settled | released
```

`incomplete` is a known non-complete terminal result, not an alias for `uncertain`.
Preserve a safe normalized reason and the available usage evidence; do not infer
completion from HTTP 200, output delivery or payment settlement. Customer `active`
groups nonterminal execution states; accounting is a separate state machine.

1. Bound parsing/connections and authenticate key/workspace before lookup.
2. Validate request, grants, route features, context/output caps, idempotency,
   and tariff. Size prepared input before the reservation transaction.
3. Check room for the pending request and its bytes **before** placing a hold.
   This local ticket is not the optional post-reservation wait for a supplier.
   Atomically create the request and bounded reservation. Only a complete
   [new reservation](../../hosted/server/src/inference/store/reservation.rs)
   enters selection. No transaction spans provider I/O or streaming.
4. Acquire bounded physical capacity and execute through a server-created core
   scope. If prepared billable quantities change, revalidate or adjust the hold
   within approved bounds at the saved tariff before dispatch. A higher supplier
   purchase price cannot increase the customer's hold.
5. Capture upstream usage before conversion and validate completion. Record one
   logical outcome and every dispatched attempt, including uncertain failures.
   [Commit terminal evidence](../../hosted/server/src/inference/store.rs)
   independently of settlement so a failed posting cannot erase it.
6. For a route offering resume, commit reusable continuation state before
   advertising resumable success. A stateless turn needs no such checkpoint.
   Settle once and release unused funds. Disconnect cancels supported upstream
   work but does not prove non-execution or zero expense.

| Interruption | Recovery for this operation |
| --- | --- |
| Cancelled in the queue | Release the hold only after confirming no dispatch claim. Drop local queue resources even when the database reply is lost. |
| Proven non-send or rejection before execution | Only the [shared retry rules](README.md#one-conversation-several-operations) can make another attempt eligible. Require a new permit under the original deadline, supply policy and budget. |
| Claim acknowledgement lost, or a send may have reached the supplier | Look up the same attempt. If execution remains uncertain, reconcile; never resend based on a disconnect, timeout or expired lease. |
| Partial delivery, then a verified provider terminal | Keep the observed delivery gap and the actual terminal and usage. Do not regenerate the missing tail or infer receipt from a successful write. |
| Evidence committed, posting failed | Resume accounting from that evidence at the saved tariff, not from a new inference or the usage dashboard. |
| PostgreSQL unavailable | Refuse new paid permits. After recovery reconcile outstanding claims and holds, preserving uncertainty where durable evidence is missing. |

### Reconciliation and estimated settlement

Requests proven not dispatched release immediately; a missing acknowledgement
is not that proof. A possibly dispatched request without final usage gets a
finite, snapshotted reconciliation deadline; worker retries/restarts cannot
extend it. Use authoritative final usage received before closure. Otherwise
apply the first matching row at the deadline:

| Evidence | Closure policy |
| --- | --- |
| Valid cumulative partial usage with a supported, priceable component | Settle supported observed components as `provider_partial`; missing components remain unknown. Do not add an estimate on top. |
| No usable provider usage; the saved, published estimator applies to observed substantive output | Settle only the supported estimate as `settled_by_stream_estimate`, capped by the hold. Never estimate an unsupported hidden component. |
| Neither usable usage nor an applicable estimate | Release as `policy_waiver`, including when no substantive output was forwarded or the evidence is too incomplete for the estimator. Provider expense can still exist. |

Persist deadline, policy/estimator version, observation watermark, substantive
output counters, and observation gaps. Headers/heartbeats are not substantive
output, and transport writes do not prove human receipt. Overdue recovery uses
the original deadline. No route may leave a hold indefinitely.

Late usage improves expense evidence without reopening the reservation. Under
the original tariff, a lower customer amount creates one compensating credit;
a higher amount is operator exposure, not an automatic extra debit. Markup
differences alone are not a refund. Closure does not make uncertain inference
safe to repeat.

### Idempotency and SDK error responses

Authenticate first. Scope the digest of `Idempotency-Key` to workspace, key,
and endpoint; bind it to the canonical incoming request and snapshot effective
defaults. Enforce uniqueness in the request/reservation transaction.

v1 retains no generated body for duplicate replay. Planned duplicate POSTs are
non-2xx protocol-shaped errors, decided before SSE success headers:

| Condition | HTTP | Planned code |
| --- | --- | --- |
| Same key, different request | 409 | `relay_idempotency_conflict` |
| Running or uncertain | 409 | `relay_request_in_progress` |
| Terminal, original body unavailable | 409 | `relay_request_result_unavailable` |

Use the ingress protocol's error envelope, `no-store`, safe request/error-code
headers, and `x-should-retry: false`. Test supported SDKs with default retry and
ignored hints; duplicates must still have no execution/accounting side effects.
Never return empty successful JSON/SSE or suggest a new key to recover an answer.
For a same-scope, same-input duplicate, return the original logical request ID
for status lookup even if the first response was lost before headers. The new
HTTP correlation ID is not a replacement. Conflicting or foreign requests must
not disclose the prior request.

A scoped Relay status endpoint exposes execution/accounting states, usage
completeness, settlement basis, and currency/precision, not prompts, answers,
continuation content, credentials, or foreign metadata. Pending amounts are not
zero. Publish a durable deduplication window covering execution/reconciliation/
supported retries. Without a key, each POST is a new request; prompt similarity
cannot establish duplication. Existing core retry safety still applies.

## Durable continuations and restart recovery

**Default: the client keeps the transcript.** Hosted retains the minimum
scoped bindings needed for an offered continuation, separately from operation
and accounting evidence. Do not persist raw prompts, answers or tool contents
by default. Transient processing is still sensitive and must be bounded.

Use Core's [conversation identity](../../crates/relay-core/src/conversation.rs).
`LogicalConversation` groups an explicit conversation under its host/workspace
and client key. Its observation tag cannot recover private state.
`ConversationScope` additionally binds the source, authorization revision,
model and endpoint. Recheck the route-specific conditions below on every turn.

| What the next turn needs | Can it move or survive restart? |
| --- | --- |
| Complete client history | Only when the route validates the ordered history, call/result pairs and all required native state. A full-looking transcript can still depend on [worker-local signed blocks](CONNECTION_METHODS.md#hosted-client-and-supplier-protocols). |
| A provider reference | Use only the verified original owner and an unexpired binding. A persisted [Gemini continuation](../../hosted/server/EXECUTION.md#gemini-text-continuation) can cross workers within its scope, not switch accounts. |
| A live socket or process-local state | Keep the turn on its owner while valid. On loss reject dependent turns unless an independently qualified recovery path exists. [Reconnection](HOSTED_INGRESS.md#lost-replies) can recover status, not socket history. |

Do not silently start a new conversation, substitute a cache hint for a
parent or repeat a tool action. A new turn with portable history is distinct
from retrying an operation whose outcome is unknown.

### Opt-in durable checkpoints

Before enabling resume, its schema needs tenant/key-scoped `continuation_sessions`: origin
request/attempt, provider/product/member, model/endpoint/protocol, route and
adapter version, authorization generation, turn/version, call correlation,
expiry/state, and optional encrypted payload reference. Scoped lookup digests
are not authentication.

Native blocks/signatures/replay material require an explicit encrypted-state
retention policy, with independent access, keys outside PostgreSQL, byte/TTL
bounds, deletion, and schema version. They are not usage/audit records or
generated-response replay. Staff usage screens cannot read them. When content
retention is forbidden, use supported provider references or complete compatible
client history, otherwise reject resume. Metadata alone is not restart-safe replay.

Commit a completed-turn checkpoint before promising resumable success. Earlier streamed IDs
remain pending; partial tool arguments are not resumable. Restore only committed,
unexpired state after key/grant/owner/authorization/version checks. Restart is not
reauthentication; refresh preserves ownership only under the connector contract.

Advance turns with short version-CAS transactions and fenced execution leases.
Concurrent distinct turns cannot overwrite state; deliberate branches need child
identities. Expired leases imply uncertain execution, not permission to resend.
Graceful upgrades stop admission and drain/flush under a deadline. Abrupt restart
cannot preserve sockets or unobserved output; uncertain work enters reconciliation.
Persist hard quota/retry deadlines separately from disposable affinity/cache hints.

For supported OpenAI routes, apply the shared
[migration contract](../../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations):
retain ordered configuration/tool updates and native reasoning under the same
provider/end-user/organization identity. Neither a matching cache key nor restored
metadata proves reasoning reuse. Keep provider-native compaction distinct from
summary reconstruction.

## Local and hosted pool transfer

The [current operations](CONNECTION_TRANSFERS.md) are a paired static API
source copy and a Windows account move to or from a compatible HTTPS localhost
workspace. Neither is remote OAuth transfer. The [target workflow](CONNECTION_TRANSFERS.md#future-remote-transfer)
defines the preview, single refresh owner, confirmation and recovery checks
required before supporting another destination.

### Preserve the effective proxy during transfer

Follow the [proxy dependency contract](CONNECTION_TRANSFERS.md#proxy-dependencies).
An unreachable route at the destination blocks admission; it does not authorize
a switch to direct traffic.

## Delivery and acceptance

The [Hosted roadmap](../roadmaps/HOSTED.md#engineering-priorities) owns
delivery order and acceptance. Use the contract to determine the expected
result and the roadmap to find the corresponding proof:

| Contract | Required evidence |
| --- | --- |
| [Identity and permissions](#owner-and-customer-permissions), [paired devices](#desktop-hosted-scope) and [diagnostics](HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics) | [Owner and customer journeys](../roadmaps/HOSTED.md#journey-test-gates) and [screen review](HOSTED_WEB_TARGET.md#required-design-review-set) |
| [Dispatch](#paid-ingress-and-dispatch-boundary), [duplicate requests](#idempotency-and-sdk-error-responses), [hold deadlines](#reconciliation-and-estimated-settlement) and [resume](#durable-continuations-and-restart-recovery) | [Route qualification](../roadmaps/HOSTED.md#qualify-one-additional-route) and [failure cases](../roadmaps/HOSTED.md#cross-package-failure-and-acceptance-coverage) |
| [Independent account execution](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution) and [capacity](HOSTED_DEPLOYMENT_TARGET.md#capacity-and-server-sizing) | [Management restart](../roadmaps/HOSTED.md#management-restart-drill), [execution topologies](../roadmaps/HOSTED.md#execution-topologies) and [recovery](../roadmaps/HOSTED.md#h16--deployment-operations-and-recoverable-release) |

Public access stays closed until the [scenario evidence](../roadmaps/HOSTED.md#scenario-evidence-checklist)
and [commercial sign-off](../roadmaps/HOSTED.md#h17--end-to-end-paid-product-acceptance)
cover the actual installation and offer. Closing admission does not cancel
existing obligations.

## Target specifications

### [Customer balance and provider expense](HOSTED_ACCOUNTING_TARGET.md#customer-balance-and-provider-expense)

<a name="initial-tariff-and-wallet-policy"></a>[Initial tariff and wallet policy](HOSTED_ACCOUNTING_TARGET.md#initial-tariff-and-wallet-policy) ·
<a name="api-source-rates-and-the-public-tariff"></a>[API source rates and the public tariff](HOSTED_ACCOUNTING_TARGET.md#api-source-rates-and-the-public-tariff) ·
<a name="api-purchase-limits"></a>[API purchase limits](HOSTED_ACCOUNTING_TARGET.md#api-purchase-limits) ·
<a name="payment-method-builder"></a>[Payment method builder](HOSTED_ACCOUNTING_TARGET.md#payment-method-builder) ·
<a name="estimation-risk-and-provider-expense"></a>[Estimation risk and provider expense](HOSTED_ACCOUNTING_TARGET.md#estimation-risk-and-provider-expense) ·
<a name="wallet-transactions-and-contention"></a>[Wallet transactions and contention](HOSTED_ACCOUNTING_TARGET.md#wallet-transactions-and-contention) ·
<a name="money-scenarios-and-worked-checks"></a>[Money scenarios and worked checks](HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks)

### [Usage and operator views](HOSTED_ACCOUNTING_TARGET.md#usage-and-operator-views)

<a name="errors-and-production-diagnostics"></a>[Errors and production diagnostics](HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics) ·
<a name="diagnostic-audiences-and-navigation"></a>[Diagnostic audiences and navigation](HOSTED_ACCOUNTING_TARGET.md#diagnostic-audiences-and-navigation) ·
<a name="normalized-diagnostic-record-and-evidence"></a>[Normalized diagnostic record and evidence](HOSTED_ACCOUNTING_TARGET.md#normalized-diagnostic-record-and-evidence) ·
<a name="owner-errors-list-and-request-detail"></a>[Owner errors list and request detail](HOSTED_ACCOUNTING_TARGET.md#owner-errors-list-and-request-detail) ·
<a name="customer-wording-and-safe-next-actions"></a>[Customer wording and safe next actions](HOSTED_ACCOUNTING_TARGET.md#customer-wording-and-safe-next-actions) ·
<a name="browser-failures-and-unavailable-services"></a>[Browser failures and unavailable services](HOSTED_ACCOUNTING_TARGET.md#browser-failures-and-unavailable-services) ·
<a name="operations-alerts-and-temporary-diagnostics"></a>[Operations, alerts and temporary diagnostics](HOSTED_ACCOUNTING_TARGET.md#operations-alerts-and-temporary-diagnostics) ·
<a name="initial-data-policy"></a>[Initial data policy](HOSTED_ACCOUNTING_TARGET.md#initial-data-policy)

### [Data and deployment](HOSTED_DEPLOYMENT_TARGET.md#data-and-deployment)

<a name="recommended-first-production-stack"></a>[Recommended first-production stack](HOSTED_DEPLOYMENT_TARGET.md#recommended-first-production-stack) ·
<a name="deployment-topology-and-external-dependencies"></a>[Deployment topology and external dependencies](HOSTED_DEPLOYMENT_TARGET.md#deployment-topology-and-external-dependencies) ·
<a name="independent-account-execution"></a>[Independent account execution](HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution) ·
<a name="execution-on-additional-hosts"></a>[Execution on additional hosts](HOSTED_DEPLOYMENT_TARGET.md#execution-on-additional-hosts) ·
<a name="persistence-workers-and-recovery"></a>[Persistence, workers and recovery](HOSTED_DEPLOYMENT_TARGET.md#persistence-workers-and-recovery) ·
<a name="from-an-empty-host-to-paid-service"></a>[From an empty host to paid service](HOSTED_DEPLOYMENT_TARGET.md#from-an-empty-host-to-paid-service) ·
<a name="owner-setup-and-readiness"></a>[Owner setup and readiness](HOSTED_DEPLOYMENT_TARGET.md#owner-setup-and-readiness) ·
<a name="service-modes-and-public-condition"></a>[Service modes and public condition](HOSTED_DEPLOYMENT_TARGET.md#service-modes-and-public-condition) ·
<a name="price-and-model-change-walkthrough"></a>[Price and model change walkthrough](HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough) ·
<a name="maintenance-and-recovery-walkthrough"></a>[Maintenance and recovery walkthrough](HOSTED_DEPLOYMENT_TARGET.md#maintenance-and-recovery-walkthrough) ·
<a name="service-closure-and-migration-walkthrough"></a>[Service closure and migration walkthrough](HOSTED_DEPLOYMENT_TARGET.md#service-closure-and-migration-walkthrough) ·
<a name="remote-body-workers"></a>[Remote body workers](HOSTED_DEPLOYMENT_TARGET.md#remote-body-workers) ·
<a name="what-not-to-add-until-measured-demand"></a>[What not to add until measured demand](HOSTED_DEPLOYMENT_TARGET.md#what-not-to-add-until-measured-demand)

### [Capacity and server sizing](HOSTED_DEPLOYMENT_TARGET.md#capacity-and-server-sizing)

<a name="initial-operations-contract"></a>[Initial operations contract](HOSTED_DEPLOYMENT_TARGET.md#initial-operations-contract)

### [Implementation contract map](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map)

<a name="target-application-and-file-ownership"></a>[Target application and file ownership](HOSTED_CONTRACTS_TARGET.md#target-application-and-file-ownership) ·
<a name="naming-value-types-and-schema-boundaries"></a>[Naming, value types and schema boundaries](HOSTED_CONTRACTS_TARGET.md#naming-value-types-and-schema-boundaries) ·
<a name="persistent-identity-and-access-inventory"></a>[Persistent identity and access inventory](HOSTED_CONTRACTS_TARGET.md#persistent-identity-and-access-inventory) ·
<a name="persistent-capacity-and-execution-inventory"></a>[Persistent capacity and execution inventory](HOSTED_CONTRACTS_TARGET.md#persistent-capacity-and-execution-inventory) ·
<a name="persistent-accounting-and-operations-inventory"></a>[Persistent accounting and operations inventory](HOSTED_CONTRACTS_TARGET.md#persistent-accounting-and-operations-inventory) ·
<a name="transaction-external-effect-and-restart-matrix"></a>[Transaction, external-effect and restart matrix](HOSTED_CONTRACTS_TARGET.md#transaction-external-effect-and-restart-matrix) ·
<a name="canonical-execution-and-accounting-states"></a>[Canonical execution and accounting states](HOSTED_CONTRACTS_TARGET.md#canonical-execution-and-accounting-states) ·
<a name="hosted-api-and-browser-contract-inventory"></a>[Hosted API and browser contract inventory](HOSTED_CONTRACTS_TARGET.md#hosted-api-and-browser-contract-inventory) ·
<a name="owner-confirmation-by-action"></a>[Owner confirmation by action](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action) ·
<a name="control-api-wire-rules"></a>[Control API wire rules](HOSTED_CONTRACTS_TARGET.md#control-api-wire-rules) ·
<a name="configuration-and-local-data-placement"></a>[Configuration and local data placement](HOSTED_CONTRACTS_TARGET.md#configuration-and-local-data-placement) ·
<a name="design-decisions-that-must-not-be-guessed"></a>[Design decisions that must not be guessed](HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed)
