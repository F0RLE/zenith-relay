# Hosted target: deployment, recovery and capacity

[Target service](HOSTED_TARGET.md#step-by-step-scenario-map) · [Current server](../../hosted/server/README.md) · [Hosted acceptance](../roadmaps/HOSTED.md)

This chapter defines the target topology. For an existing installation use the [operator guide](../../hosted/server/README.md#operator-shortcuts); for measured acceptance use the [capacity drill](../roadmaps/HOSTED.md#capacity-drill).

[Data and deployment](#data-and-deployment) ·
[Recommended first-production stack](#recommended-first-production-stack) ·
[Deployment topology and external dependencies](#deployment-topology-and-external-dependencies) ·
[Independent account execution](#independent-account-execution) ·
[Execution on additional hosts](#execution-on-additional-hosts) ·
[Persistence, workers and recovery](#persistence-workers-and-recovery) ·
[From an empty host to paid service](#from-an-empty-host-to-paid-service) ·
[Owner setup and readiness](#owner-setup-and-readiness) ·
[Service modes and public condition](#service-modes-and-public-condition) ·
[Price and model change walkthrough](#price-and-model-change-walkthrough) ·
[Maintenance and recovery walkthrough](#maintenance-and-recovery-walkthrough) ·
[Service closure and migration walkthrough](#service-closure-and-migration-walkthrough) ·
[Remote body workers](#remote-body-workers) ·
[What not to add until measured demand](#what-not-to-add-until-measured-demand) ·
[Capacity and server sizing](#capacity-and-server-sizing) ·
[Initial operations contract](#initial-operations-contract)

## Data and deployment

PostgreSQL owns identities/workspaces, grants/keys, pool/route revisions,
wallet/journal/reservation/payment records, request/attempt/audit/import records,
and metadata for offered continuations. Bootstrap establishes tenant-scoped
references; each domain adds its own migrations (for example reservation
closure uniqueness in accounting, turn versions/expiry before enabling resume).
The [implementation map](HOSTED_CONTRACTS_TARGET.md#implementation-contract-map) names planned records and
their owners; domain packages must still finish the full DDL/constraint dictionary.

Start with one versioned release, bounded workers, PostgreSQL, an encrypted
vault and HTTPS. The [server guide](../../hosted/server/README.md#install-on-a-vps)
covers Docker Compose and native Ubuntu installation. Keep the database and
secrets off public ingress and out of committed images or configuration. Choose
a region for provider permissions and availability, user latency, residency,
payments and operations. Limit the launch to providers that work there.

Back up consistent database/vault/key material and authorized continuation state.
Restore in isolation, validate references/balances/revocation/expiry, reconcile
in-flight money, then accept traffic. Backups do not extend TTLs or revive revoked
keys. Caches are not identity/wallet/grant authority. Multiple inference nodes
require shared admission/member leases, durable ownership, and idempotent usage.

### Recommended first-production stack

Recommended deployment baseline: one region and one supported Linux host with
Docker Engine and Compose, persistent storage, off-host backups and an independent
availability check. Prioritize a complete, supportable paid product and Relay reuse.
Plan for single-host outages, maintenance windows and recovery.

| Layer | Recommended choice | Responsibility and boundary |
| --- | --- | --- |
| Shared model engine | Existing Rust `relay-core` | Reuse discovery, protocols, routing, scheduling, quotas and usage semantics; no parallel Hosted codec engine. |
| Hosted application | Rust, Axum and Tokio; one modular backend with bounded workers | Own customer identity, management, admission, accounting and jobs. Keep Hosted composition separate from Desktop; do not make Desktop a required hop. |
| Durable database | PostgreSQL | Authoritative identities, grants, tariffs, wallets, journal, reservations, payments, durable jobs and usage; never replace this authority with a cache. |
| Rust database access | SQLx with PostgreSQL, Tokio and TLS support | Explicit SQL, bounded connection pools, transactions and append-only migrations independent of Desktop SQLite. |
| Default customer website | React, TypeScript and Vite in `zenith-relay/hosted/web/` | Separately built/deployed, configurable landing page/cabinet in the same repository, using the public Hosted customer API; replaceable by an operator's own site. No Tauri or backend dependency in the browser. |
| Public edge | Caddy | HTTPS, compiled frontend assets and reverse proxy to registered API routes; qualify streaming, cancellation and reload for offered transports. |
| Secrets | Relay's encrypted vault design | Protect upstream and identity-provider secrets; use versioned references and keep encryption/recovery keys outside PostgreSQL and images. No separate HashiCorp Vault service initially. |
| Background processing | Bounded Tokio workers with PostgreSQL-backed job state | Renewal, payment reconciliation, settlement and retention; durable ownership and deduplication, not memory-only fire-and-forget jobs. |
| Database recovery | pgBackRest with WAL archiving to an encrypted off-host S3-compatible repository | Recover database and authenticated vault frames to the same point; preserve compatible configuration and recover the keys independently. |
| Observability | Prometheus, Grafana and Alertmanager | Private metrics, dashboards and actionable alerts. Export safe application/host/database metrics; financial truth remains in PostgreSQL. |
| Logs | Redacted structured application logs with bounded rotation/retention | Start without a separate log-search cluster. Never capture request/response bodies, credentials or login assertions. |

The [restricted installation](../roadmaps/HOSTED.md#implementation-baseline)
already includes PostgreSQL persistence, web clients, request accounting and
deployment tooling. Qualify the selected release and its actual integrations;
do not infer commercial readiness from those modules or reuse Desktop SQLite.

Use supported stable component releases and pin tested versions/digests together;
do not select release candidates or `latest` automatically. Rust/Cargo, Bun and
Playwright are development/build/test tools. Build static web assets in CI or a
build stage; the production request path needs neither a Bun/Node server nor a
running Vite development server. Initially pin separately built backend/frontend
artifacts from the same tested Relay release; qualify compatibility for later
independent updates. The backend also runs without the default web artifact.
Application ownership and both integration paths are defined in
[the web distribution contract](HOSTED_TARGET.md#one-repository-and-deployment-choice).

### Deployment topology and external dependencies

Target single-host layout. Each arrow describes a request path, not a shared
credential or a requirement to keep a database connection open while streaming.

```text
Public HTTPS edge
  ├─ site and cabinet assets
  ├─ management → owner and customer actions → committed policy
  ├─ approved transfers → private intake
  └─ model API → inference + Core ┬─ approved source binding → supplier
                                  └─ private account runtime → supplier

Private: PostgreSQL, protected stores, qualification and reconciliation jobs

Private operations: Prometheus + Grafana + Alertmanager + backup jobs
Outside this host: encrypted backup repository, recovery-key copy, uptime check
External integrations: configured login providers and selected payment provider
```

Only the HTTPS edge is publicly reachable; PostgreSQL, backend listeners, metrics,
dashboards and vault storage stay private. Reach operational dashboards through
an authenticated private operator channel. Route registered API paths before the
frontend fallback; an API error must never become an HTML application page.
Serve the cabinet and management UI from the configured origin, with independent
server-side privileges; a shared origin does not make customer sessions administrative.

Compose manages versioned services and explicitly owned persistent volumes, with
resource limits, restart policy, health checks and bounded logs. Run application
containers without root privileges or a Docker socket. Deliver secrets through
restricted runtime files or host credential injection, never source, images,
command-line arguments or frontend configuration. Compose secret mounts alone
are not encrypted-at-rest storage or a replacement for vault-key recovery.

DNS and the approved hosting region, Google/Telegram/OIDC application registration,
payment merchant credentials, backup storage and an alert destination are operator
prerequisites. Customer login and payments are adapters in the same backend, not
additional customer databases or wallets. Use maintained OIDC/WebAuthn libraries;
do not implement signature verification or authentication protocols from scratch.
No separate Keycloak installation is required: a self-managed identity service can
be connected through the configured OIDC contract. Choose the payment provider for
the actual merchant/region; no particular processor is assumed available.

### Independent account execution

**Today:** the [standard account bridge](../../hosted/server/SUPPLY.md#account-bridge-setup)
is hosted by `serve`. [Startup](../../hosted/server/src/auth/local_accounts.rs)
opens the encrypted account inventory and binds the private listener.
`serve-text` uses the [account link](../../hosted/server/src/account_link.rs)
for a selected account, not for ordinary API sources. The supported update
procedure for this configuration drains text and stops the old control process.
Do not run overlapping control slots or point another process at its inventory.

**First commercial release:** a compatible restart of management alone must
not interrupt existing streams or block new, eligible generations. Keep the
edge, inference, account execution and required accounting jobs running.
Management actions can be temporarily unavailable. Inference must still check
committed grants, limits, service mode and revocations; it cannot fall back to
a stale allowlist. Loss of the authoritative store is a different failure.

Use the existing private dispatch boundary rather than a second scheduler:

1. **Control** authorizes, versions and audits owner changes. Send account
   mutations to the inventory owner with an expected revision and operation
   identity. Resolve a lost reply from committed state; never reopen the
   inventory as a second writer.
2. **Inference** owns admission, the request and hold, Core selection, the
   [physical claim](HOSTED_TARGET.md#paid-ingress-and-dispatch-boundary), client delivery and
   accounting handoff. A private request is bound to one attempt, one physical
   source, its current authorization and the approved payload. It is not a
   reusable login or a request to pick another source.
3. **Account runtime** owns the protected inventory, renewal and upstream
   connection. Validate the one-use attempt and current ownership before
   sending. Return the stream, native usage and outcome to inference. Never
   issue customer grants, choose a substitute, create a hold or settle money.
   One renewal owner does not imply a concurrency limit of one generation.
4. **Recovery jobs** reconcile durable evidence under the original request
   and deadlines. Reporting, optional diagnostics and refresh work must not
   consume all capacity needed to finish dispatched work.

First isolate these responsibilities behind the current link in the backend.
Then give the account runtime its own supervised lifetime and private storage
access. Remove the old writer before activating its replacement. A module split
inside `serve` alone does not meet the restart requirement. A change that
cannot keep the live schema, link and policy revisions compatible still needs
the [maintenance procedure](#maintenance-and-recovery-walkthrough).

### Execution on additional hosts

Scale the same installation in steps. Qualify each topology separately;
neither another process nor an extra server creates provider quota.

| Placement | What it establishes | What it does not establish |
| --- | --- | --- |
| One host, one inference process | Baseline request, recovery and resource costs | Survival of host loss |
| [Several local inference processes](../../hosted/server/README.md#two-api-workers-on-the-same-origin) | Shared limits, competing claims and routing of new work | Transfer of live sockets, independent account ownership or multi-host failover |
| [Auxiliary workers](#remote-body-workers) | Bounded body processing and explicitly approved egress with one active `serve-text` | A second inference process or a standby account runtime |
| Future full execution hosts | Independently supervised inference roles admitted by the owner for specific routes under the same durable authority | A new wallet, a copy of every account, automatic promotion or a second active installation |

For full execution, [Overview → Servers](HOSTED_WEB_TARGET.md#servers-and-execution-roles)
must enroll a specific role, verify its identity, compatible build, allowed
routes and readiness, and support draining and revocation. An auxiliary
worker link cannot be promoted by changing a label. Route only **new** work
to a ready host with access to its approved supplier path. Keep turns that
require connection-local state on their owner. Do not replicate the vault to
every server or turn the private account link into a public endpoint.

All inference hosts must share workspace and physical-resource limits,
idempotency, dispatch claims and settlement through one PostgreSQL authority.
Keep one active execution and renewal owner per physical account. To move
ownership, stop new assignments, drain or reconcile in-flight operations,
exclude the old writer and advance a durable ownership generation. Check that
generation at dispatch and on renewal writes. Discard stale credential writes;
retain valid late evidence against its original attempt, never a replacement.

A missing heartbeat removes capacity from new selection. It does **not**
prove the old owner stopped, release an uncertain claim or permit a second
refresh. If isolation cannot be established, leave that capacity unavailable.
Other eligible sources can serve independent work under the existing supply
policy. Test loss of an executor, loss of the database and restoration of an
installation separately; none proves the other two.

### Persistence, workers and recovery

Keep SQLx transactions short; never hold wallet row locks or database connections
for the lifetime of an upstream stream. Reserve/commit ownership, release the
transaction, execute, then settle through the durable request state. Database
constraints and transaction logic enforce tenant scope, unique payment events,
and one reservation closure; an in-process mutex is not a financial guarantee.
Apply migrations through one controlled runner with database-level exclusion,
not competing web/worker startup migrations.

Jobs have bounded attempts, backoff, ownership leases and terminal/uncertain
states. A lease expiring after dispatch does not authorize another generation:
reconcile external effects first. Persist payment event identity and processing
state so duplicate delivery or lost acknowledgements cannot duplicate credit.
Restart recovery must preserve the existing no-unsafe-retry and settlement rules.

Vault workers publish protected local files before committing their slot references.
The authenticated `ZHV1` frame commits in the same transaction as the reference,
so PostgreSQL base backups and WAL cover both. The current database
retires a frame after its last slot reference is removed; recovery history follows
the backup and object-version retention policy. Older points still need the matching
vault snapshot. The separate account inventory is not a vault slot.
An [account checkpoint](../../hosted/server/OPERATIONS.md#pair-a-server-account-inventory-with-wal)
binds its encrypted revision and pending edits to a named WAL point. Online
capture validates the same file revision on both sides of the point without
granting a second writer. Restore requires exclusive access and the matching
fenced database. Delivery and a measured recovery window are separate gates.
Back up compatible configuration without plaintext secrets, keep
keys independently recoverable, and monitor completed off-host WAL delivery.
Follow the [backup guide](../../hosted/server/OPERATIONS.md#back-up-the-installation)
and the retention and recovery gates in the [operations contract](#initial-operations-contract).

Keep metrics labels bounded and non-identifying. Use existing redacted request
identifiers for authorized diagnostics, not raw prompts or User-Agent metric labels.
Monitor whole-host availability from outside the host; colocated monitoring cannot
report its own complete outage. Alerting and backups are first-release requirements,
not optional work after paid customers arrive.

### From an empty host to paid service

This is the target launch order, not an installation procedure for today's
build. Use the [server guide](../../hosted/server/README.md#choose-an-installation)
for a restricted host and the [roadmap](../roadmaps/HOSTED.md#public-opening-work)
to close the remaining implementation gaps.

1. Qualify the region, upstream commercial permissions, initial model tariffs and
   payment merchant; provision DNS, off-host backup storage and operator recovery.
2. Select tested, pinned Hosted backend and compatible default web artifacts, or
   qualify the operator's custom frontend. Supply Compose/static deployment recipes,
   migrations, secret-input documentation and independent web update/rollback steps.
3. Prepare private networking, persistent volumes and secrets; initialize PostgreSQL
   and the vault, apply migrations, then provision the owner through local setup.
4. Configure HTTPS/origins, passkeys, customer login providers, signed payment
   notifications, allowed outbound integrations and bounded admission policies.
5. Register approved accounts/API sources, enable qualified model routes and prices;
   check inventory parking, refresh ownership and actual active-request reporting.
6. Enable metrics, external outage detection, alerts, retention and coordinated
   off-host backups. Restore into an isolated environment and measure recovery.
7. Enter restricted `qualification` for approved identities/routes. Exercise
   sign-in, top-up, key issuance, real inference and correct settlement;
   test tenant isolation, concurrent spending, duplicate callbacks, disconnects,
   restart/uncertain execution and upgrade recovery under the qualified workload.
8. Enable paid traffic only after the [delivery gates](HOSTED_TARGET.md#delivery-and-acceptance) pass.
   Container health, a successful backup command or a model list alone is insufficient.

### Owner setup and readiness

SC-01 is exposed as an owner-only checklist in `/admin/operations/setup`. Each row
shows what is missing, why it matters, an allowed next action and observed evidence;
no technical knowledge of database tables is needed to understand the result.

The qualification checklist verifies the installed schema, the owner session
and the bound, unexpired test scope. Trial offers and sandbox methods remain
pending for public launch. It can enter maintenance without capacity or
recovery evidence.

| Step | Owner action / implementation effect | Completion evidence and safe failure behavior |
| --- | --- | --- |
| 1. Installation | Install the pinned artifact pair; validate config, private storage and migrations | Correct schema/artifact pair and required stores usable; missing/invalid secrets fail startup, not a public setup wizard |
| 2. Ownership | Complete the server-local owner ceremony and register recovery access; optionally configure owner sign-in methods and 2FA | Verified owner/passkey and documented lost-access path; qualify each optional method before enabling it |
| 3. Public entry | Set HTTPS origin, trusted edge and enabled customer login methods | Correct origins and tested callbacks/cookies; no wildcard-origin workaround or exposed private ports |
| 4. Capacity | Register an approved source, park/enable it and qualify a public model | Exact eligible source/model/protocol and current authorization; unknown availability is not a green check |
| 5. Money | Publish complete tariffs and configure at least one method in the [payment builder](HOSTED_ACCOUNTING_TARGET.md#payment-method-builder) | Approved pricing/rounding/reversal policy and verified merchant binding; no default invented prices or fake payment success |
| 6. Protection | Set measured limits, data policy, recovery secrets and outbound rules | Finite enforced values and reviewed access/privacy rules; mandatory unknowns remain blocking |
| 7. Recovery and signals | Configure external alerts and off-host backup/key recovery; run an isolated restore | Delivered alert and verified restore evidence for compatible versions, not merely a scheduled backup job |
| 8. Qualification | Run the SC-02/03 journey with explicit test authorization and the real accounting paths | Correct identity, funding, key, request, settlement and safe failure results; a paid probe is clearly labelled and bounded |
| 9. Public opening | Review current evidence and explicitly enable public service | Atomic revision-checked transition to `live`; any changed/expired prerequisite blocks activation with a specific reason |

Readiness items have `check_id`, `status`, `required`, `scope`, `config_revision`,
`artifact_revision`, `checked_at?`, `valid_until?`, `evidence_ref?`, `reason_code?`
and `next_action`. Status is `not_configured`, `pending`, `passed`, `failed`,
`expired` or `not_applicable`; a required item cannot be hidden as not applicable.
Separate automated observations, explicitly authorized real tests and reviewed
operator decisions. A checkbox cannot prove commercial permission, restore success
or an actual merchant integration. H16 defines the dependency/invalidation map;
changing credentials, origins, schema, tariffs or artifacts invalidates affected
evidence rather than carrying a stale green badge forward.

Opening or refreshing this page performs reads only. Active checks are named
allowlisted operations with explicit authority, scope, deadline and operation ID.
Checks that send messages, move money or run inference require separate informed
confirmation and the same domain limits/ledger as ordinary activity. Do not store
synthetic payments or usage in real customer reports. A test payment/reference is
marked as qualification activity without exempting its real economic effect.

### Service modes and public condition

**Current API:** `PrivateMode` in [OpenAPI](../../hosted/server/openapi.yaml)
has only `setup`, `qualification` and `maintenance`. In the
[operating workspace](../../hosted/server/migrations/0004_operating_workspace.sql),
`qualification` also denotes a persistent scope; new verified identities
can register when registration is open. It is not necessarily a tester
allowlist. [Maintenance](../../hosted/server/OPERATIONS.md#service-readiness-and-maintenance)
preserves that workspace. Neither an open registration flag nor a merchant
environment named `live` changes the service mode.

**Target:** the table below reserves `qualification` for reviewed test
subjects. Before changing its meaning, explicitly handle existing operating
workspaces, keys, scopes and pending obligations. An upgrade must not open
public access or silently replace an active scope.

One installation-level `service_control` record owns intended service mode and
revision. Every backend admission path combines effective mode, workspace/key/model
policy and runtime health; frontend controls reflect that decision.

| Mode | New registration / funding / inference | Existing work and customer access |
| --- | --- | --- |
| `setup` | Closed to public activity; only owner provisioning and non-paid configuration checks | Owner can correct setup; no customer money is manufactured for demos |
| `qualification` | Only explicitly allowlisted verified test identities/workspaces, with normal auth, money and route limits | Authorized integration tests and their real settlement/reconciliation; no customer/admin role shortcut |
| `live` | Open subject to all ordinary eligibility, capacity and money checks | Normal usage, history, billing, support and recovery |
| `maintenance` | No new registration, keys, quotes, payment intents or inference dispatch | Drain/reconcile existing work. A normal pause preserves enrolled testers' own history/status through the original approval expiry; isolated restore does not inherit that approval. |
| `closing` | No new sales, registration, keys or inference dispatch | Resolve current work, return eligible unused funds, provide receipts/export and controlled support |
| `closed` | Sales and inference remain disabled | Continue retention, reconciliation and published support/archive access; preserve records and process late payment events |

Allowed paths are `setup -> qualification -> live`, `qualification/live ->
maintenance`, `maintenance -> qualification/live` after revalidation, and
`qualification/live/maintenance -> closing -> closed`. Closure is not a normal
pause/resume operation. Reopening a closed business is a separately reviewed
migration, not a hidden toggle. In qualification mode, identity allowlisting uses
verified provider subject bindings, not display names, email equality or a public
query flag. It cannot relax production authentication, pricing or isolation checks.

Mode changes require owner browser authority, CSRF, one-use confirmation, expected revision,
durable operation ID, reason and audit. Commit mode/admission fencing together;
queued not-yet-dispatched work rechecks the new fence and releases safely if blocked.
The cutoff orders durable dispatch claims, not remote packet arrival: a claim
committed before the cutoff belongs to draining work even when sending is uncertain.
Do not call that work undispatched or release its hold without the required evidence.
Already dispatched work retains its execution/settlement policy and bounded drain
deadline. Mode changes do not authorize terminating unknown work as "not executed".
Verified callbacks for already-created payments and mandatory reconciliation continue
in every mode. Unexpected late external funds become an explicit reviewed credit/
refund obligation, not a discarded event because the shop is closed.

Readiness guards are transition-specific. Entering `qualification` requires secure
identity/storage/configuration plus the approved scopes and prerequisites for the
selected tests, not a prior successful result of those same tests. Entering `live`
requires all applicable public-launch evidence. Entering a more restrictive mode
does not require healthy capacity or a successful backup. If the control database
is unavailable, existing fail-closed admission/local recovery procedures stop new
effects; do not report a persistent mode change that never committed.

Public condition is a safe projection: `operational`, `degraded`, `maintenance`,
`unavailable` or `closed`, with observation time, freshness and a localized reason.
It exposes no account identities, inventory, queue/customer details or raw errors.
Mode `live` alone cannot report healthy capacity. Stale/unreachable status is unknown,
not healthy; the cabinet preserves that distinction. Put a banner in the cabinet
and public entry, including any announced window in the viewer's timezone with UTC
available. A deployment must publish a support/outage destination reachable without
this backend; the existing external monitoring verifies it. Do not require another
status microservice, and do not claim the backend can report its own total outage.

### Price and model change walkthrough

SC-06 separates draft, announced and effective configuration. Restricted
Responses offers use immutable commercial revisions by installation and exact
model ID.

1. In **Pool → Model rules**, choose immediate or scheduled increases before
   selecting a supplier price or saving group prices. A change to any priced
   component in any context range can be an increase. The UI converts the
   local time to Unix seconds. The server rejects past dates and supplies its
   own timestamp for immediate changes.
2. The server validates the review, costs, scope and revision. Untimed
   increases retain the 24-hour default. Model withdrawals still require a
   full day's notice.
3. The plan and optional inbox announcement commit together. The inbox
   compares the new terms with the pinned basis, not the latest price.
   The customer catalog shows scheduled terms independently of inbox delivery.
4. Before the deadline, apply a pending price now, reschedule it or cancel.
   A replacement retires the prior announcement and preserves the reviewed
   terms. Cancellation replaces the announcement for its original recipients.
   Operations bind the plan ID and revision; a retry cannot edit a successor.
5. The worker activates the plan once after the deadline. A price increase
   changes terms for new admissions only; each existing hold keeps its saved
   tariff. A planned removal stops new admissions and fences unsent work, which
   releases its hold. Already sent work settles at its saved tariff. Models
   displays the effective scheduled price revision and local time; request receipts
   retain their own tariff IDs. A different API supplier may serve the same
   qualified offer but cannot substitute another capability or tier.

If activation is due but the required runtime revision cannot be applied, mark the
affected route unavailable for new admissions until consistent; do not silently
continue an old price/removal policy. Restart and duplicated activation jobs use
the same change identity and original effective time. Already-held work follows
the explicit saved-price/route rules, never a blanket second charge.

Price decreases may take effect immediately after explicit publication. Emergency
access/capacity/security disable may also be immediate, with reason and notice as
soon as possible; never keep a dangerous or unauthorized route running just to meet
a notice window. Emergency disable cannot be used as an unannounced price increase.
In the restricted pool, **Suspend model** requires a reason and an exact,
rule revision. It commits the admission and dispatch fence, audit
receipt and tester notice together, and supersedes any pending plan for that
model. No recipients does not block suspension. Republication never revives
pre-suspension permits.

A new tester approval does not reset the last published prices.
Republishing the same prices and request bounds under a new approval needs fresh
supply, but does not change the publication revision.
Activation can update terms while service is in maintenance or a model is
disabled, but cannot re-enable it, extend tester approval or grant access.
The existing key/workspace spend caps remain enforced; H09 fixes their exact units,
windows and reservation treatment rather than treating a warning as a hard budget.

### Maintenance and recovery walkthrough

SC-07 covers installation-wide changes and recovery. A compatible update
limited to management follows the [independent restart contract](#independent-account-execution)
once qualified. The current account bridge still requires a drain.

| Step | Required action | Observable stop/recovery condition |
| --- | --- | --- |
| 1. Announce or declare incident | Record reason, affected public capabilities and planned window if known; notify through configured channels | No invented restoration estimate; emergency incidents may start immediately |
| 2. Fence new effects | Enter `maintenance` and stop new funding intents/inference dispatch | New work is rejected safely, including queued work rechecked at dispatch; signed existing-payment callbacks still reconcile |
| 3. Drain and account | Wait for active work within its established deadline; persist observations, holds and job fences | No forced success/free cancellation; unknown executions remain uncertain and are never blindly resubmitted |
| 4. Protect state | Verify the compatible off-host recovery set and keys before a risky change | Failed backup/restore preflight blocks the change; mandatory evidence is not deleted to free space |
| 5. Change or restore | Follow the pinned upgrade/compatible recovery procedure with one migration owner | Mixed schema/binary versions fail safely; use documented roll-forward when rollback is incompatible |
| 6. Reconcile before reopening | Reapply revocations/tombstones, resolve payment/hold state, verify jobs and permitted capacity | Restored old credentials or missing financial evidence prevent reopening; no old snapshot is assumed complete |
| 7. Verify and resume | Run read-only/local checks while paused; explicitly enter restricted `qualification` for necessary external tests, then revalidate before `live` | No inference bypass inside maintenance; actual recovery evidence/current revision required, alert acknowledgement is not a health check |
| 8. Close communication | Mark the incident resolved and send one recovery update | Preserve audit and a safe incident summary without transcripts, credentials or customer payloads |

Every runbook names the command/UI action, required authority, expected safe output,
maximum wait, stop condition, escalation destination and rollback/roll-forward path.
H16 supplies tested executable instructions for the shipped artifact; these planning
steps are not commands to run on a user's live installation. Include separate drills
for lost owner access, vault-key loss, database outage, full disk and absent backups.

On an isolated copy, [restore-fence](../../hosted/server/OPERATIONS.md#fence-an-isolated-restore)
is stricter than ordinary maintenance. It prevents the restored server from
starting and blocks new merchant claims and automatic credit replay until the
missing interval can be reconciled. It does not affect callback handling on an
untouched authority. With the separate vault key, `restore-vault` reconstructs
the protected files from the frames at the fenced database's recovery point.
There is no supported reopening command yet.
The [customer access replay procedure](../../hosted/server/OPERATIONS.md#reapply-customer-access-decisions)
uses receipts kept independently of the database snapshot to reapply access
changes on that exact fenced copy. It does not replace off-host backup and
reconciliation evidence.

### Service closure and migration walkthrough

SC-08 distinguishes moving the same installation from ending its business. A host
move uses the backup/restore compatibility contract, preserves identities/ledger and
keeps only one active execution/payment authority. Changing domain/origin/RP identity
requires the documented reauthentication/passkey migration path; DNS alone is not
proof that old sessions or authenticators remain valid. No dual-active restore.

For permanent closure:

1. Owner confirms `closing` with fresh verification and a durable reviewed plan:
   sales cutoff, support contact, refund process, export window and retained-record
   policy. HD-02/09 supply provider/legal deadlines; do not invent them globally.
2. Announce the cutoff before planned closure, stop new registrations/funding/key
   issuance/inference, and finish or reconcile already accepted work. A notice
   delivery failure is recorded, not treated as customer consent or permission to
   remove access immediately.
3. Reconcile each wallet's available balance, inference holds, refund encumbrances,
   payments and disputes to the journal. Offer the reviewed return process for
   eligible unused funds. A customer's requested refund is not yet a completed one.
4. Give authenticated access to scoped history/receipts and bounded exports during
   the announced window. No cross-customer archive, permanent public download or
   export of credentials/prompts; download rechecks identity and authorization.
5. Resolve unknown external refund/payment outcomes and remaining liabilities via
   the approved provider/support process. Zero active streams is not zero financial
   obligations. Do not credit balances as "refunded" until the external effect is
   confirmed and the corresponding journal transition is committed.
6. Revoke inference keys and provider access only after work/refresh is fenced;
   keep the merchant callbacks, necessary identity/support route and required keys
   usable for outstanding reconciliation/retention. Avoid deleting the vault key
   while protected records still require it.
7. Enter `closed` only with a reviewed inventory of completed and outstanding
   obligations and their assigned recovery path. Retention/deletion jobs and
   independently recoverable evidence follow HD-09/11. Final infrastructure teardown
   is a separate verified action, never a cascade from changing service mode.

### Remote body workers

The optional headless `hosted/worker` connects out to the same HTTPS origin.
It is not another `serve-text` instance. In this topology the edge owns public
connections and the primary runs one active `serve-text`. The primary retains
selection, authorization, continuation ownership, cache affinity, end-to-end
supplier TLS and settlement across its roles. Worker slots never manufacture
supplier capacity. The locked database claim and queue hint account for
older authorized waiters across aliases of the same physical account.

The owner confirms a one-use, five-minute enrollment. The worker generates
its key locally. Inside authenticated WSS, TLS 1.3 proves possession of the
presented key; the installation stores only its certificate digest and
rechecks the installation epoch, restore fence and connection ID on pulses.
Neither database credentials nor plaintext customer or provider headers travel to a node.
Treat the node as a trusted processor of the **body**, not a public proxy.

**Overview → Servers** shows the control host first, without a worker ID.
It samples the host on owner reads, not through a worker registration.
New links default to automatic capacity: twice the worker's available CPU
parallelism, capped at 32. With a fresh free-memory reading, each additional
job needs 32 MiB beyond a 128 MiB reserve. Losing that reading does not
increase capacity. The in-flight byte budget follows the measured slots,
with at most one maximum-size body per slot. A manual ceiling can only reduce this limit.
Both modes adapt to pressure; lowering a ceiling never preempts active work.
An executor chooses a fresh, enabled link by available slots, CPU, RAM, link
latency, measured network utilization, streams and bytes in flight. A byte
rate without a link speed is telemetry, not a utilization estimate. After four verified
jobs of at least 16 KiB, a bounded moving average per 64 KiB also informs
selection separately for compression and decompression. Equal scores favor
the least recently used node. Six seconds without a heartbeat removes the
node from selection; on return it starts small without old timing estimates.
Saturated or stale
nodes receive no new tasks. Pause drains; removal revokes the link on the
next control check. Only the latest bounded sample is retained per node.
The additional host never receives a SQL role, vault or independent dispatch
authority. Fresh executor gauges expire from owner reads after ten seconds.
The database keeps a current snapshot per executor, not per-request history.

The installation may explicitly allow a direct static API source to use
worker egress. Enrollment pins the approved public IPv4 set locally. Only
healthy nodes advertising a matching pin can carry the primary's TLS bytes
over an HTTP/2 CONNECT to that address on port 443. Older workers still
handle body jobs only. The direct pooled connection wins ties; no alternate
send follows a failed exchange. The chosen link holds a slot for the stream.
This changes the exit IP, not TLS ownership. It does not distribute OAuth,
move existing WebSockets, bypass an assigned proxy or remove the primary
from the data path.

Large slow uploads can be buffered on a node after authentication. The
primary checks length and SHA-256 before parsing, reserving or dispatching.
A lost upload returns an error before dispatch. Gzip input without a client
digest stays local. For gzip responses, independently compressed blocks are
checked against original bytes before delivery. Tiny deltas and keepalives
do not wait for a worker. A lost or invalid block switches to local stored
blocks in the same gzip member without another generation. No cross-host
handoff of an open supplier connection or customer socket is implied.

### What not to add until measured demand

- **Redis:** not a launch dependency. Add only for an evidenced cache or shared
  ephemeral-coordination need with defined outage semantics; never make it wallet,
  identity, grant or settlement authority. Shared admission/lease correctness must
  precede multiple inference nodes, whether implemented with PostgreSQL or another tool.
- **Kafka/RabbitMQ, microservices and Kubernetes:** not required for the initial
  durable worker model. Split/deploy independently only for a measured capacity,
  failure-isolation or operational requirement, not for the number of registered users.
- **Loki/ELK, ClickHouse and separate analytics storage:** defer until bounded logs
  and indexed/aggregated PostgreSQL usage demonstrably cannot meet requirements.
- **Managed PostgreSQL or multiple hosts:** evaluate when recovery/availability
  objectives or measured contention exceed the single-host baseline. Qualify the
  replacement's PITR and vault consistency; replicas and Redis alone do not supply
  shared scheduler ownership or safe money recovery.

Implementation references: [SQLx](https://github.com/launchbadge/sqlx),
[Caddy reverse proxy](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy),
[Compose in production](https://docs.docker.com/compose/how-tos/production/),
[PostgreSQL PITR](https://www.postgresql.org/docs/current/continuous-archiving.html),
[pgBackRest](https://pgbackrest.org/user-guide.html), and
[Alertmanager](https://prometheus.io/docs/alerting/latest/alertmanager/).
Revalidate selected versions, compatibility and configuration during implementation.

## Capacity and server sizing

No unmeasured hardware-to-user/generation promise. Distinguish registered users,
active users, concurrent generations, and request shape. Effective capacity is
the minimum of server/database/worker capacity, eligible physical-member limits,
provider quota, workspace limits, and key limits. Shared upstream principals
need a shared quota fence; aliases and protocols are not extra slots.

Bound per-key/workspace/global concurrency, queue age, bodies, stream duration,
and reservations. Select limits from the real request mix and measure active
streams, p95 admission/DB/lock waits, 429s, CPU/memory/network, settlement lag,
and vault/refresh failures. Add another inference node only after its shared-state
and recovery contracts exist, not from a speculative server-price table.
Run the [capacity drill](../roadmaps/HOSTED.md#capacity-drill) for the actual
topology. A short-response throughput result does not qualify the
[long-stream peak](../roadmaps/HOSTED.md#long-stream-peak).

### Initial operations contract

Use one region, one version-pinned API image and PostgreSQL with bounded workers;
no Redis, Kubernetes or distributed scheduler is required for launch. HTTPS
terminates at a documented reverse proxy that passes SSE without buffering.
Enable and qualify WebSocket upgrades only for explicitly offered routes.
Expose only public HTTPS; database, vault and internal
API ports stay on private/loopback networking. Keep owner management separately
authorized even when it shares the origin. DNS/TLS, trusted proxy handling, secret
injection and persistent-volume ownership are part of the installation guide.

Separate liveness (process responding), readiness (required durable stores and
runtime available) and a synthetic end-to-end inference check. Provider outage or
an empty pool is degraded service, not proof the process must restart. Alert on
failed settlement/reconciliation, oldest hold, database/disk pressure, stale
workers, vault/token-refresh failures, error/429 rates and missing backups.
Never put customer IDs, keys or arbitrary User-Agent values in metrics labels.

Planning objectives, to prove in drills before claiming them: no more than
15 minutes of durable-data loss (RPO) and recovery within 2 hours (RTO).
Daily backups alone cannot satisfy that RPO: archive PostgreSQL WAL, including
the transactional vault frames, at least every 5 minutes. Do not claim the
objective or accept paid traffic without proven recovery. Keep encrypted off-host copies and an independent
recovery-key copy; test isolation/restoration monthly and before risky migrations.
Restore with ingress closed, reconcile payments and requests, reapply revocations
and expiries, then perform a controlled inference test before reopening.

Installation-wide updates use an immutable version/digest, a preflight compatibility check, tested
backup, stop-admission/drain/flush, append-only migrations, readiness checks and
an inference smoke test. Do not roll back only the binary across an incompatible
schema. Document data-loss/payment-reconciliation consequences before any restore.
Abrupt termination is uncertain execution, not permission to resend requests.

Launch policy defaults: bound queued requests to 30 seconds and adapt workspace
capacity to measured executor windows, subject to operator and member ceilings.
Enforce per-key limits without multiplying
the workspace budget. Start a new request only when capacity and reservation
bounds are valid; explicit 429/503 errors include safe retry guidance. Global
concurrency, maximum prepared body, route output cap, paid request duration and
reconciliation deadline are required deployment settings selected from tests, not
unlimited defaults. A suggested reconciliation deadline is 15 minutes after the
execution becomes terminal/uncertain, snapshotted once and never extended by retries.
These Hosted bounds do not silently change the existing local runtime contract.

The operator runbook covers lost admin credentials, identity-provider outage,
expired upstream login, exhausted quota, stuck streams/holds, payment webhook
failure, disk full, migration failure and lost vault key. It distinguishes
disable/admission drain from data deletion, gives safe recovery checks, and never
requests customer prompts or provider secrets for routine diagnostics.

A restored database's own revocation/tombstone tables cannot prove what happened
after its restore point. HD-11 must specify an independently recoverable revocation/
deletion history or a conservative credential-invalidation/re-enrollment procedure,
and a financial reconciliation path for missing recent events. Fence keys/scopes
whose dispatch or idempotency claims could have been lost. An empty restored
lookup cannot authorize replay; reconcile the missing interval or keep that
authority disabled. A verified merchant statement can restore a funding event,
not prove that an inference was never sent. Keep ingress closed
when the evidence is insufficient. An RPO tolerance is not permission to silently
lose customer funds, resurrect deleted data or reactivate old access.
