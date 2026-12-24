# Hosted roadmap and release criteria

**Current stage: restricted service, not a public launch.** Use
[engineering priorities](#engineering-priorities) to choose the next task
and [release blockers](#remaining-release-work) to decide what can ship.

| Question | Where to look |
| --- | --- |
| What can I run? | [Server guide](../../hosted/server/README.md) · [Web app](../../hosted/web/README.md) |
| What does the checkout demonstrate? | [Implementation baseline](#implementation-baseline) · [Local coverage](#local-coverage) |
| Where is the running code? | [Architecture map](../architecture/README.md) · [Hosted request path](../architecture/README.md#hosted-text-request) |
| How should the full service work? | [Lifecycle](../architecture/HOSTED_TARGET.md#step-by-step-scenario-map) · [Screens](../architecture/HOSTED_WEB_TARGET.md#screen-inventory) |
| What do I do next? | [Engineering priorities](#engineering-priorities) · [Account runtime cutover](#account-runtime-cutover) · [Delivery stages](#delivery-stages) · [Public opening](#public-opening-work) |
| Which work depends on what? | [Package dependencies](#package-dependency-map) · [Release blockers](#remaining-release-work) |
| What evidence is required? | [Funded request regression checks](#funded-request-regression-checks) · [Journey tests](#journey-test-gates) · [Failure cases](#cross-package-failure-and-acceptance-coverage) · [Scenario checklist](#scenario-evidence-checklist) |

## Engineering priorities

**Next: separate account execution from management.** The
[package map](#package-dependency-map) lists dependencies, not a second queue.

| Order | Starting point | Next action | Move on when |
| --- | --- | --- | --- |
| P0 · 2. Separate account execution | Management currently owns the [account bridge](../../hosted/server/SUPPLY.md#account-bridge-setup). | [Give inventory and renewal one owner](#account-runtime-cutover), then separate its lifetime from management. Drain once for the initial move. | A [later management restart](#management-restart-drill) preserves a stream, allows a new request and honors revocation without duplicate renewal or settlement. |
| P0 · 3. Scale inference | [Short synthetic loads](../../hosted/server/VERIFICATION.md#mixed-load-controls) exercise individual limits. | [Compare topologies](#execution-topologies) on matched traffic and prepare a separate [long-stream generator](#long-stream-peak). | Meet the [capacity criteria](#capacity-drill) with shared limits and reconciled receipts. Identify the limiting resource on failure. Adding helpers alone proves nothing. |
| P1 · Qualify the release | [Funded request regressions](#funded-request-regression-checks) and [other local coverage](#local-coverage) | [Change one route at a time](#qualify-one-additional-route). Verify [reservation and live Usage under load](#adaptive-reservation-and-live-usage), [continuations](#h11--continuations-and-durable-completed-turns), [upgrades and restore](#h16--deployment-operations-and-recoverable-release). | Each offered [journey](#journey-test-gates) passes on the candidate build. Exclude unqualified combinations. [Opening](#public-opening-work) requires separate approval. |
| P2 · Optimize and expand | A measured bottleneck or an additional route | Compare [ranking policies](../architecture/HOSTED_TARGET.md#shared-rotation-and-hosted-admission) before tuning cost, cache or latency. | Matched measurements show a gain. [Additional providers and full execution hosts](#post-release-expansion) are outside first-release scope. |

Use the [roadmap index](README.md) for shared changes. Independent
[bottleneck measurements](#isolate-a-bottleneck) can run in parallel.
A passing synthetic control does not establish live provider permission
or production readiness.

## Remaining release work

The current [management API](../../hosted/server/openapi.yaml) defines
`PrivateMode` as `setup`, `qualification` or `maintenance`. **There is no
`live` switch.** `qualification` can mean a persistent operating workspace
or a time-limited group of reviewed testers. Neither is a public launch
decision. Keep access restricted at the edge. See [current setup](../../hosted/server/OPERATIONS.md#restricted-customer-sign-in)
and the [proposed service modes](../architecture/HOSTED_DEPLOYMENT_TARGET.md#service-modes-and-public-condition).

| Boundary | Reuse now | What still blocks public release |
| --- | --- | --- |
| Customer and money · H04/H06/H08/H12–H14 | Identity, keys, wallet, test checkout, refunds and report paths | Finish recovery for the offered identities. Integrate an approved merchant, reconcile delayed events and reversals, and verify retained reports and exports. The signed sandbox adapter is test-only. |
| Supply · H01/H03/H07/H09–H11 | Native and qualified converted routes, private account link, vault grants, holds, claims and settlement | Prove permitted use, finite bounds, renewal, revocation, protocol features and recovery for **each offered combination**. Keep others unavailable. |
| Owner and client actions · H05/H13–H15 | Built web journeys, pairing, restricted transfers | Exercise the actual roles, denial, lost replies, accessibility, locales and installed clients. Verify proxy and single renewal ownership for any offered transfer. Pairing is not an owner session. |
| Installation · H02/H16/H17 | Restricted modes, backup, restore and monitoring checks | Prove [management restart without losing account traffic](#management-restart-drill), [capacity](#capacity-drill) and off-host recovery. Rehearse guarded opening, pause and the authorized customer journey on the chosen release. |

Use the [decision register](../architecture/HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed)
for unresolved choices. A blocked integration does not block independent
fixture work or authorize an alternative paid supplier.

### Adaptive reservation and live Usage

Use the candidate build and the [capacity drill](#capacity-drill) workload.
Keep these release checks separate from the [local regression checks](#funded-request-regression-checks).

1. **Before rollout, measure [live Usage](../architecture/HOSTED_WEB_TARGET.md#ws-04--usage-and-safe-request-detail)**
   in both customer and owner browsers under sustained and peak traffic.
   Measure admission to visible row and settlement to visible price separately
   on short and retained histories. [Database timings](../../hosted/server/VERIFICATION.md#reports-and-monthly-windows)
   alone are not browser latency. Continuous events must not stall refresh.
   Verify one row per request, correct totals after reconnect and late credit,
   stable filters and no polling in hidden tabs. Check [customer snapshots
   and live owner reads](#h12--usage-reports-export-and-retention) separately,
   including the corresponding exports.
2. **Before enabling an adaptive default on a route, compare [reservation bounds](../architecture/HOSTED_ACCOUNTING_TARGET.md#adaptive-request-sizing).**
   Replay identical known turns with and without forecasting, outside live dispatch.
   Cover new turns, full replay, long chains with unused limits, tools, cache
   misses, tariff bands, cold or stale history and explicit versus omitted limits.
   For native continuations, reject unauthorized parents and verify tenant isolation.
   Compare median and p95 excess hold, avoidable denials, latency and database
   calls. Distinguish funds held elsewhere from insufficient balance. Never
   infer the cost of a denied live request. Keep forecasting off if coverage
   is unproven or sizing adds a history query per request.
3. **Reconcile under contention.** Race two keys on one wallet and repeat with
   a lost reply, late or missing usage and worker restart. Require covered
   dispatch, the original tariff, no duplicate send or debit and no overspend.
   Reconcile both workspace modes against the [worked receipt](#one-request-statistics-fixture).

## Implementation baseline

| Shared boundary | What belongs to Hosted |
| --- | --- |
| [Core ingress](../../crates/relay-core/src/gateway.rs), [runtime](../../crates/relay-core/src/runtime.rs) and [usage callback](../../crates/relay-core/src/usage.rs) | Reuse selection, codecs and observations. The loopback router, single-key LAN wrapper and callback are not tenant admission, a durable dispatch permit or an accounting journal. |
| [Native device client](../../crates/relay-hosted-device/src/lib.rs) and [Desktop pairing](../../desktop/src-tauri/src/launcher/hosted_device.rs) | Approved devices read server inventory and can separately be granted overview, safe usage history and preparation of pool membership reviews. Applying a review and copying a static source with its proxy require separate owner approval. |
| [Public config](../../hosted/server/openapi.yaml) and [web entry](../../hosted/web/src/main.tsx) | Keep anonymous, customer and owner responses separate. Authorize reads and writes on the server. |

### Local coverage

The following paths have implementations or local fixtures. They are **not**
sign-off for deployed infrastructure, a real payment provider or live capacity.
Track [installed Desktop checks](DESKTOP.md#current-confirmation-scope)
separately.

| Area | Existing evidence | Still to verify |
| --- | --- | --- |
| Server and web | [Core admission](../../crates/relay-core/tests/hosted_execution_boundary.rs) and [bootstrap](../../hosted/server/tests/bootstrap.rs) cover shared capacity, migration, owner setup and a closed server with the built web app. | Production host, upgrade, readiness, capacity and recovery. |
| Access | [Customer journey](../../hosted/server/tests/customer_identity.rs) uses local OIDC, approval and [key lifecycle](../../hosted/server/OPERATIONS.md#customer-api-keys). [Owner recovery](../../hosted/server/OPERATIONS.md#recover-owner-access), [passkeys](../../hosted/server/OPERATIONS.md#manage-owner-passkeys), [2FA](../../hosted/server/OPERATIONS.md#require-an-authenticator-code) and [linked providers](../../hosted/server/OPERATIONS.md#owner-profile) have separate controls. | Real sign-in methods, lost access and [owner confirmations](../architecture/HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action) on the target installation. |
| Sources and devices | The [vault](../../hosted/server/src/vault.rs) protects source and proxy material. [Saved pairings](../../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices) grant scoped access; [copying sources](../../hosted/server/SUPPLY.md#copy-desktop-api-sources) needs compatibility mode and separate approval. | Each offered transfer, proxy, revocation and recovery path on the installed client. Fresh device enrollment is not part of the current Desktop sign-in form. |
| Provider access | [Grant tests](../../hosted/server/src/vault/grants/tests) cover restart and revocation. [Server dispatch](../../hosted/server/tests/request_selection/server_dispatch_cases.rs) and [native text cases](../../hosted/server/tests/request_selection/native_text_cases.rs) exercise dispatch and protocol limits. The [standard account-link test](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs) uses a synthetic TLS peer. | Registration, provider permission, entitlement, quota and execution on each actual account, model and transport. A mock peer does not exercise the real issuer. |
| Offers and selection | [Rate calculation](../../hosted/server/src/accounting.rs), [publication](../../hosted/server/tests/request_selection/model_publication_cases.rs), [supplier selection](../../hosted/server/tests/request_selection/routing_cases.rs) and [purchase limits](../../hosted/server/tests/request_selection/purchase_limit_race.rs) cover pricing, capacity races, stale approval and restart. | Actual provider bindings. [Backup tests](../../hosted/server/tests/request_selection/text_supply_cases.rs) use synthetic observations, not a live entitlement. |
| Funding and execution | The [payment code](../../hosted/server/src/payments.rs), [duplicate delivery tests](../../hosted/server/tests/payments_postgres.rs) and [funded fixture](../../hosted/server/tests/support/funded_fixture.rs) cover a synthetic credit, one send, a debit, separate supplier expense and linked receipts. | Real funding, refunds, reconciliation and the permitted offer. Verify [images](../../hosted/server/EXECUTION.md#funded-image-generation) separately if offered. |
| Streaming and recovery | [Native SSE](../../hosted/server/EXECUTION.md#native-text-streaming), [local HTTPS](../../hosted/server/README.md#local-https-qualification), [terminal recovery](../../hosted/server/tests/request_selection/text_terminal_cases.rs) and [late usage](../../hosted/server/tests/request_selection/text_late_cases.rs) cover interruptions and settlement after restart. | Each binding through the deployed edge, including disconnects and ambiguous outcomes. |
| Reporting and operations | [Reports](../../hosted/server/EXECUTION.md#customer-reports), [status](../../hosted/server/EXECUTION.md#model-status), [notices](../../hosted/server/OPERATIONS.md#in-app-service-notices) and [access decisions](../../hosted/server/OPERATIONS.md#customer-access-cases) have restricted workflows. | Retained reports and exports, monitor and alert delivery, notification reach and recovery without restoring revoked access. |

## Hosted multi-user Relay

Use the [target service](../architecture/HOSTED_TARGET.md#step-by-step-scenario-map)
and [device boundary](../architecture/HOSTED_TARGET.md#desktop-hosted-scope)
to define what to qualify. Test the [deployment stack](../architecture/HOSTED_DEPLOYMENT_TARGET.md#recommended-first-production-stack)
alongside the runtime, starting from an [empty host](../architecture/HOSTED_DEPLOYMENT_TARGET.md#from-an-empty-host-to-paid-service).

### Delivery stages

**Stages 1–3 have [runnable controls](#funded-request-regression-checks).**
Repeat stage 4 for each addition. Passing the local tests does not close stage 5.

| Stage | Action | Exit or stop |
| --- | --- | --- |
| 1 · Core (H00/H01) | Run [one physical slot](#dispatch-regression-cases) with two principals. | An allowed attempt sends once. Denial, cancellation before the claim and a reused decision send nothing. Fix violations in Core first. |
| 2 · Closed boot (H02/H03/H05/H13) | Run the [empty installation case](../../hosted/server/tests/bootstrap.rs) with plain migration, provision the owner and restart. Read public config from the built site. | Same installation and owner, no second setup or anonymous admin access. Do not test money on a mismatched schema or web build. |
| 3 · Funded control (H04–H10/H12–H14) | Run [both workspace variants](#funded-request-regression-checks) with synthetic identities, a verified test credit and one native Responses source. Lose the result and repeat the same operation. | Same request ID, one generation, one charge, isolated receipts. Resolve claim or settlement ambiguity before adding another transport. |
| 4 · Prove execution, then expand (H03/H07–H16) | Complete the [P0 checks](#engineering-priorities) before qualifying another route. Exercise its owner and customer actions with the [journey tests](#journey-test-gates), then [failure cases](#cross-package-failure-and-acceptance-coverage). | The new path passes or stays excluded. Repeat the control after changes to shared code. Verify upgrades and restore with public ingress closed. |
| 5 · Public release (H16/H17) | Complete [public opening work](#public-opening-work) and the [scenario checklist](#scenario-evidence-checklist). | The owner may open only the reviewed installation and scope. Missing evidence keeps it restricted; accepted payments, refunds and holds still need reconciliation. |

Review commercial feasibility at H00, not for the first time at H17: identify
which exact capacity the operator may sell and which merchant can fund/refund it.
If the intended subscription class cannot be approved, keep it disabled. An
API-source-only launch is a product-scope decision, not an automatic fallback.
The isolated technical proof can proceed without either commercial decision.

One qualified account family is enough initially. Additional connectors,
including Excel/BPS, need full acceptance only if offered. Neither an API
adapter nor a working personal login qualifies a shared subscription route.

<a name="first-engineering-task"></a>

### Funded request regression checks

**Reproduce stages 1–3 on the same revision.** From the repository root,
run the first command without external services. For the remaining commands,
follow [server test setup](../../hosted/server/VERIFICATION.md#verify): disposable
PostgreSQL 16 (`RELAY_TEST_PG_BIN`), a [built web app](../../hosted/web/README.md#local-development)
(`RELAY_HOSTED_TEST_WEB=1`) and Playwright Chromium. Leave
`RELAY_HOSTED_TEST_BUNDLE` unset to exercise this checkout rather than a
packaged installation. Use only test identities and loopback suppliers.
Use default features. `--ignored` selects the opt-in integration tests;
it is **not** needed for the ordinary Core checks. Run the groups in order.

```sh
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --test hosted_execution_boundary
bun run --cwd hosted/web build
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test bootstrap -- --ignored
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test payments_postgres --test customer_identity -- --ignored --test-threads=1
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test first_funded_request -- --ignored --test-threads=1
```

| If this stops… | Verify before proceeding |
| --- | --- |
| Core | The [dispatch cases](#dispatch-regression-cases) ran, including cancellation, revocation while waiting and lost acknowledgement. The optional large-body timings are not part of this control. |
| Build or bootstrap | Check [native tools](../CONTRIBUTING.md#local-toolchains-and-transport), assets and browser first. `empty_install_restart_and_fail_closed` must exercise the built site, not just a database migration. |
| Credit or identity | Require the [isolated credit and replay case](../../hosted/server/tests/payments_postgres.rs) and **both** [browser journeys](../../hosted/server/tests/customer_identity.rs), including recent sign-in. An empty filter is not a pass. |
| Funded request | Find the first wrong counter or receipt below. Do not infer success from the final HTTP status or final wallet alone. |

The [two funded cases](../../hosted/server/tests/first_funded_request.rs)
share [one driver](../../hosted/server/tests/support/customer_flow.rs).
Check both. Do not apply the first case's approval rules to the second.

| Case | How it reaches inference | Catch this regression |
| --- | --- | --- |
| `funded_native_request_receipt_and_crash_recovery` | Plain `migrate` starts in `setup`. Review test identities, confirm their time-limited scope, then sign in again. | An unreviewed identity or expired scope must not gain access. |
| `persistent_workspace_sign_in_funded_request_and_maintenance` | Enable the operating workspace on a fresh installation (the `migrate --workspace` path). Verified sign-in can register when registration is open. | Maintenance must fence new effects and resume the same scope, not create a new pool or wallet. |

At the **first generation checkpoint** in the [funded fixture](../../hosted/server/tests/support/funded_fixture.rs),
compare the [worked receipt](#one-request-statistics-fixture) with the wallet,
upstream counter and purchase record. Both browsers must show the hold and
final price in the same row. All amounts below are USD for this fixture,
not a minimum reservation.

| Observation | Sends for this operation | Available / held | Expected outcome |
| --- | ---: | ---: | --- |
| Funded, before dispatch | 0 | 10.000000 / 0 | One verified credit. |
| In flight, same operation submitted again | 1 | 8.000000 / 2.000000 | `409 relay_request_in_progress` with the original ID. A changed body conflicts without disclosing it. |
| Terminal evidence applied | 1 | 8.800000 / 0 | One customer debit of 1.200000. Supplier cost 0.310000 is **not** a second debit. |
| Discard successful reply, restart inference and repeat | 1 | 8.800000 / 0 | `409 relay_request_result_unavailable` with the same ID. A can read its status, B gets `404`. |

Later cases in the same journey change the totals. This is a lost **client
reply** after successful execution. Loss of the **supplier outcome** has
different evidence and must not trigger a second send either.

If the result differs, follow [reserve → select → claim → settle](../architecture/README.md#hosted-text-request).
Fix the first difference in its owner and repeat the failing case plus the
control. Do not bypass a failed reservation by seeding a balance or editing
the mode. A passing fixture does not qualify a merchant or provider.

### Dispatch regression cases

For stage 1, the [existing fixture](../../crates/relay-core/tests/hosted_execution_boundary.rs)
supplies two workspace/key principals, one physical slot, a loopback Responses
source and an in-memory authority. The price bound is an input, not a debit.
The [Hosted entry](../../crates/relay-core/src/gateway/hosted.rs) passes a
`HostedAttempt` and `SendFence` to [send_hosted_text](../../crates/relay-core/src/runtime/authorization/dispatch.rs).
`send_prepared_authorization` awaits the claim before sending. The fixture
substitutes for the [server's durable claim](../../hosted/server/src/inference/store.rs);
it does not exercise PostgreSQL. Do not route through the Desktop LAN handler.

Use fresh fixtures and explicit barriers, not sleeps. Count generation POSTs
at the upstream separately from claim calls, occupied slots and client replies.

| Case | Arrange / act | Required observation |
| --- | --- | --- |
| Allow and isolate | A sends a valid request with a misleading caller-supplied tenant label; B then presents A's attempt as its own. | A owns the only accepted attempt and result; B gains neither. **1** POST total, none attributable to B. |
| Refuse | Deny A's final host decision; separately submit a request for an unoffered operation. | **0** POSTs in each run; no alternate member, successful result or stranded slot. |
| Compete | Hold A at the provider, then start B for the same member. Release A after observing B waiting. | While A runs: **1** POST and no second occupied slot. With both still eligible: **2** POSTs in total, peak concurrency **1**, distinct requests and results. |
| Revoke while waiting | Same barrier, but remove B's grant before A releases the member. | A finishes normally. B is denied on recheck; **1** POST total. Acquiring a slot is not authorization. |
| Reuse a prior decision | After one evidenced pre-execution refusal from the provider, exercise the attempt boundary again for the same logical request. Refuse a fresh decision; also try the consumed first decision. | **1** POST total, **0** additional. This is a boundary test, not a requirement to make a static API key retry on 401. Any later retry-capable route must also exercise its actual inner retry path. |
| Lose the host acknowledgement | Host records the attempt but withholds its reply before the send; retry the same operation lookup. | **0** POSTs. No implicit permission or second attempt; recover the existing claim. The missing reply alone cannot clear a recorded claim as not sent. |
| Lose the provider outcome | The upstream counts A's POST, then drops the response before any reliable execution evidence reaches the core. Repeat the same scoped lookup. | **1** POST total, outcome uncertain; neither lookup, lease expiry nor fallback generates another answer. |

The existing [physical-attempt](../../crates/relay-core/tests/scheduler/physical_attempt_safety.rs),
[capacity](../../crates/relay-core/tests/accounts/route_capacity.rs) and
[fallback](../../crates/relay-core/tests/accounts/route_fallback.rs) suites protect
local behavior alongside the Hosted fixture. **Stop before widening Hosted ingress**
if a send bypasses the host, a refused attempt sends, a slot doubles, an ambiguous
send repeats, or fixing the boundary would require changing Desktop semantics.
A pass establishes only this in-process contract. Crash durability, money and
real provider permission have separate gates.

### Qualify one additional route

After [P0](#engineering-priorities), keep the stage 3 customer, model and native Responses request;
replace the static supplier with one account. For another change, keep the
supplier fixed and change **only** the wire, feature or transport instead.

1. **Define the difference (H00/H01).** Identify the exact credential class,
   issuer, allowed use, endpoint, model, wire, transport, limits and tariff.
   First check [Desktop compatibility](DESKTOP.md#qualify-one-route) for any
   shared adapter. Do not turn on Hosted conversion based on the Desktop matrix.
2. **Prove the grant (H03/H07).** Use synthetic credentials. Test disabled,
   verification-only, wrong-principal and expired grants before the accepted
   one. Restart mid-refresh and revoke during renewal. A late response cannot
   restore a credential. Adding a connection alone must not admit it.
3. **Choose one execution path (H07/H09).** For an account, exercise the
   [standard server link](../../hosted/server/SUPPLY.md#account-bridge-setup)
   using [server dispatch cases](../../hosted/server/tests/request_selection/server_dispatch_cases.rs)
   **without** `local-account-workspace`. For a partner source, use the
   [vault grant cases](../../hosted/server/src/vault/grants/tests/partner_cases.rs)
   and [source binding](../../hosted/server/src/inference/source_route.rs).
   Check a denied path with no alternative, then admit and publish the exact
   model. No offer or unrelated key may use the grant.
   For Grok verify both CONNECT hosts and reject missing or swapped approvals.
   Run the [Hosted execution boundary](../../crates/relay-core/tests/hosted_execution_boundary.rs)
   with Desktop transport enabled to check the approved client outside `cfg(test)`.
   In the [rotation cases](../../hosted/server/src/inference/routing/tests.rs),
   alternate model aliases and count only confirmed claims in the same minute.
   For Muse reject a child, reopen the same slot from another reader, then
   deliver a late rejection. Only a new turn may use the new child.
4. **Prove selection and accounting (H09/H10).** Keep a counting metered
   alternative present. Remove included authority while queued; expect no
   unapproved purchase. Restart the worker and check ownership, send count,
   one customer debit and the supplier cost for **this** route. Do not reuse
   the API supplier's cost for an account.
5. **Widen one feature at a time (H10–H12).** Start with JSON; add SSE, tools,
   continuation and other advertised features only where applicable. Interrupt
   before and after output. Check terminal usage, cancellation, late evidence,
   the receipt and no replay. For each [qualified conversion](../architecture/CONNECTION_METHODS.md#hosted-client-and-supplier-protocols),
   check the exact client and supplier pair, feature bounds and native usage.
   Unsupported semantics must fail before sending. A native control does not
   qualify the converted route or a different transport.
6. **Check real clients separately (H13–H16).** Exercise the offered controls
   against the disposable server as two customers and an owner. Verify the
   server still serves with Desktop closed. Keep the route unoffered until
   its external permission and live checks are separately established.

For the account example, use the stage 2 PostgreSQL setup and run:

```sh
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test request_selection -- --ignored --test-threads=1 server_dispatch_cases::
```

The [synthetic account peer](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs)
can test worker rotation and restart. It cannot prove a real sign-in, upstream
renewal or model entitlement. Test those boundaries separately.

#### Partner route checks

Use these cases for the affected stage 4 route, not as a requirement to sell
every connector. Keep the native control. For a first converted example,
hold the Claude grant and model fixed and change the client from Messages
to Responses. Run the [converted suite](../../hosted/server/VERIFICATION.md#verify)
on disposable PostgreSQL. Select `vault::grants::tests::partner_cases::converted::`
in the server **library** tests, not the `request_selection` integration target.

| Boundary | What has to agree |
| --- | --- |
| Setup and approval | Compare `authorization-methods` with the [server switches and API actions](../../hosted/server/SUPPLY.md#partner-oauth-switches). Exercise missing settings, disabled and verification-only modes, approval, cancellation, reauthorization and revocation. Diagnostics may name missing settings, never their values. CLI checks cannot approve a transfer. Verify the client menu separately under [H07.08](#h07--credential-inventory-pools-catalog-and-route-grants). |
| Quota and capacity | Vary [remaining quota and execution state](../architecture/CONNECTION_METHODS.md#quota-and-execution) independently. Verify fresh, stale, missing and exhausted readings. Neither a login nor a `429` establishes a balance. A missing reading must not authorize a paid alternative. Race aliases and workers for the last [minute-window claim](../../hosted/server/tests/request_selection/source_generation_cases/observations/partners.rs), retry its acknowledgement and restart. A rejected claim consumes nothing; a committed claim counts once. |
| Exact pair and features | Run [Responses → Claude Messages](../../hosted/server/src/vault/grants/tests/partner_cases/converted.rs) through admission, hold, native dispatch, translation, tool result and settlement. Check JSON and SSE separately, then each advertised tool mode, reasoning and continuation. Compare `qualify-text` results with the advertised model. Remove one capability: unsupported input must fail before dispatch. Repeat per [supported pair](../architecture/CONNECTION_METHODS.md#hosted-client-and-supplier-protocols); no transitive qualification. |
| Uncertain completion | Cut after headers, a setup event, tool arguments and useful output in separate runs. [Count physical sends](../../hosted/server/src/vault/grants/tests/partner_cases/converted/observations.rs) even if the client received no content. Retry only before client output with proof of no send or pre-execution refusal. A `200` or a missing terminal is not that proof. No duplicate generation, tool execution or charge. |
| Recovery and money | Repeat the operation with the original idempotency key after reply loss and worker loss. Compare original supplier usage, including input, output and cache categories, with the hold, capture, final debit or release and supplier expense. Use the admitted customer tariff. Exercise late or absent usage under [H10](#h10--execution-settlement-and-uncertainty); never infer zero from a missing counter. |

After a [Copilot origin change](../../hosted/server/SUPPLY.md#copilot-origin-change),
deny the old catalog until the approved origin has its own evidence. For
[Muse renewal](../../hosted/server/src/vault/grants/partner_renewal.rs), restart
between durable rejection and replacement. Reissuing the same rejected key
must not resurrect it; a late rejection cannot remove the new key.

Keep [management](../../hosted/server/openapi.yaml) and
[inference](../../hosted/server/inference.openapi.yaml) contracts distinct.
Before listing, require [route-specific live checks](../architecture/CONNECTION_METHODS.md#live-acceptance)
and [permitted use](../architecture/SUBSCRIPTION_USE.md) independently.

### Public opening work

This is **planned implementation**, not an operator command. Work through
these dependencies before [H17 sign-off](#h17--end-to-end-paid-product-acceptance):

1. **Agree on one sale (H00/H04/H08).** Resolve HD-01/02/04/06/09 for a
   named supply class, merchant, refund/reversal policy, bounded tariff and
   customer terms. Without them, use synthetic funding only.
2. **Complete the external paths under restriction (H05–H12).** Implement
   missing merchant verification, lookup and reconciliation against the
   existing payment interfaces. Inject duplicate, late and lost replies.
   Exercise each offered identity's recovery and the selected supply route.
   Do not proceed with unexplained wallet, journal or supplier differences.
3. **Build the server transition before exposing it (H02/H05/H15/H16).**
   Specify [mode and readiness rules](../architecture/HOSTED_DEPLOYMENT_TARGET.md#service-modes-and-public-condition),
   add negative tests for stale evidence and competing transitions, then
   update the append-only schema, admission checks and management contract
   together. Recheck queued work, callbacks and settlement across pause and
   resume. A UI flag or a database value alone must not open the service.
4. **Rehearse failure (H13–H16).** Exercise owner confirmation, missing data
   and lost replies on both stock and customized builds. Verify the deployed
   HTTPS edge, measured capacity, alerts, drain, upgrade, off-host backup
   and isolated restore with pending holds, payments and revoked access.
   Reconcile the restored state before testing a reopen.
5. **Obtain installation evidence (H17).** Only with separate authorization,
   complete real login → funding → generation → receipt → refund and verify
   recovery. Include Studio if offered. Bind owner approval to the reviewed
   versions, scope and evidence; a changed prerequisite reopens its check.

### Post-release expansion

After the first Hosted release passes H17 acceptance, the next product focus is
additional subscription authorizations and supported application integrations,
as ordered in the [Desktop delivery focus](DESKTOP.md#delivery-focus).
Use the existing shared core rather than a separate execution implementation.
The [connector track](DESKTOP.md#future-connectors) qualifies each
credential family's lifecycle, execution and permitted deployment scope; the
[application track](DESKTOP.md#future-application-integrations)
qualifies client launch, connection and recovery behavior. Hosted admission of a
new subscription route still requires its own commercial and technical evidence.
Maintenance and qualification of already offered integrations continue before
this expansion stage; these additions do not enlarge first-release scope.

Evaluate new protocol features separately. Grok Build OAuth over WebSocket
would need its own transport tests; HTTP replay is not one. Copilot Auto,
Decisions or Fusion would need verified execution behavior, not catalog
aliases. For Devin, check freshness and missing values on the existing
[seat readings](../architecture/CONNECTION_METHODS.md#quota-and-execution)
before proposing a new reader. Require a route-specific need for additional
compaction, media or plugin support.

Add [full execution hosts](../architecture/HOSTED_DEPLOYMENT_TARGET.md#execution-on-additional-hosts)
only for a measured bottleneck. Compare them against the [single-host
controls](#execution-topologies) under the same load. Test [owner enrollment](../architecture/HOSTED_WEB_TARGET.md#servers-and-execution-roles),
incompatible builds, readiness, drain and revocation (H15/H16). Race two
workspaces through different aliases and grants for one physical slot (H09).
Lose a host during dispatch, then reconnect the old owner after reassignment:
no second send, renewal or stale write. Test isolated restore separately.

### Customer website implementation slices

H13 owns the web shell and typed transport, H14 the customer cabinet, and H17
end-to-end acceptance; see the [package definitions](#hosted-implementation-work-packages).
Use the [website contract](../architecture/HOSTED_TARGET.md#customer-website) for
routes and data meanings, [screen inventory](../architecture/HOSTED_WEB_TARGET.md#screen-inventory)
for interactions and [design system](../../hosted/web/DESIGN.md#overview) for layout and styling.

1. **Start signed out.** Open the [current routes](../../hosted/web/src/features/app/routes.ts)
   with no private integrations. Check the guide, policies and empty versus
   failed price reads. A public price must not grant access.
2. **Sign in as customer A.** Follow [stage 3](#funded-request-regression-checks)
   through funding, key creation and one external request. Refresh the
   receipt, page through Usage and export the same selection. Verify that
   customer B cannot open A's report or payment.
3. **Break one action at a time.** Lose a payment reply, expire a session
   during a read and revoke the selected key. Recover by lookup or re-login,
   not by repeating a mutation. Check the same flow in the supported locales
   and layouts with the [screen checklist](../architecture/HOSTED_WEB_TARGET.md#sequence-before-implementation).
4. **Only if Studio is in scope:** the [current API](../../hosted/server/openapi.yaml)
   fixes `studio_enabled` to `false`. First prove image admission and receipts
   with the [existing image cases](../../hosted/server/tests/request_selection/image_generation_cases.rs).
   Define the session-bound submission contract and test denied keys. Then
   change the server schema, [web decoder](../../hosted/web/src/api/public/publicConfig.ts)
   and navigation together. Keep it off until H14.09 passes.

### Hosted implementation work packages

Resolve the [specification gate](../architecture/HOSTED_TARGET.md#specification-before-implementation)
or identify the blocking decision. For web changes, H00 reviews the affected
[WS-01–WS-24 interactions](../architecture/HOSTED_WEB_TARGET.md#design-handoff-and-acceptance)
before H13–H15. A reviewed design does not prove runtime behavior, accessibility
or security. Paid acceptance also requires authorized integrations and recovery.

#### Package dependency map

Open a package for its steps and acceptance cases. Stable `Hxx.nn` identifiers
name work, not status. `HC-xx` and `HD-xx` refer to the
[contracts and decisions](../architecture/HOSTED_CONTRACTS_TARGET.md#implementation-contract-map).
Extend the nearest test rather than creating a suite per package. See
[verification and handoff](../CONTRIBUTING.md#hand-off-a-result).

| Package | Result | Prerequisites for the affected slice |
| --- | --- | --- |
| [H00](#h00--specification-and-decision-coverage) | Reviewed design and decisions | Existing Hosted contract and current-code boundary |
| [H01](#h01--shared-core-qualification-and-reuse-boundary) | Shared Core integration | H00 scope, trust boundary and expected results for the selected route |
| [H02](#h02--hosted-composition-database-and-contract-foundations) | Configuration, schema, migrations and API | H00/H01 first boundary proof; HD-04/08/10 for the bootstrap schema, public config and local artifact/config contract only |
| [H03](#h03--vault-generations-and-durable-jobs) | Vault, durable jobs and outbox | H02, HD-05 |
| [H04](#h04--exact-tariffs-journal-and-wallet-primitives) | Tariffs, ledger, wallet and reservations | H02, H03; affected HD-04 postings before each money operation |
| [H05](#h05--owner-provisioning-sign-in-and-desktop-authority) | Owner, sign-in, recovery and Desktop pairing | H02, H03, HD-03 |
| [H06](#h06--customer-registration-linking-and-recovery) | Customer identity, sessions, linking and recovery | H05 session/authority separation and HD-03 for the method; H04 empty-wallet primitive for first registration, not settlement or refunds |
| [H07](#h07--credential-inventory-pools-catalog-and-route-grants) | Inventory, pools, catalog, grants and routes | H01, H03, H04, H05 |
| [H08](#h08--payments-receipts-refunds-and-external-reconciliation) | Top-up, verified events, refunds and reconciliation | H04, H06; HD-02 for a real adapter, not the test double |
| [H09](#h09--keys-limits-sizing-and-admission) | Keys, limits, sizing and idempotency | H04, H06, H07, HD-06 |
| [H10](#h10--execution-settlement-and-uncertainty) | Execution, settlement, cancellation and uncertainty | H03, H09 |
| [H11](#h11--continuations-and-durable-completed-turns) | Continuation and restart recovery | H03, H10 |
| [H12](#h12--usage-reports-export-and-retention) | Usage, diagnostics, reports, notices, export and retention | H03 outbox, H07 catalog; H08/H10 committed events for money/request views; H11 only for resume reporting; HD-13 only for external notices |
| [H13](#h13--default-web-application-and-typed-transport) | Web shell, typed API and branding | H02 contract; H05/H06 for authenticated acceptance; H07 for public model/pricing acceptance |
| [H14](#h14--complete-customer-cabinet) | Customer cabinet | H08, H09, H12, H13 |
| [H15](#h15--owner-web-panel-scoped-desktop-and-explicit-transfer) | Owner panel, scoped Desktop and transfer | H05, H07, H08, H09, H12, H13; readiness interface from H02 |
| [H16](#h16--deployment-operations-and-recoverable-release) | Packaging, operations, backups and recovery | H02/H03 foundation; H10–H15 for full acceptance |
| [H17](#h17--end-to-end-paid-product-acceptance) | Paid-product acceptance and deployment matrix | All first-release obligations and applicable HD decisions; verify unoffered surfaces stay closed |

Avoid circular gates: H04 supplies a wallet-initialization primitive to H06, not
an identity implementation. H07 commits publication with the H03 outbox; H12
delivers the event later. Stateless H10 requests do not depend on H11; H11 adds
checkpointed resume. H15 can implement a transition that rejects missing H16
evidence; the first successful public opening is tested at H17.

#### H00 — Specification and decision coverage

**Owns:** HC-01–HC-12. Follow the [document ownership table](../README.md#hosted-implementation-and-target-service).

- **H00.01 — Scope:** confirm journeys, exclusions and default/custom frontend scope.
- **H00.02 — Decisions:** use the [decision register](../architecture/HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed) to identify the accountable person and evidence for the affected slice. Record a missing decision as a blocker for that use, not as a global approval.
- **H00.03 — Dictionaries:** complete affected fields, APIs, states and permissions in their existing owners.
- **H00.04 — Threat/failure coverage:** map authorization, race, outage and recovery invariants to tests.
- **H00.05 — Change control:** update affected contracts, consumers and tests together; retain reuse provenance/licenses.
- **H00.06 — Scenarios:** check SC-01–SC-09 against those contracts; name blockers instead of inventing facts.
- **H00.07 — First offer:** use the [one-route boundary fixture](#dispatch-regression-cases) in stage 1 and the [receipt fixture](#one-request-statistics-fixture) in stage 3. Mark other inference entry points closed until their admission and usage contracts are qualified; a protocol name or Desktop success is not a paid offer.

**Acceptance:** consistent links, identifiers, dependencies and expected checks.
Runtime and commercial qualification follow implementation.

#### H01 — Shared-core qualification and reuse boundary

**Owns:** HC-01/04/06, HD-12. Follow the [Hosted request path](../architecture/README.md#hosted-text-request).
Reuse Core's [five wire codecs](../architecture/PROTOCOLS.md#shared-conversion-architecture).
`gateway::router` and `gateway::network_router` belong to local ingress;
neither is the Hosted customer entry. Do not inherit Desktop conversions.

Existing shared account entry points now include
`providers::chatgpt::connector`, `accounts::management` and
`automations::reset_resources`. The in-memory host fixture covers reuse without
Tauri; server authorization context, durable jobs and tenant isolation still
require H01 qualification.

Quota/model monitoring, reset redemption, OAuth attempt/checkpoint lifecycle,
account import and batch removal now expose shared workflow ports. Desktop calls
these services with its native locks, credential store, transactions and events.
Check [server accounts](../../hosted/server/src/auth/local_accounts.rs)
and the [grant store](../../hosted/server/src/vault/grants.rs) before adding
an adapter. Prove tenant isolation and durable ownership for each reused
operation; the Desktop extraction alone does not close H01 acceptance.

- **H01.01 — Integration:** identify core entry points, cancellation/lease/refresh ownership and restart boundaries.
- **H01.02 — Auth context:** carry server-created tenant/key/request identity, not caller-supplied attribution.
- **H01.03 — Evidence:** capture terminal, usage and attempt certainty before conversion for each offered protocol.
- **H01.04 — Retry:** verify pre-execution proof, ownership and output visibility; adapt connector failure tests.
- **H01.05 — Reuse:** make the smallest shared interface/vault change and check Desktop/server callers.
- **H01.06 — Parity:** resolve or exclude unsupported mutations, including weekly quota wake.
- **H01.07 — Rotation qualification:** verify the [shared selection and Hosted admission checks](../architecture/HOSTED_TARGET.md#shared-rotation-and-hosted-admission). Cover supported strategies, warm/opaque ownership, fresh/missing expiry/reset evidence and mixed account/API capacity with deterministic workloads. Compare policy efficiency separately from correctness; affinity counters are not provider cache-hit measurements.
- **H01.08 — Paid handoff:** qualify the [per-generation dispatch boundary](../architecture/HOSTED_TARGET.md#paid-ingress-and-dispatch-boundary). Start with the static one-route fixture. Before enabling any route that can generate again after a repair, retry or transport switch, exercise that actual path with a fresh decision and a denied second send.

**Acceptance:** the [dispatch regression cases](#dispatch-regression-cases) gate the
closed bootstrap. The rest of H01 qualifies each additional route, rotation
policy or connector before it is offered. Qualify account connectors separately from codecs.
Synthetic alternate-family fixtures must cover known quota without additional
reset support, provider-specific authorization and unknown quota telemetry.
Missing ChatGPT-specific metadata must not erase known quota, imply unlimited
capacity or invent reset support or a ChatGPT credential type. These fixtures do
not qualify that family for real sign-in or serving.

#### H02 — Hosted composition, database and contract foundations

**Owns:** HC-01/02/07/11, HD-04/08/10. Target: `hosted/server/{Cargo.toml,src/,
migrations/,openapi.yaml,tests/support/}`; existing builds remain independent.

- **H02.01 — Process:** startup validation, graceful admission stop and bounded shutdown; no automatic legacy migration.
- **H02.02 — Config:** validate typed settings, origins, secrets and finite limits before admission.
- **H02.03 — Schema:** tenant keys, operation uniqueness and append-only migrations scoped to each package.
- **H02.04 — DB:** bounded SQLx pool, short transactions, separate runtime/migrator roles and safe retries.
- **H02.05 — API:** typed routes/errors, correlation, pagination and compatibility; domain packages own endpoint schemas.
- **H02.06 — Harness:** disposable PostgreSQL and deterministic clock/provider/payment fixtures.
- **H02.07 — Service control:** check closed `setup` after plain migration, persistent workspace initialization after owner enrollment, and admission fences on pause/resume. Do not convert a used tester scope. Test target public transitions separately.
- **H02.08 — First read:** expose versioned public configuration to the built web client. Verify migration from empty (and from the prior supported schema once one exists), server restart and an incompatible web/API pair. Unregistered inference paths have no fallback to the core router; API errors must not return the SPA shell.

**Acceptance:** extend [bootstrap](../../hosted/server/tests/bootstrap.rs),
[baseline and upgrade](../../hosted/server/tests/schema_baseline.rs) and
[configuration](../../hosted/server/tests/config.rs) cases as needed for
boot/upgrade, migration races, invalid configuration, rollback, tenant reuse,
persisted mode and stale/lost transition acknowledgements. No DB connection spans
a provider stream; H05/H15 authority and H16 readiness guard later public actions.

#### H03 — Vault generations and durable jobs

**Owns:** HC-09/11, HD-05. Start with the [server vault](../../hosted/server/src/vault.rs),
[grant renewal](../../hosted/server/src/vault/grants.rs) and the durable
operation in the affected domain.

- **H03.01 — Secret format:** reuse the [envelope format](../../crates/relay-vault-envelope/src/lib.rs), not Desktop storage or keys. Version ciphertext/manifests and restrict permissions.
- **H03.02 — Commit:** durable ciphertext → transactional reference/fence → old-generation cleanup; recover orphans.
- **H03.03 — Rotation/deletion:** fence refresh/removal and revoked restores; missing keys fail closed.
- **H03.04 — Jobs:** typed deduplicated payloads, CAS leases, bounded retries/deadlines; reconcile uncertain effects.
- **H03.05 — Operations:** expose safe queue/cleanup failures and include vault generations in backups.
- **H03.06 — Outbox:** add transactional unique events, bounded fanout and checkpoints where required; H12 owns delivery.

**Acceptance:** build on [grant tests](../../hosted/server/src/vault/grants/tests)
and [vault recovery](../../hosted/server/tests/backup_recovery.rs).
Exercise missing/corrupt keys/files, disk-full,
commit cut points, stale workers and restart. Replay cannot repeat a payment,
refund or generation; revoked authority cannot write.

#### H04 — Exact tariffs, journal and wallet primitives

**Owns:** HC-05/09, HD-04. Start in [accounting](../../hosted/server/src/accounting.rs),
[request storage](../../hosted/server/src/inference/store.rs) and the
[ordered migrations](../../hosted/server/migrations).

- **H04.01 — Prices:** revisioned bands/components, proven zero rates, checked arithmetic and one final rounding.
- **H04.02 — Ledger:** balanced unique postings and reconstructible available/reserved projections.
- **H04.03 — Wallet creation:** atomic H06 identity/workspace/wallet initialization.
- **H04.04 — Reserve/close:** [adaptive sizing checks](#adaptive-reservation-and-live-usage), guarded holds, release, late credit and same-operation recovery; preserve tariff and sizing evidence.
- **H04.05 — Reversals:** resolve HD-04 refund/chargeback/adjustment policy, including spent funds and restricted accounts.
- **H04.06 — Contention:** define lock order across keys, top-ups, suspension, tariffs and competing closers.
- **H04.07 — Money cases:** implement [SC-03](../architecture/HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks), including separate refund reserves.
- **H04.08 — Cache components:** qualify disjoint ordinary/read/write usage and mixed write lifetimes for each paid route; never count both aggregate writes and their TTL buckets, or substitute provider reference prices for owner tariffs.
- **H04.09 — Precision across clients:** use the same exact rate vectors in PostgreSQL settlement, API serialization and the web display/owner editor. Distinguish USD per million tokens from integer wallet microUSD; cover a positive sub-microUSD rate, confirmed zero, null and values beyond JavaScript's safe integer range.
- **H04.10 — Seller pricing:** verify [preview, supplier price and publication](../architecture/HOSTED_ACCOUNTING_TARGET.md#api-source-rates-and-the-public-tariff) separately. Pin the selling tariff per reservation and the actual purchase revision per attempt.

**Acceptance:** use the [rate vectors](../../hosted/server/tests/tariffs.rs),
[funded control](#funded-request-regression-checks) and [refund race](../../hosted/server/tests/request_selection/refund_race.rs).
On real PostgreSQL race same-wallet operations and duplicate closes and
payments. Inject failed postings, rollback, deadlocks, timeouts and lost
commit acknowledgements. Verify bounded transaction retries, no overdraft,
balanced/replayable postings and idempotent close/refund.
Prove that a complete zero-exposure tariff gets one zero reservation/closure
without moving funds; a missing required rate or overflow rejects before dispatch.
Refund reserves remain unavailable to inference until a proven release commits.

For H04.10 keep the **preview** separate from the **dispatch** fixture.
All tuples here and in H09 use USD per million tokens in the order
`(uncached input, output, cache read)`. Run the first command locally;
the second requires the [disposable PostgreSQL setup](#funded-request-regression-checks).

```sh
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test tariffs
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test request_selection -- --ignored --test-threads=1 supplier_tariff_cases:: routing_cases:: text_supply_cases::
```

1. Run [the calculation test](../../hosted/server/tests/tariffs.rs) with
   A `(2, 3, 0.50)` and B `(1, 6, 0.25)`. In `ApiDefault`, A alone without
   a default gives no proposal; `+0%` gives cost. A `+25%` and B `+10%`
   propose `(2.50, 6.60, 0.625)`. A model override of `+50%` replaces
   both defaults: `(3, 9, 0.75)`.
2. Omit fixed output: expect `MissingSalePrice`. Preview `(3, 5, 0.40)`:
   expect `below_cost` for **A's cache read and B's output**. Neither API
   can serve at these rates. Do not use this pair for a successful send.
3. Exercise [supplier pricing](../../hosted/server/tests/request_selection/supplier_tariff_cases.rs).
   Verify `125%` in the connection editor means `+25%`, reject a below-cost
   override, then save a valid price without admitting or publishing. Admit,
   publish, hold a request and increase one supplier's cost. Confirm the old
   receipt is unchanged and new quotes exclude that supplier. Repeat with
   [immediate and scheduled changes](../../hosted/server/tests/request_selection/model_publication_plan_cases.rs).

#### H05 — Owner provisioning, sign-in and Desktop authority

**Owns:** HC-03/10, HD-03/08/12. Start at [setup](../../hosted/server/src/setup.rs),
[owner authentication](../../hosted/server/src/auth.rs) and
[profile methods](../../hosted/server/src/identity/owner_profile.rs).

- **H05.01 — First owner:** server-local, installation-bound, single-use enrollment; atomic credential/owner assignment.
- **H05.02 — WebAuthn:** verified library-backed RP/origin, discoverable-credential and user-verification contracts.
- **H05.03 — Sessions:** protected cookies, CSRF, expiry/authorization epoch and fresh-proof action matrix.
  The [customer journey](../../hosted/server/tests/customer_identity.rs) proves
  one-use confirmation of tester admission, pause, payment-method publication
  and retirement, refund approval and decline, and exact-revision notice
  publication without a new session. It checks foreign sessions, wrong
  intents, changed targets and receipt-only replay.
  The [funded journey](../../hosted/server/tests/first_funded_request.rs) does the
  same for model admission, publication, withdrawal and purchase-limit changes,
  including a price review invalidated by changed purchase inputs. Its diagnostic
  capture case checks the exact scope, receipt-only replay and the original
  timeout. The [action matrix](../architecture/HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action)
  separates confirmation from draft edits and capture stop.
- **H05.04 — Recovery:** second/last-key guards and audited server-local recovery; no weaker public reset.
  The [lost-passkey journey](../../hosted/server/tests/owner_recovery.rs) verifies
  same-owner replacement, racing ceremonies, revoked web and Desktop access,
  and unchanged customer money. The [backup-passkey journey](../../hosted/server/tests/owner_passkeys.rs)
  verifies enrollment, sign-in with both keys, one-use confirmation and the
  last-key guard under concurrent revocation.
- **H05.05 — Desktop:** bounded owner-approved pairing/scopes/revocation and browser step-up for the [limited Desktop scope](../architecture/HOSTED_TARGET.md#desktop-hosted-scope); enforce operation-level grants on the server, not full owner authority or an admin bypass.
  The customer and [native copy journeys](../../hosted/server/tests/desktop_source_copy.rs)
  verify one-use confirmation of pairing changes and copy approval, receipt-only
  retries, and a copy fenced by the reviewed device revision and grant expiry.
- **H05.06 — Linked owner methods and optional 2FA (stage 4):** the
  [passkey + TOTP journey](../../hosted/server/tests/owner_passkeys.rs) covers
  enrollment, replacement, removal, rejected stale proofs, one-use codes under
  contention, missing key and check limits across restart. The
  [local recovery journey](../../hosted/server/tests/owner_recovery.rs) clears
  the factor without changing customer authority. The
  [owner federation journey](../../hosted/server/src/auth/federation/tests.rs)
  exercises separate Google/Telegram registrations using signed fixtures.
  Check [profile-linked methods](../../hosted/server/tests/customer_profile.rs)
  separately, including email where configured. Verify that customer-only
  linking cannot grant owner access. Live issuer, mail delivery, authenticator
  and HTTPS edge acceptance remain separate from H06.

**Acceptance:** extend [owner passkey](../../hosted/server/tests/owner_passkeys.rs)
and [paired-device](../../hosted/server/tests/paired_device.rs) cases.
Reject wrong origin/RP, replay, foreign/stale
authority, CSRF/fixation and setup races. Paired-device credentials cannot invoke
web-only customer, key, money or settings operations even through direct API calls.
Exercise each configured callback with synthetic identities: wrong realm/subject,
cancelled or replayed attempts, and revocation between proofs must issue no session.
With 2FA enabled, cover all sign-in methods, expired/replayed codes, retries,
concurrent verification and recovery on migrated PostgreSQL. Qualify real
authenticators and enabled providers separately.

#### H06 — Customer registration, linking and recovery

**Owns:** HC-03, HD-03/08 and conditional HD-13. Target: `src/identity.rs`, `src/identity/`, customer
auth handlers and `tests/customer_identity.rs`; use H04 wallet initialization.

- **H06.01 — Integrations:** verified Google/Telegram/OIDC adapters with issuer, redirect, state/nonce/PKCE validation.
- **H06.02 — Registration:** atomically create one person/workspace/wallet per verified subject.
- **H06.03 — Linking:** prove both identities; prevent reassignment and removal of the last login method.
  In restricted qualification, an approved customer can confirm a second
  Google or Telegram proof from a recent session. Self-service unlinking and
  recovery remain open.
- **H06.04 — Sessions:** revocable cookies, CSRF and outage/recovery flows; no owner/device authority.
  The [qualification journey](../../hosted/server/tests/customer_identity.rs) exercises
  own browser-session reads and revocation, competing revocations, expiry and
  restart, including recovery when a revocation reply is lost.
- **H06.05 — Suspension/closure:** fence new access in the affected workspace, including its keys and queued dispatches. A confirmed closure retains required receipts, lets accepted obligations reconcile and reapplies revocation on restore. A support request alone is not proof of closure or refund.
  The [owner and customer journey](../../hosted/server/tests/customer_identity.rs)
  covers suspension, reinstatement, closure, stale revision and a lost response.
  [Access cases](../../hosted/server/tests/request_selection/customer_access_cases.rs)
  exercise waiting admission and settlement. A [restore case](../../hosted/server/tests/request_selection/restore_cases.rs)
  replays a post-backup closure on an isolated restore.
- **H06.06 — Abuse/recipients:** bounded attempts without enumeration/lockout; enforce service mode and qualification scope.
  The [restricted sign-in profile](../../hosted/server/OPERATIONS.md#sign-in-limits)
  bounds starts and exchanges separately and checks a callback's scope before
  contacting the issuer. The local journey verifies throttling, one-use state,
  stale revisions and expiry during exchange. Public ingress and live issuer
  acceptance remain open; external recipients need consent, proof and revocation
  under HD-13.
- **H06.07 — Email:** start with [same-browser links](../../hosted/server/OPERATIONS.md#enable-email-sign-in).
  Exercise expiry, reuse, a different browser and a lost reply before checking
  an authorized SMTP sender. Preview is not delivery. For [external OIDC](../../hosted/server/OPERATIONS.md#external-oidc-sign-in)
  the issuer owns passwords and recovery. Do not introduce a Relay password
  store. Link only with proof; never merge on email equality.

**Acceptance:** combine the [customer journey](../../hosted/server/tests/customer_identity.rs),
[issuer tests](../../hosted/server/src/identity/tests.rs) and [email cases](../../hosted/server/src/identity/tests/email_links.rs).
Check each offered adapter, callback/link races,
last-login protection, redirects/CSRF, suspension, recipient changes and scope spoofing.
No second wallet, email-based merge or customer leakage. Authorize live login separately.

#### H07 — Credential inventory, pools, catalog and route grants

**Owns:** HC-04/09, HD-01/12. Start with [account routes](../../hosted/server/src/auth/local_accounts.rs),
[source intake](../../hosted/server/src/transfers.rs), [qualification](../../hosted/server/src/qualification.rs)
and [publication](../../hosted/server/tests/request_selection/model_publication_cases.rs).

- **H07.01 — Inventory:** scoped account/API sources, secret generations, refresh and health; saving is not pool admission.
- **H07.02 — Lifecycle:** separate add/reauthenticate/park/enable/disable/drain/trash/restore/remove; fence dispatch and ownership.
  [Static API pause, resume, park, trash, restore and removal](../../hosted/server/SUPPLY.md#api-source-lifecycle)
  are implemented. The funded browser journey and `supply_confirmation_race`
  cover confirmation, lost receipts, draining, retired bindings and unchanged
  settlement. Removing drained trash revokes both live secret slots; storage
  retention and recovery qualification remain separate. For OAuth, test
  renewal, drain, deletion and restart per grant; static-key results do not transfer.
- **H07.03 — Parity:** reuse local validators for controls, proxies, automations and request/publication policies.
  [Pool Members](../../hosted/server/SUPPLY.md#pool-members-and-activity) uses the
  existing source lifecycle and shows observed dispatches. The restricted worker
  supports Automatic, Round robin and Primary & reserve with revisioned
  member order. Round robin is per model and process, not a
  global order across replicas. Request shares and quota-aware modes still need
  Hosted qualification.
- **H07.04 — Catalog:** separate granted customer routes from bounded public descriptors/tariffs at `GET /public/models`.
  Preserve freshness/privacy; prices do not belong in `/public/config`, and aliases add no capacity.
  [Restricted model display order](../../hosted/server/SUPPLY.md#model-display-order)
  is server-owned and shared by the owner editor, customer Models and Status.
  [Anonymous text pricing](../../hosted/server/EXECUTION.md#public-model-prices)
  is opt-in and separate from grants. It lists all active published text models
  in owner order, falling back to recent usage and descending retail price.
  Reference prices are configured with a source and expiry; automatic refresh
  and additional product tariff bands remain open.
- **H07.05 — Qualification:** require HD-01 and finite billable bounds for paid routes; reuse core discovery/validation.
  The [operator qualification command](../../hosted/server/EXECUTION.md#first-funded-text-request)
  uses the saved route and reviewed bounds; the result does not admit or publish it.
- **H07.06 — Races:** revision-check refresh/removal, activation, tariffs and draining; reads cannot activate or probe providers.
  The display-order checks cover inventory changes, concurrent saves, and reordering
  the key catalog without changing its entries or prices. Stale writes return a
  conflict and the browser rereads order.
- **H07.07 — Publication (restricted):** [SC-06](../architecture/HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough)
  uses the owner session and exact revision for announcement and cancellation.
  A due plan fences new admissions until consistent; removal also fences unsent
  work. Emergency suspension supersedes a plan and publishes a notice atomically.
  [PostgreSQL cases](../../hosted/server/tests/request_selection/model_publication_plan_cases.rs)
  cover the deadline, saved holds, notice retention, restart and disabled
  offers. The [funded browser journey](../../hosted/server/tests/first_funded_request.rs)
  checks the owner review, receipt recovery and customer Models and inbox.
  Public audience and launch terms remain open.
- **H07.08 — Provider onboarding:** distinguish [account sign-in](../../hosted/server/SUPPLY.md#server-account-supply)
  (`account_connectors`), [source authorization](../../hosted/server/SUPPLY.md#partner-oauth-switches)
  and [API-key intake](../../hosted/server/SUPPLY.md#add-an-api-source-in-the-admin-panel).
  The standard server has [sign-in handlers](../../hosted/server/src/auth/local_accounts/sign_in.rs);
  account file import/export and handoff are [local workspace](../../hosted/server/SUPPLY.md#local-account-workspace)
  features, not implied by sign-in. First test which methods are advertised,
  then cancellation, duplicate callbacks, wrong-principal replacement, expiry
  and restart. Compare the [shared sign-in rules](DESKTOP.md#future-connectors)
  in [Desktop](../../desktop/frontend/src/features/relay/hooks/useAccountSignIn.tsx)
  and [Hosted web](../../hosted/web/src/api/accounts/localAccounts.ts) separately.
  An explicit empty catalog or an unrecognized connector must not enable
  a default method. A customer or owner login is not a provider grant.
- **H07.09 — Model controls:** combine per-member and pool-wide rules with grants and route evidence. Edit inline in Pool rules; Models reads effective publication. Apply the approved standard audience to eligible existing/new customers without manual pool membership; private grants stay separate. Effective disablement preserves historical prices, inventory and already dispatched outcomes.
  In the restricted API pool, [Members → Edit](../../hosted/server/SUPPLY.md#pool-members-and-activity)
  saves per-source model flags with the owner session. The final permit rechecks the flags
  under the source lock. Already dispatched work settles, and the same offer can
  continue through another eligible source. The standard audience remains open.
- **H07.10 — Discovery to projections:** a new core model appears in owner inventory without a frontend edit. Match or withhold grants, publication and tariffs independently. Emit a revision for affected readers; a catalog refresh cannot publish a selling price, invent availability history or trigger generation.
  The [catalog worker](../../hosted/server/SUPPLY.md#refresh-the-api-source-catalog)
  refreshes web API sources on a durable schedule without generation. The
  revisioned owner-only snapshot is distinct from verification. The [HTTPS browser test](../../hosted/server/tests/desktop_source_copy.rs)
  checks the new ID in owner inventory, the unchanged verified list, the saved
  proxy, worker contention, and rejection after parking. Broader provider and
  deployment qualification remains open.
- **H07.11 — API supply:** version each source's purchase rates and default markup separately from the public offer's selling rule. Adding, removing or repricing a supplier changes the next markup preview, never a saved or published tariff. Reject publication of a stale markup review. Source IDs, purchase rates and markups stay out of public/customer responses.
  The restricted Responses [browser journey](../../hosted/server/tests/first_funded_request.rs)
  verifies both immediate and scheduled publication against changed purchase inputs,
  and applies the exact announced tariff after repricing a supplier.
- **H07.12 — Supplier controls:** save the owner's optional monthly USD purchase limit per API connection, with revision checks. Provider credit/quota is connector evidence, not a Relay-editable balance.
  The restricted API cap is enforced across models and keys; the
  [PostgreSQL race](../../hosted/server/tests/request_selection/purchase_limit_race.rs)
  counts uncapped spend and preserves an outstanding bound after restart.
- **H07.13 — Paid fallback consent:** check the [Model routing control](../../hosted/web/src/features/owner/pool/rotation/ModelSupply.tsx) in Pool rotation settings. Verify the primary supply class and exact seller-approved backup API IDs after reload. Default to no backups; catalog refresh, import and rotation edits cannot widen the scope. This is not a customer choice.

**Acceptance:** use [publication](../../hosted/server/tests/request_selection/model_publication_cases.rs),
[ordering](../../hosted/server/tests/request_selection/catalog_order_cases.rs)
and [supply races](../../hosted/server/tests/request_selection/supply_confirmation_race.rs)
to check lifecycle/revision/grant isolation,
alias capacity, unknown quota and controlled-clock publication/notice races, plus company-block
and within-company ordering, disabled-position retention, discovery reconciliation and stale-order rejection.
Compare the [three model reads](../architecture/HOSTED_TARGET.md#pools-connections-and-model-access)
for a public offer, a private grant and a narrower inference key. Revoke the key
between two reads: the second exposes no IDs. The upstream request counter stays
unchanged across all reads, including stale snapshots.
Qualify Desktop/server families together; disclose unsupported mutations.
Extend [source session](../../hosted/server/tests/request_selection/web_source_session_cases.rs)
and [grant cases](../../hosted/server/src/vault/grants/tests) to prove actor/connector/target isolation, one-use
completion and that direct Hosted onboarding works without a Desktop runtime.
Pool tests distinguish configured enablement from runtime eligibility and public
visibility; reordering/collapsing groups cannot change rotation or settlement.

#### H08 — Payments, receipts, refunds and external reconciliation

**Owns:** HC-05/09/12, HD-02/04/09. Target: `src/payments.rs`, `src/payments/`,
payment migrations, webhook routes and `tests/payments_postgres.rs`.

The [local checkout](../../hosted/server/EXECUTION.md#wallet-credits) exercises
owner draft/check/publication, quote, confirmation, invoice lookup, reopening and credit
with a sandbox worker. The [voluntary refund path](../../hosted/server/EXECUTION.md#voluntary-refunds)
exercises customer requests, owner review, reserves and same-operation reconciliation.
Public funding remains closed pending qualified merchant checkout and reconciliation.

- **H08.01 — Adapter:** qualify the actual merchant contract, currencies, origins, signatures and idempotency; no guessed FX/provider.
- **H08.02 — Quote and intent:** quote first without opening checkout; confirm a matching unexpired quote once. Persist the accepted quote/operation before the external call. After a lost reply, retrieve the existing intent; expiry blocks a new confirmation, not lookup of one already committed.
- **H08.03 — Event:** verify signature, merchant, environment and intent, then durably handle duplicates/reordering before acknowledgement. A matching test-mode reference must never credit a live wallet.
- **H08.04 — Credit/receipt:** one posting per economic effect, not per event ID; redirects cannot credit money.
- **H08.05 — Refund/dispute:** implement the HD-02/04/09 states, refundable remainder, compensation and audit.
- **H08.06 — Reconcile:** resolve missed webhooks/acknowledgements by operation ID without resending uncertain effects.
- **H08.07 — Lifecycle:** reserve refund funds against concurrent spend; maintenance still processes existing payments/reconciliation.
  Notices follow committed effects and cannot alter money.
- **H08.08 — Payment method builder:** reuse the [owner draft and publication flow](../../hosted/web/tests/integration/payment-builder-flow.mjs). Start with no profiles; customers must see only published methods. The [existing registry](../../hosted/server/src/payments/registry.rs) registers sandbox capabilities, not a live merchant.

For the first merchant, work in this order:

1. Map approved methods, credentials and test/live identities to the
   [payment contract](../architecture/HOSTED_ACCOUNTING_TARGET.md#payment-method-builder).
   Deny unsupported currencies, environments and bindings before any call.
2. Implement [checkout and invoice lookup](../../hosted/server/src/payments/checkout.rs)
   behind the worker. Lose the create reply and recover the same invoice
   before testing credit. If the effect is uncertain, stop and reconcile.
3. Connect the merchant's [paid evidence verifier](../../hosted/server/src/payments.rs).
   Reject wrong amounts or recipients and replay the valid event under a
   different delivery ID. One economic effect must produce one credit.
4. Exercise the [refund adapter](../../hosted/server/src/payments/refunds.rs)
   through lost replies, partial returns and concurrent spend. Test reversals
   separately; a voluntary refund is not a chargeback handler. Compare the
   merchant statement, worker observations and journal before rollout.

**Acceptance:** start with [credit and rejection](../../hosted/server/tests/payments_postgres.rs)
and [refund contention](../../hosted/server/tests/request_selection/refund_race.rs).
For each merchant add cases for signatures, amount/currency, duplicate/reordered
credit, commit loss, concurrent refunds, spent-funds reversals, late success
and delivery outage. In the [checkout journey](../../hosted/web/tests/integration/checkout-flow.mjs) and the synthetic adapter
tests, close checkout, reload history and resume twice after quote expiry but
before invoice expiry. Both clicks must reopen the original merchant invoice:
one intent, one invoice, no wallet credit from resuming. Mark it paid or expire
it between rendering the row and clicking: the stale action returns status, not
a checkout. An unsupported or uncertain invoice offers no resume action; another
workspace cannot use it or obtain its destination.

Leave a synthetic SBP invoice for a $10 wallet credit open and select card for
the same credit. Reviewing creates no second invoice. Reusing the SBP operation
ID for the card quote must conflict. Confirm it with a fresh ID, then replay:
exactly two invoices and two history rows. Pay the card
invoice: the wallet gains $10 and the SBP invoice remains payable. Pay that one
too and replay both callbacks: the wallet has gained $20 in exactly two credits.

With two open invoices and a cap of three, race two new confirmations on
separate database connections. Only one calls the merchant; the other gets
`open_invoice_limit` without consuming its quote. Lose the merchant reply and
expire the accepted quote: the unresolved intent still counts, retry returns
that intent, and another wallet's quota is unchanged. Lower the cap below the
open count: no invoice is cancelled and eligible ones still resume. At capacity
the form links to open payments. Verified closures allow a new confirmation,
not an automatic submission; duplicates cannot free another invoice's slot.

With a synthetic multi-method adapter, publish
one of two methods: a draft, failed check, test credential or unsupported channel
must not appear at live checkout. Disable the published method after creating an
intent: a stale quote cannot start a new payment, but a duplicate verified late
event credits the original wallet once and its refund still resolves.

Publish two methods on the same test connection with a fixed $0.50 fee. For a
$10 wallet credit, checkout must charge $10.00 when the merchant pays and show
$10.00 + $0.50 = $10.50 when the customer pays. Both successful payments must
credit exactly $10. Change the second method to merchant-paid: a new quote shows
$10.00, but the earlier confirmed payment and its receipt still show $10.50.
Reject a fee choice the method or channel does not support.

In `hosted-billing.spec.ts` and `payments_postgres.rs`, set a $5 minimum and $5/$10
quick amounts. With custom entry on, $7.50 can be quoted but $4.99 cannot.
Turn it off: Balance shows only the quick buttons, and a direct $7.50 quote or
first confirmation of its old quote is rejected without opening checkout.
A method capped at $8 then offers only $5; a method capped below $5 is absent.
Reject publication of an empty fixed list. Live merchant/money acceptance remains separate.

#### H09 — Keys, limits, sizing and admission

**Owns:** HC-03/05/06/07, HD-06/07/08. Start at [key access](../../hosted/server/src/access.rs),
[admission](../../hosted/server/src/inference/admission.rs) and the [store](../../hosted/server/src/inference/store.rs).

- **H09.01 — Keys:** scoped one-time issuance, verifier storage, expiry/rotation/revocation; no secret replay. Reject issuance/replacement for a customer's wallet under owner or paired-device authority, including direct API calls.
- **H09.02 — Policies:** enforce workspace/key precedence and units without multiplying budgets; recheck before dispatch.
- **H09.03 — Sizing:** snapshot finite post-expansion exposure and eligible tariff bands; reject unknown/unbounded requests.
  H11 must qualify persisted continuation expansion before resume is offered.
- **H09.04 — Idempotency:** authenticated scoped digests/default snapshots; conflict on changed input. A matching duplicate recovers the original request ID even if no first headers arrived; no redispatch or cross-scope lookup.
  Exercise [duplicate JSON and SSE requests](../architecture/HOSTED_TARGET.md#idempotency-and-sdk-error-responses)
  with supported SDKs even when retry hints are ignored. Check the non-2xx
  envelope before stream headers and the absence of another hold or send.
- **H09.05 — Transaction:** atomically claim/check/reserve/persist; recover lost acknowledgement through the same operation.
- **H09.06 — Queue:** bound/cancel/expire work and atomically revalidate holds; no silent tariff increase beyond approved spend.
- **H09.07 — Fencing/fairness:** service mode, authorization epoch, due policy and budgets apply at reserve and dispatch through the shared scheduler. Qualify bounded waiting and starvation resistance across workspaces separately from connection selection; extra keys cannot multiply a workspace's share or limits.
  Verify [shared adaptive admission](../../hosted/server/tests/request_selection/workspace_dispatch_cases/adaptive.rs)
  with current, stale and fenced reports, and with explicit workspace ceilings.
  Keep the cold two-source
  throughput control separate from the [warmed concurrency matrix](../../hosted/server/tests/request_selection/workspace_dispatch_cases/windows.rs):
  check 2/4/8/16/32 simultaneous sends, queue drain, receipts and balances,
  then test adaptive ramp and backoff independently.
  The two-worker HTTP test verifies both limits across keys and suppliers and
  recovers a replay's original request ID without another send. The single-worker
  test sets a ceiling of 20, keeps a stream open and admits another workspace while 18 requests across
  four keys wait behind two active dispatches. Excess requests are rejected before
  body parsing. Busy rechecks rotate locally without consuming a future dispatch
  turn. PostgreSQL orders current, authorized waiters across workers under the
  shared physical supplier lock. Synthetic tests with one, two and four worker
  processes on one host cover a held SSE slot, continuous background traffic,
  intermittent requests and accounting reconciliation. Deployment-scale load
  and fairness remain unqualified.
  For account supply, repeat the [contention and revocation cases](#dispatch-regression-cases)
  through two actual `serve-text` processes with separate funded workspaces,
  aliases and grants sharing one physical slot. Start with the [SQL claim cases](../../hosted/server/tests/request_selection/routing_cases.rs)
  and [grant replacement cases](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account/route_revisions.rs).
  Hold the first stream open during the change. Require peak supplier
  concurrency of one, no send under the superseded grant and no new slot
  from removing and rejoining a member.
- **H09.08 — Multiplexed ingress:** a connection is not a prepaid generation. Before offering client WebSocket, test independent turns, revocation/tariff change between turns and disconnect/reconnect. One accepted turn gets one request/hold; a denied turn gets neither an upstream send nor another turn's result.
- **H09.09 — API cost selection:** pass H07's approved rates and comparable request sizing to the [shared selector](../../crates/relay-core/src/scheduler/rotation/engine/tests/priced.rs). Apply hard gates and ownership first. In Automatic compare eligible API routes by estimated whole-request cost before latency. Preserve explicit strategies and wait/retry fences.
- **H09.10 — Purchase limit:** enforce the [per-connection allowance](../architecture/HOSTED_ACCOUNTING_TARGET.md#api-purchase-limits) in the physical attempt permit transaction, across all strategies. Reconstruct period totals from attempts; H10 reconciles each bound independently of the customer charge.
- **H09.11 — Subscription to paid API:** enforce the [fallback decision](../architecture/HOSTED_TARGET.md#paid-api-fallback-for-subscription-offers) before every paid backup permit. Compare admitted and current consent, require fresh exhaustion evidence, and reuse H09.10 and the core's ownership/retry checks.
- **H09.12 — Shared outbound proxy capacity (local implementation, deployment
  qualification pending):** qualify the exact proxy and destination under
  H07/H16 using the [pinned HTTPS policy](../../hosted/server/EXECUTION.md#direct-https-outbound-approval).
  Saving a proxy or measuring its speed grants no permission to send.
  The local PostgreSQL fixture covers contention across processes, shared
  auxiliary permits, release and expiry of owner telemetry. Validate the
  pressure thresholds against the deployment's traffic before rollout.
  - Measure at the executor that contacts the supplier, not on Desktop or
    [body workers](../architecture/HOSTED_DEPLOYMENT_TARGET.md#remote-body-workers). Use
    existing traffic, not scheduled downloads or paid test generations.
    Separate queue wait, proxy connection, tunnel setup and supplier TLS
    where observable. Reused or unobserved phases are not zero-time samples.
    Estimate upload and download rates only during sufficiently large,
    continuous transfers. These are path rates, not guaranteed proxy bandwidth.
  - Keep bounded, expiring aggregates per executor, proxy revision, destination
    and transport using opaque IDs. Discard stale observations after a route
    change. Compare sustained connection delays and transport failures under
    load with that path's own baseline. Slow first tokens, gaps between tokens,
    supplier `429`s and client cancellations alone are not proxy congestion.
  - Share one automatic limit on in-flight requests per proxy across sources,
    models and executors, with an optional lower owner ceiling. Start conservatively.
    Reduce new admissions only for the affected path; lower the shared limit
    only on evidence of shared pressure. Recover gradually after healthy samples.
    Claim proxy capacity with the other dispatch limits, never while queued.
    Drain active streams without moving them. Saturation never authorizes a
    direct bypass, a paid fallback or replay of a possibly sent request.

**Acceptance:** extend [workspace dispatch](../../hosted/server/tests/request_selection/workspace_dispatch_cases.rs)
and [key pause](../../hosted/server/tests/request_selection/key_pause_cases.rs)
for concurrent keys, foreign/revoked
IDs, exact balance, unknown/zero price, overflow, deadlines, digest conflicts and
lost acknowledgements. HTTP/SSE/SDK duplicates create no extra hold or generation.

For H09.09 use the [routing fixture](../../hosted/server/tests/support/request_fixture.rs),
not H04.10's rejected price combination. Its public tariff is `(3, 5, 0.40)`,
with A `(2, 3, 0.40)` and B `(1.10, 5, 0.25)`. Both fit. Start with
[Automatic and two healthy routes](../../hosted/server/tests/request_selection/routing_cases.rs).
Use no cache reads and actual output equal to the budget. Amounts below are microUSD.

| Uncached input / output | Purchase A | Purchase B | Expected supplier | One customer debit |
| --- | ---: | ---: | --- | ---: |
| 1,000 / 100 | 2,300 | 1,600 | B | 3,500 |
| 100 / 1,000 | 3,200 | 5,110 | A | 5,300 |

Block B at the purchase cap between quote and claim. The first shape goes to
A for the same customer price. Block both: no send, release the hold. In a
fresh run, let B return an ambiguous `429`: no replay of that operation. Only
the **next independent request** may use A while B waits. Change the tariff
after admission and check the saved price, one hold and separate attempt costs.

For H09.10, record $55 of source A purchases with **No Relay limit**, then set a
$60 limit. Race two $4 purchase bounds through different keys/models: at most
one gets an A permit. Lose the acknowledgement and restart; $4 is counted once,
not freed for a second send. Reconcile supported expense of $3: $58 accounted,
$0 outstanding, $2 available. Lower or toggle the cap; neither spent nor unresolved
amounts reset. Cross UTC month-end with an open attempt; a late result updates
only its original month. A provider top-up cannot open a capped source; raising
or disabling the cap cannot override confirmed upstream exhaustion. Exercise a
qualified alternate at the same customer price and, with none, zero sends and
release of an unspent customer hold. No private budget reason reaches the customer.

For H09.11 first run [an ordinary account wait](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs):
losing the account must not open metered supply. Then use a **different**
[subscription offer fixture](../../hosted/server/tests/request_selection/text_supply_cases.rs)
with controlled exhaustion observations and a counting API. Work down the
table, checking actual sends, the owner attempt and the customer journal:

| Case | Required result |
| --- | --- |
| Default off; then on with only one subscription exhausted | Zero API sends in both cases. When the second subscription is ready, it serves. A missing quota reading, an unclassified `429` or a busy slot is not exhaustion. |
| Both confirmed exhausted; consent for this offer and API, with purchase headroom | One API send and one logical charge at the saved selling tariff. A second model/tier or newly discovered API inherits no consent. An approved API-only offer needs no subscription evidence. |
| Last subscription removed; cap exhausted; or consent revoked while queued | Zero new paid backup sends. Enabling consent after admission cannot widen the queued request. A permit already committed before revocation settles once, even after restart. |
| Subscription rejects before execution vs drops the connection after a possible send | Only proven quota rejection with repeatable input, valid ownership and no client output permits a paid attempt. Uncertain sends, emitted output and an opaque subscription-bound continuation yield zero API sends. |
| Subscription quota recovers | The next independent request uses subscription capacity. Do not move an active API stream; a later pinned turn cannot bypass current consent. |

For H09.12, race two executors and multiple sources through one counting
fixture proxy capped at three. Hold three streams open: the fourth waits or
expires while an independent route still runs. Cancel one, confirm upstream
closure and verify exactly one slot returns. Stall model output without
changing the limit, then delay connections to the proxy across both executors
under load and verify the limit falls. Check gradual recovery, connection reuse,
late samples after proxy replacement and zero direct sends on proxy failure.

#### H10 — Execution, settlement and uncertainty

**Owns:** HC-05/06/09, HD-06/07. Follow [inference](../../hosted/server/src/inference.rs)
through [stream handling](../../hosted/server/src/inference/stream.rs)
and [settlement](../../hosted/server/src/inference/store.rs).

- **H10.01 — Handoff:** persist fenced dispatch through H01 with authoritative identity; no SQL locks across provider I/O.
- **H10.02 — Observation:** retain pre-conversion terminal/usage evidence and safe protocol errors; stateless execution must work before H11 adds resumable success.
- **H10.03 — Streaming:** bound backpressure/duration and handle disconnect/cancel; HTTP success is not completion or retry proof.
- **H10.04 — Close:** settle once at the saved tariff. At the original deadline, test [partial usage, applicable estimate and waiver](../architecture/HOSTED_TARGET.md#reconciliation-and-estimated-settlement) as distinct cases. Partial usage outranks an estimate; with no usable usage or applicable estimator, release even if output was observed.
- **H10.05 — Late evidence:** uniquely credit lower customer amounts; higher expense stays with the operator, never reopen/resend.
- **H10.06 — Restart:** recover the same request/fence/deadline across send, stream, terminal, commit and acknowledgement cut points. Check [execution, delivery and money independently](../architecture/HOSTED_TARGET.md#execution-and-reconciliation-handoff).
- **H10.07 — Bound breach:** inject authoritative usage priced above the saved hold. Cap the customer debit, retain the discrepancy, block new paid admissions for the affected route/variant pending requalification and reconcile once. Other routes and existing obligations remain independent.
- **H10.08 — Purchase reconciliation:** replace the attempt's outstanding purchase bound with evidenced expense exactly once, in the original UTC month. Keep unresolved exposure counted after customer settlement. Inject an above-bound supplier cost: record it in full, fence that variant and leave the customer debit unchanged.

**Acceptance:** [request selection and recovery](../../hosted/server/tests/request_selection/main.rs)
uses PostgreSQL and controlled upstreams for cancellation, duplicate terminals,
bounded hold closure and supplier exposure. The restricted native text slice
uses provider partials or a waiver; the separately approved estimator remains planned.
`hosted/server/tests/first_funded_request.rs` owns the cross-package step 3 proof:
verified funding, two tenants, one physical send, exact posted charge, matching
usage and recovery. Assert durable rows and the upstream counter, not only HTTP status.

#### H11 — Continuations and durable completed turns

**Owns:** HC-06/09, HD-05/06. Start with the actual transport:
[Responses sockets](../../hosted/server/src/inference/websocket.rs),
[native HTTP](../../hosted/server/src/inference/protocol_http.rs) and
[store](../../hosted/server/src/inference/store.rs). A live connection or
a provider reference does not establish durable local replay.

- **H11.01 — Eligibility:** qualify native reference, full history or permitted encrypted payload per route; reject unsupported resume.
- **H11.02 — Scope:** bind lookup to tenant/key/provider/member/model/protocol/adapter/authority, expiry and turn version.
- **H11.03 — Checkpoint:** commit complete turns/tools before resumable success; use CAS/fenced advancement and branch ownership.
- **H11.04 — Payload:** opt-in encrypted/versioned storage with scoped size/TTL limits, not usage-screen or replay access.
- **H11.05 — Recovery:** restore only committed compatible authorized state; apply revocation, expiry and cleanup.
- **H11.06 — Provider updates:** qualify the shared [OpenAI migration contract](../../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations), including ordered configuration/tool updates, preserved reasoning identity and native versus summary compaction. Cache evidence alone cannot establish valid continuation.

**Acceptance:** use [WebSocket continuation](../../hosted/server/tests/request_selection/text_websocket_cases.rs)
and [native text](../../hosted/server/tests/request_selection/native_text_cases.rs)
as starting cases. Exercise turn races, missing/incomplete
payloads, foreign/expired/revoked state and version mismatch. After both
graceful and abrupt restart, restore only valid committed turns, including
those awaiting tool results. Unsupported resume fails before send. Limit
failures cannot silently enable retention or change routes.

Return a tool result under the original call ID. Repeat after replacing the
member, revoking its grant, restarting the worker and reconnecting, one change
per run. Apply the [continuation rules](../architecture/HOSTED_TARGET.md#durable-continuations-and-restart-recovery):
only a new turn with independently valid portable history may move. Never
forward a foreign provider reference or invent lost signed blocks or socket
state. Check supplier and tool counters, the original receipt and the absence
of a second charge for that operation. Status lookup must not return a
transcript. With checkpoints off, inspect storage for the synthetic prompt,
answer and tool contents: none may be retained.

##### Continuation profiles to distinguish

Use the [four conversation measurements](DESKTOP.md#measure-a-conversation)
on the Hosted path itself. Partition by workspace and key. Check that
refresh of the same grant preserves the intended [execution binding](../../crates/relay-core/src/runtime/authorization/dispatch.rs)
while replacement invalidates it. Test stale revisions and two sibling
dialogs with the same cache hint. A matching observation tag never grants
permission to restore a turn.

| Profile | Change worker, then repeat after actual process loss |
| --- | --- |
| [Native Ultra](../../hosted/server/src/vault/grants/tests/partner_cases/converted/ultra.rs) | Test `store:true` with an owner-bound previous ID, ordered tool results, expiry and checkpoint. Separately test `store:false` with complete history and worker-local signed steps. A database binding cannot recreate lost signed steps. |
| [Gemini](../../hosted/server/tests/request_selection/native_text_cases/gemini_continuations.rs) and [Cloud Code](../../hosted/server/src/vault/grants/tests/partner_cases/converted/cloud_code.rs) | Require the issuing owner, original input, matching model and unexpired token. Test ambiguity and interrupted JSON/SSE. Never silently rotate a bound continuation. Do not apply the native token contract to a converted request. |
| [Native Messages](../../hosted/server/src/vault/grants/tests/partner_cases/converted/native_messages.rs) | Verify thread ownership, expiry and independently qualified tool behavior. A saved binding does not establish that a transcript was retained. |
| [Converted pairs](../../hosted/server/src/vault/grants/tests/partner_cases/converted/pairs.rs) | Supply full input and restore only matching native tool blocks. Reject missing required state. Check reordered and changed results, redacted or signed blocks and [interrupted calls](../../hosted/server/src/vault/grants/tests/partner_cases/converted/kimi.rs). Never promote a cache key or client-supplied summary into provider state. |

For **Interactions → Chat Completions**, check the Hosted input boundary
first, then tools, EOF and worker loss with the [disposable database](#funded-request-regression-checks):

```sh
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib -- hosted_interactions_ stored_interactions_bind_
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --lib -- --ignored --test-threads=1 pairs::interactions_to_chat::
```

These checks do not replace the [Core multi-turn replay cases](DESKTOP.md#interactions-to-chat-completions).
Repeat the valid stateless history through Hosted. At
[request validation](../../crates/relay-core/src/gateway/hosted/request/text_modes.rs),
expect rejection before dispatch for a client `thought` step or an
interaction ID with `store:false`. The adapter's storage transition is
not a Hosted conversion.

Before adding storage, identify the existing binding, expiry, cleanup bound,
revocation check and process-local data. Extend the owner only for a proven
gap. Test version and size limits; a status receipt is not a checkpoint.

#### H12 — Usage, reports, export and retention

**Owns:** HC-07/08, HD-07/09 and conditional HD-13. Start with [history](../../hosted/server/src/history.rs),
[export](../../hosted/server/src/http/usage_export.rs), [diagnostics](../../hosted/server/src/inference/diagnostics.rs)
and [notices](../../hosted/server/src/notifications.rs).

- **H12.01 — Evidence:** separate retained financial anchors from expiring request/attempt detail, expense and audit.
- **H12.02 — Metrics:** implement canonical UTC populations, coverage and unknown/stale states; count logical requests once.
- **H12.03 — Projections:** rebuild aggregates and apply late credits idempotently.
  For a [fixed customer report](../../hosted/server/EXECUTION.md#customer-reports),
  compare pages, charts and export at the same watermark. A correction appears
  on refresh; expiring timing evidence must not change saved speeds or response
  times. For [owner Usage](../../hosted/server/OPERATIONS.md#owner-usage), keep
  the interval and filters fixed across pages, **not** settlement or error
  membership. Test a late correction between reads in both views.
- **H12.04 — API/export:** pin a [customer report](../../hosted/server/EXECUTION.md#customer-reports), filter across page boundaries and compare CSV and JSON selections. Test oversized, expired and foreign reports; expect no file. Check formula safety and role-specific redaction. A queued aggregate export needs a separate contract for authorization, retention and recovery.
- **H12.05 — Cleanup:** reviewed retention, reconciliation exclusions, tombstones and backup expiry before production purge.
- **H12.06 — Support:** bounded sanitized labels/correlation and audited lookups, not raw IP/body/header archives.
- **H12.07 — Diagnostics:** implement the [canonical DTO/projections](../architecture/HOSTED_ACCOUNTING_TARGET.md#errors-and-production-diagnostics), deduplication, caps and sink-failure handling.
- **H12.08 — Notices:** implement [SC-05](../architecture/HOSTED_TARGET.md#customer-notifications-and-delivery) with consent/recipient rechecks and qualified HD-13 external delivery.
- **H12.09 — Model status:** project [model monitoring history](../architecture/HOSTED_TARGET.md#model-status-history) for currently authorized models on the server; cover a new model mid-window, a telemetry gap, a revoked grant and a status refresh with zero provider sends.
  Restricted installation tests cover JSON/SSE completion timings, customer
  isolation, collector coverage, immutable retry and slot expiry. Qualify the
  live probe feed and ongoing operation under H16.03.

**Acceptance:** use [report cases](../../hosted/server/tests/request_selection/usage_report_cases.rs),
[diagnostic cases](../../hosted/server/tests/request_selection/request_diagnostic_cases.rs)
and [notice flow](../../hosted/web/tests/integration/service-notices.mjs) to check snapshot
reconciliation, late credits, retention, authorization and event/recipient races.
Distinguish cancellation, uncertainty, recovered attempts and unsettled completion.
Test customer DTOs for secret leakage, not just hidden UI fields. Reads and notice
delivery failures cannot trigger inference or change money/access.

For conversation metrics, reproduce the [eleven-turn control](../../hosted/server/src/vault/grants/tests/partner_cases/converted/observations.rs).
Compare turns 1 and 10 against the counting peer, rebuild the router at
turn 10 and switch source at 11. Expect one private series, distinct change
flags, and an explicit zero versus an absent cache reading. This fixture
does not prove process recovery or a cache saving. Separately vary full
input, delta and local replay where supported, gzip versus identity, and
physical sends per operation. Compare actual body bytes, not headers, TLS
or estimates. Confirm diagnostics off, expired or saturated cannot affect
settlement, leak content or turn unknown readings into zeros.

For volume checks start with the [monthly query control](../../hosted/server/tests/request_selection/usage_report_cases/monthly.rs).
It restarts PostgreSQL, not the OS, and does not generate a month of traffic.
On the [two sizing datasets](#capacity-drill), compare cold and warm query
plans, time to open and page a report, and filtered CSV/JSON against the
same authorized snapshot. Inject a correction and refund across UTC hour
and day boundaries. Verify an isolated tenant sees neither. Pause cleanup,
measure catch-up during traffic and repeat after restore. Account for table,
TOAST, index, WAL and off-host bytes by outcome, supply class and candidate
representation. Estimate a year of aggregates and financial archives
separately from retained request detail.

#### H13 — Default web application and typed transport

**Owns:** HC-01/07/10, HD-08/10. Target: `hosted/web/{package.json,src/,tests/,README.md}`
and the Hosted schema/client compatibility checks. No extraction to another repo.

- **H13.01 — Build:** retain the independent React/TypeScript/Vite artifact; keep test adapters, fixtures and simulated sessions out of its production data path.
- **H13.02 — Transport:** typed same-origin API, sessions/CSRF, cancellation, errors and compatibility checks; no fallback origin.
- **H13.03 — Routes:** implement canonical [customer](../architecture/HOSTED_TARGET.md#navigation-and-screen-responsibilities)/[owner](../architecture/HOSTED_TARGET.md#owner-browser-navigation) routes, deep links and callbacks with separate authority.
- **H13.04 — Configuration:** neutral branding, existing locale registry (English default, Russian, Simplified Chinese) and shared [theme switching](../../hosted/web/DESIGN.md#theme-switching).
- **H13.05 — Browser safety:** scoped memory caches and late-response guards; persist only non-sensitive preferences.
- **H13.06 — Accessibility:** keyboard/focus, mobile, reduced motion and chart tables across locales/themes.
- **H13.07 — Server authority:** use separate public/customer/owner response types and paginated reads. Decode exact decimal strings at the transport boundary. Use operation results and scoped refetch for top-ups, keys and catalog changes; no optimistic balance credit, local issuance or cross-tab price publication.
- **H13.08 — Default site:** check the [public pages](../../hosted/web/README.md#public-pages) against installation settings and supported endpoints. Follow the [website steps](#customer-website-implementation-slices) for sign-in, isolation and optional Studio.

**Acceptance:** start with [production entry](../../hosted/web/tests/integration/production-entry.mjs)
and [customer shell](../../hosted/web/tests/integration/customer-shell.mjs).
Cover incompatibility, missing config, deep links, session/logout races and origin
isolation. Run the production artifact against the disposable server as two customers
and an owner. Inspect response bodies, not hidden controls: customer pages never
receive owner inventory or another wallet. Unplug the API and verify no synthetic
replacement or repeat mutation.

#### H14 — Complete customer cabinet

**Owns:** HC-07/08/10. Integrate the existing `overview/`, `usage/`, `models/`,
`status/`, `keys/`, `billing/` and `notifications/` features under `hosted/web/src/features/`.
Add authenticated account/security actions in account context, not another primary
sidebar item. Use [customer screen responsibilities](../architecture/HOSTED_TARGET.md#navigation-and-screen-responsibilities).

- **H14.01 — Overview:** rolling 24h/7d/30d to server `as_of`; keep current wallet/activity separate. A chart drill-down preserves exact UTC bounds rather than silently applying Usage's calendar-day preset.
- **H14.02 — Usage:** [live request rows](#adaptive-reservation-and-live-usage), scoped filters, pagination, safe detail/export and H12 explanations; preserve snapshot/filter context.
- **H14.03 — Models/keys:** granted catalog/bands, one-time issuance, limits, revoke/replace and lost-response recovery.
- **H14.04 — Billing:** quote, status, receipt/refund and distinct held/settled/estimated values; redirects are not credit.
- **H14.05 — Account and setup:** verified login/session recovery, last-method guard and contextual connection instructions with placeholder secrets; no standalone Help or forced welcome dialog.
- **H14.06 — Failure states:** implement the [browser failure contract](../architecture/HOSTED_ACCOUNTING_TARGET.md#browser-failures-and-unavailable-services); safe reads cannot repeat mutations.
- **H14.07 — Journey/notices:** implement [SC-02](../architecture/HOSTED_TARGET.md#first-customer-request-walkthrough), own notices/preferences and service conditions within existing routes.
- **H14.08 — Status:** bind `/app/status` to H07/H12's authorized rows and observation windows. New catalog identity alone produces no green intervals, latency or request counts.
- **H14.09 — Studio (when offered):** implement [protected entry and key selection](../architecture/HOSTED_TARGET.md#entering-studio-with-a-relay-key). Exercise a signed-out deep link through login back to Studio and a signed-in visit with no extra login. An empty list links to `/app/keys` without issuing a key; a failed lookup does not show the empty state.
  Confirm issuance, dismiss the one-time result and assert the route is still `/app/keys`. Navigate to Studio manually and select the new masked key.

**Acceptance:** extend the [customer journey](../../hosted/web/tests/integration/customer-journey.mjs)
and [report flow](../../hosted/web/tests/integration/usage-report-flow.mjs) for funded
journeys, duplicate/lost responses, revoked authority, render/network failures,
SC-03 reconciliation and lifecycle/notice states across mobile, locales and themes.
No repeated payment/key/generation or secret-bearing support copy. For an offered
Studio, select one of A's two keys: no hold or provider send until explicit submit.
Submit a synthetic image: observe one execution, one Usage row for the selected
key and one charge to A's wallet. Reloading does not repeat it. B cannot read
A's request or submit with A's key ID. Revocation between selection and submit
produces no hold or send. With image support disabled, a direct Studio
visit cannot dispatch or charge. General chat, teams and saved conversations remain out of scope.

#### H15 — Owner web panel, scoped Desktop and explicit transfer

**Owns:** HC-03/04/07/08/09/10, HD-12. Target: existing `hosted/web/src/features/owner/`, Hosted
management handlers, affected typed Desktop wrappers and transfer tests.
Implement the [owner screen passports](../architecture/HOSTED_WEB_TARGET.md#owner-panel)
WS-11–WS-23 in the web owner panel with H13's shared design system and distinct
owner authority. Deliver case/security/setup tasks as contextual actions, not
all-customer, key, payment, audit or settings dashboards. The embedded owner
panel follows the server's navigation. A [paired device](../architecture/HOSTED_TARGET.md#desktop-hosted-scope)
has narrower authority. Preserve the explicit Desktop-transfer flow instead of
treating web sign-in as synchronization.

- **H15.01 — Actions:** bind controls to server permission, fresh proof, revision, confirmation, audit and failure state.
- **H15.02 — Web inventory/pool:** check the advertised lifecycle, membership, rotation and publication against server authority. A device can prepare a membership review, not apply a pool policy.
- **H15.03 — Web access/usage:** verify [live owner rows](#adaptive-reservation-and-live-usage). Separate logical/physical counts and trusted identity from User-Agent; no Applications launcher. Device grants permit scoped server-wide statistics/history, not customer or key administration.
- **H15.04 — Web customers/money/settings:** audited suspension/refund/adjustment and safe diagnostics. From [Payment methods](../../hosted/server/EXECUTION.md#wallet-credits), add/check/publish a test merchant connection and its methods; show the resulting choices in customer Balance. Test that customers and paired Desktop devices cannot read drafts or configure checkout, and that owner reads never return a saved secret.
  Bind H05.06 to [Owner sign-in](../architecture/HOSTED_WEB_TARGET.md#ws-11--owner-sign-in)
  and [Owner security](../architecture/HOSTED_WEB_TARGET.md#ws-22--owner-settings), without a
  new sidebar item.
- **H15.05 — Transfer:** implement [SC-09](../architecture/HOSTED_TARGET.md#from-connection-import-to-first-offer): inspect/snapshot/confirm/stage-and-drain/verify, preserving
  sources and recovery; no implicit synchronization. Transfer selected accounts/API
  sources with their effective proxies, protected proxy authentication and remapped
  bindings under the [proxy-preservation contract](../architecture/HOSTED_TARGET.md#preserve-the-effective-proxy-during-transfer).
  Preserve explicit direct overrides and shared bindings without replacing the
  server's common proxy; unresolved proxy dependencies block activation rather
  than falling back to direct traffic.
  In compatibility mode the [Responses copy](../../hosted/server/SUPPLY.md#copy-desktop-api-sources)
  previews up to eight sources from one Desktop. Each row has its own approval,
  confirmation, cancellation and receipt.
  [`desktop_source_copy.rs`](../../hosted/server/tests/desktop_source_copy.rs)
  covers mixed preview results, cancellation and the committed outcome when the copy wins.
  Responses copies from one pairing remap each shared Desktop proxy to one protected
  server proxy and retain each connection binding. Reuse requires the exact stored
  route, including authentication, and removing one binding leaves the others intact.
  Separately, [account move](../../desktop/src-tauri/src/local_pool/account_move.rs)
  and [server handoff](../../hosted/server/src/auth/local_accounts/handoff.rs)
  exist for the Windows embedded owner session and trusted local workspace.
  Exercise [interrupted moves](../../desktop/src-tauri/src/local_pool/account_move/tests.rs)
  there. A move is not a static copy or a supported remote OAuth transfer.
- **H15.06 — Desktop console:** first verify [owner sign-in](../../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices)
  with no pairing. Then use a saved test pairing without an owner session:
  check Connections, optional Overview/Usage and Pool review independently;
  remove one permission and verify denial at the API. Test expiry, local
  forget and server revocation separately. If fresh pairing is required,
  define an explicit enrollment path and test invitation expiry, destination
  mismatch and approval before offering it. Do not reuse the owner address
  field or infer a device grant from login. Installed-app acceptance remains open.
- **H15.07 — Web investigation:** verify the [Issues filter and receipt](../architecture/HOSTED_WEB_TARGET.md#ws-20--usage-errors-and-request-details).
  Check attempts and bounded capture through the authorized owner API, not
  a second timeline in the dialog. No raw payload or replay console. Paired
  Desktop reads only granted safe detail and cannot administer captures.
  The owner passkey flow returns to the same Usage or request page with its
  filters and exact window after an expired or missing session.
- **H15.08 — Web lifecycle:** implement SC-01/06/07/08 setup, readiness, guarded transitions and change/closure confirmations; do not duplicate service administration in Desktop.
  [Service readiness](../../hosted/server/OPERATIONS.md#service-readiness-and-maintenance)
  is available at `/admin/service`. Check **Profile → Maintenance** in the
  operating workspace and setup at `/admin/operations/setup` separately.
  Owner-confirmed maintenance
  fences new work. Check tester history through the original scope expiry
  and persistent-workspace history separately. Scheduled offer changes use H07.07; public
  opening and closure remain open.
- **H15.09 — Model workspace:** bind publisher-group and within-group ordering, per-model enablement and variant selection to H07/H04. Connections and Pool open the same purchase/sale editor. Test setting an API default, overriding one model, reverting to inheritance and opening the saved draft from the other entry point. The storefront changes only after publication takes effect.
  The restricted owner editor now saves group/model order with drag and keyboard
  controls; order changes need no price publication.
- **H15.10 — Owner notices:** the restricted `/admin/notifications` editor saves without sending and confirms a revision once. The customer journey proves atomic publication and recipient-only reads. Public rollout requires checkpointed fanout; Desktop pairing cannot publish.

**Acceptance:** use [owner navigation](../../hosted/web/tests/integration/owner-navigation-flow.mjs),
[device tests](../../hosted/server/tests/paired_device.rs) and
[Desktop journeys](../../desktop/frontend/tests/e2e/integrations/hosted-device.spec.ts)
as starting points. Exercise advertised actions,
authority/revision races, source recovery, safe counters/capture and
closure obligations. Polling/acknowledging cannot trigger inference, change money
or bypass readiness. Check mobile/keyboard and each shipped locale. Device acceptance
covers granted sections, explicit connection admission/removal, permission/expiry/
revocation failures and rejection of direct calls to web-only operations. Mode
switches do not upload local accounts, overwrite profiles or stop the local API;
closing Desktop does not stop server inference. Confirmed transfers retain the
existing ownership and recovery guarantees.
Web acceptance covers direct provider authorization and explicit local transfer
as separate flows, supported versus unavailable connector methods, and grouped
model controls with keyboard/mobile operation and stale-save recovery. Read-only
customer catalogs retain authorized prices/order without exposing owner controls.

Transfer acceptance also covers account/API-specific proxies, inherited local
common proxies, explicit direct overrides, shared-proxy ID remapping and protected
proxy authentication. Verify the same effective route after a server restart and
with Desktop closed. Missing/unreachable proxy dependencies must leave the target
blocked and preserve source recovery; reject secret leakage, endpoint-only proxy
deduplication and silent changes to unrelated server bindings.
Also cover per-connector transferability, ID/settings mapping, conflicts with
existing destination policies and uncertain apply acknowledgements. Reconciliation
must prevent two active OAuth refresh owners; transfer cannot publish local price
estimates as retail tariffs or overwrite unrelated server catalog settings.
Recovery after staged token rotation must use the current verified credential
generation rather than restore an obsolete source token.

#### Account runtime cutover

The [account bridge](../../hosted/server/SUPPLY.md#account-bridge-setup)
currently starts in `serve`. Keep the existing [division of responsibility](../architecture/HOSTED_DEPLOYMENT_TARGET.md#independent-account-execution).
The first move needs a drain; only a **later compatible management restart**
is expected to be transparent.

Start with the [inventory lock](../../hosted/server/src/auth/local_accounts/store.rs),
[operation journal](../../hosted/server/src/auth/local_accounts/pool/operations.rs)
and [restart cases](../../hosted/server/src/auth/local_accounts/pool/operations/recovery_tests.rs).
Reuse them rather than adding a second lock or receipt store. With the
[same test database setup](#funded-request-regression-checks), establish these controls:

```sh
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --lib -- --include-ignored --test-threads=1 supply::publication_test operations::recovery_tests
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --test request_selection -- --ignored --test-threads=1 server_dispatch_cases::server_account::installed_account_link_rotates_after_restart_and_never_buys_during_a_wait
```

The first group includes the ordinary pending-edit test as well as the
opt-in database cases. A pending edit fences the affected grant, not all
accounts. Recovery must distinguish a committed edit from an abandoned one.
The second group restarts **inference** against a synthetic account peer.
Neither restarts management while the inventory owner continues serving.

| Step | Change | Stop if… |
| --- | --- | --- |
| 1 · Isolate the owner in process | Trace [startup and workspace access](../../hosted/server/src/auth/local_accounts.rs), [credential updates](../../hosted/server/src/auth/local_accounts/authority.rs) and [dispatch](../../hosted/server/src/auth/local_accounts/pool/supply.rs). Route writes and renewal through one inventory owner. Return only scoped views to management. | Another writer can open the same inventory, or a late renewal can overwrite a replacement or revocation. |
| 2 · Cross the private boundary | Keep owner authorization and audit in management. Bind each mutation to its operation and expected revision. Lose the acknowledgement, look up the committed result, then submit a conflicting edit. Exercise the existing [send link](../../hosted/server/src/account_link.rs) separately. | An ambiguous mutation runs twice, stale input wins, or losing management changes who can send, charge or settle. |
| 3 · Switch processes | Drain before the first cutover. Fence the previous writer, start the supervised account owner with private storage, then start management without inventory access. Check readiness, link compatibility and refusal of a second owner. | Restarting management also restarts the owner, or a missing owner makes an account eligible through stale state. |
| 4 · Recover | Run the [restart drill](#management-restart-drill). Rehearse rollback with new admissions fenced: drain, reconcile, stop the new owner and check schema, inventory and link compatibility before restoring the previous owner. | Ownership is ambiguous or state is incompatible. Stay in [maintenance](../architecture/HOSTED_DEPLOYMENT_TARGET.md#maintenance-and-recovery-walkthrough); never run both writers or restore an old grant over a newer one. |

#### Management restart drill

**Required before commercial release (H03/H07/H09/H10/H16).** Closing the
owner panel is not a process restart. Start after the
[account runtime cutover](#account-runtime-cutover).

1. On a disposable installation run the actual participating processes with
   the standard account link, without `local-account-workspace`. Use funded
   test keys and counting synthetic suppliers. Establish one account route
   and an independent API control. The [synthetic TLS peer](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account.rs)
   alone cannot exercise the inventory owner's lifetime.
2. Start an account SSE request. After useful output, stop **only management**.
   Leave the edge, PostgreSQL, inference, account runtime and settlement up.
   While management is down, send another eligible account request with spare
   capacity, the API control and one request under a previously revoked grant.
   Start the compatible management build while the first stream is still open.
3. Require uninterrupted output and a valid terminal on the first connection.
   Each allowed operation must reach its intended supplier once, settle once
   and release unused funds. The revoked grant must produce no send or debit.
   Reconcile physical claims, holds, receipts and supplier counts. An API
   substitution for either account request fails the drill.
4. In separate runs, lose the account owner after a claim and midstream, then
   test database loss. Check [recovery at each interruption](../architecture/HOSTED_TARGET.md#execution-and-reconciliation-handoff).
   No stale owner may renew or restore a revoked grant. Preserve late evidence;
   close holds under the original deadlines without repeating uncertain work.

#### Execution topologies

Compare these configurations **separately** on an isolated installation.
Keep one management process and one inventory owner. Change only placement
between runs; record actual starts, waits and rejections per process and
workspace, not just aggregate throughput.

| Run | What to vary | What to verify |
| --- | --- | --- |
| A · Baseline | One `serve-text`, no helpers. | Locate the first limit in admission, database, supplier slots, CPU, memory or network. |
| B · Inference scale-out | [Two local `serve-text` processes](../../hosted/server/README.md#two-api-workers-on-the-same-origin) behind the same edge, no helpers. | New requests reach both processes. Race two workspaces for one physical slot (H09.07); claims, limits and debits must not double. Drain one process without moving an open stream or replaying a send. |
| C · Auxiliary work | Return to **one** active `serve-text` and [add a remote worker](../../hosted/server/README.md#add-a-remote-worker). | Measure body processing or approved egress against A. The helper does not admit requests, own accounts or take over the primary. |

Run B is a qualification setup, not permission to add a second primary to C.
None of these runs proves [multi-host failover](#post-release-expansion).

- **B:** keep the edge fixed. Compare repeated and new HTTP connections,
  SSE and supported WebSocket reconnects. Identify who selects the process
  and who authorizes the send. Slow one process, then swap roles. Compare
  round-robin with any proposed adaptive assignment on the same schedule.
  Per process record available capacity, assignments, useful completions,
  idle slots while eligible requests wait, P95/P99 wait, refusals and bytes
  in both directions. Repeat with stale or lost capacity reports.
- **C:** compare one and several helpers, including transfer cost and CPU,
  memory and network still needed on the primary. Test 31/32/33 jobs against
  the [32-slot limit](../../hosted/worker/src/lib.rs), HTTP/2 stream budget,
  [report encoding](../../hosted/worker/src/codec.rs) and [receiver](../../hosted/server/src/inference/workers.rs).
  Reject impossible occupancy. Verify 255/256 before narrowing any counter.
  Do not raise the limit without a measured need and old/new compatibility
  tests in both directions. Helper slots are not supplier slots.

#### Capacity drill

Keep this separate from production. Use the same candidate build, database
settings, network, synthetic supply and workspace mix throughout a comparison.
Record physical slots per principal and supplier delay before raising traffic.

1. Reconcile the [funded control](#funded-request-regression-checks), then compare the
   [sequential and mixed tests](../../hosted/server/VERIFICATION.md#measuring-hosted-requests).
   Check actual arrivals, launch lag, terminal replies, provider sends and
   journal entries. A late generator or a saturated synthetic supplier is not
   a measurement of Relay's admission ceiling.
2. On dedicated infrastructure, offer 10 requests/s with 80% SSE and 20% JSON.
   Run a 50/s peak for 15 minutes, the separate [long-stream peak](#long-stream-peak)
   and a continuous 24-hour trial. Include a quiet tenant beside a busy one,
   skewed model popularity, reporting and inventory changes. Vary request
   size (1–2 MiB with tools) separately from [catalog size](../../hosted/server/tests/request_selection/server_dispatch_cases/server_account/scale.rs)
   (1,000 physical sources and 10,000 bindings). Keep [topology results](#execution-topologies) separate.
3. Track P50/P95/P99 of admission, slot waits, selection and provider time
   separately. Sample PostgreSQL waits, CPU, memory, network, WAL and queue age.
   Reject any repeated send, duplicate debit, stale grant or physical overrun.
   For valid funded traffic with available slots, require at least 99.9%
   client success. On confirmed HTTP claims require P95 at most 250 ms for
   **both** handler entry to claim (including queueing) and active admission
   (subtract only that request's queue waits). Report refusals separately
   but keep them in the success-rate denominator. Measure WebSocket turns
   separately from connection setup.
4. Use independent databases for a 6-million-request week and for
   30 days of retained data including dependencies, indexes, maintenance and
   recovery space. Report accelerated seeding separately from elapsed service.
   Keep at least 20% free on **each monitored volume**. Test pressure signals
   without filling a workstation. A larger disk changes the budget, not the
   retention contract.
5. Inject one fault at a time: a lost reply, worker loss, primary restart,
   database interruption, slow proxy or storage pressure. Stop new arrivals,
   drain and reconcile. Compare sends, accepted operations, holds, debits,
   refunds and released memory against the control. Only then raise traffic
   stepwise to find the first limit and verify recovery at the initial rate.

Before the longer runs, repeat `statement_metrics::mixed::funded_peak_rehearsal`
on an idle rig without a concurrent build: 3,000 arrivals in one minute,
two single-slot suppliers, 20 ms each. Use phase timings and counters to
separate generator lag, admission or claim refusals and supplier `429`s.
Do not raise limits or retry to hide refusals. Separately compare the
[1,000-hold drain](../../hosted/server/tests/request_selection/recovery_queue_cases.rs)
with continuous arrivals and then a stopped producer. The seeded ages are
backdated. Measure actual wait, oldest overdue work and recovery throughput
with one and two recovery workers; reconcile the final ledger in both runs.

Use the [mixed-load setup](../../hosted/server/VERIFICATION.md#mixed-load-controls)
with `pg_stat_statements`. Run these separately, on the idle test host:

```sh
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --features statement-metrics-tests --test request_selection -- --ignored --exact statement_metrics::mixed::funded_mixed_control --nocapture
bun scripts/build/cargo.mjs test --manifest-path hosted/server/Cargo.toml --locked --features peak-load-tests --test request_selection -- --ignored --exact statement_metrics::mixed::funded_peak_rehearsal --nocapture
```

Each command must select one test. Compare **scheduled → started → valid
terminal → reconciled**, not `success_pct` alone: that field uses actual
starts. If launches are missing or late, check the generator first. If
arrivals are on time but claims are late, split queue wait from active
admission. If claims are timely, check the supplier and downstream delivery
before changing admission. Never count a missing terminal as a free request.

##### Long-stream peak

Schedule **45,000 starts** at 20 ms intervals for 15 minutes, independent of
completions. Run twice with the same topology, funded workspaces, physical
slots and SSE payloads. Change only supplier duration: 20 ms for the control,
then immediate headers and useful events spread over 30 seconds. Test silence,
slow JSON and blocked client delivery separately.

At 50 actual supplier starts/s and 30 seconds per execution, expect about
**1,500 simultaneous executions** in steady state. This is a sizing check,
not a measured result. Before starting:

- Check the generator, synthetic supplier, connections, memory, bandwidth,
  reservation deadlines and eligible slots with headroom. The [mixed peak
  fixture](../../hosted/server/tests/request_selection/statement_metrics/mixed.rs)
  has two single-slot suppliers, 512 pending requests and an
  [8-second client timeout](../../hosted/server/tests/support/request_fixture.rs).
  Keep this short control unchanged. Build a separately selected SSE profile
  with a bounded pending budget above the target overlap and a timeout covering
  queueing, the full stream and drain. First run the generator directly against
  the counting peer: require complete terminals and no lost or late launches.
  A failed calibration disqualifies the rig, not Relay.
- An [SSE pump](../../hosted/server/src/inference/stream.rs) keeps its
  [admission permit](../../hosted/server/src/inference/admission.rs).
  Today's [process ceiling](../../hosted/server/src/config/limits.rs) is
  1,024 active plus waiting requests **combined**. The [workspace dispatch
  ceiling](../../hosted/server/migrations/0192_adaptive_admission.sql) is at
  most 1,024 **per workspace** across processes. Only [run B](#execution-topologies)
  can fit this profile under those ceilings: use at least two inference
  processes, multiple funded workspaces and enough independent supplier slots.
  Verify actual distribution and lower configured or adaptive limits. Runs A
  and C are bounded controls, not candidates for 1,500 concurrent executions.
  Neither Auto nor auxiliary workers lift these ceilings.

Record each execution's start and end at the supplier. For mean concurrency,
sum the time each interval overlaps `[30 s, 900 s)` and divide by 870 seconds.
Report the peak and time series too. Exclude queued work, sockets and claims
without a supplier start. Explain differences from 1,500 using actual starts,
durations, refusals and waits. For success and reconciliation count **all**
45,000 scheduled operations, including warm-up and replies after arrivals
stop. The [99.9% threshold](#capacity-drill) requires at least **44,955**
valid completions. An incomplete schedule, a duplicate send or debit, or
an unauthorized send fails independently of that percentage. Do not relax
stricter fixture assertions to meet the threshold. If the rig
cannot sustain the profile, leave the drill open. If Relay is the limit,
identify the resource and repeat after correction, without disabling guards.

#### Isolate a bottleneck

Use the [measurement procedures](../../hosted/server/VERIFICATION.md#measuring-hosted-requests)
for independent investigations or a failed capacity check. Fix demonstrated
release blockers in their owning package. Optional tuning stays P2.

1. **Define the comparison first.** Choose one symptom, a primary metric
   and an acceptable regression budget for the other metrics. State what
   would rule out the change. Record baseline variation on an idle rig.
2. **Change one thing.** Repeat baseline → candidate → baseline with the
   same build profile, fixture seed, topology, arrival schedule and supplier
   delays. Separate cold, warm and concurrent runs. Compare useful completions,
   tail latency and resources per completed request, not just a faster stage.
3. **Decide.** Keep the change only if the effect exceeds run-to-run variation,
   the control recovers and the affected denial, interruption and settlement
   cases still pass. If the effect is unclear, keep the original path. Any
   ownership, authorization or accounting mismatch disqualifies the change
   regardless of speed.

For a proposed **database shortcut**, first remove redundant work in the
request itself. Next try a bounded, revisioned read snapshot in Rust. Compare
it with the authoritative result on the **same** request without another hold,
claim or send. Drop the snapshot, miss an update and restart a reader. The
existing authority must still enforce revocation, physical capacity, wallet
and idempotency. A shared cache or read replica needs a measured remaining
cross-process read bottleneck and a tested stale/unavailable path; neither
may authorize a send or replace the write transaction.

| Suspected cost | First comparison | What would rule out the change |
| --- | --- | --- |
| Request processing | Compare the `plain` and `large` 1 MiB JSON fixtures (string vs 128 tools). Then separately vary history and 300+ schemas at 1–2 MiB. Attribute CPU to decompression, parsing, validation, conversion, binding, rechecks and send. Count allocations, reallocations, Tokio tasks, blocking jobs and OS thread starts, not just net growth. Repeat on [Desktop](DESKTOP.md#measure-a-conversation) independently. | A second parse is removed but the wire, tool schema, grant binding or usage changes. Ordinary requests must not launch helpers as subprocesses or block the async runtime on disk. |
| Selection and claims | Compare the [test-only quote layouts](../../hosted/server/src/inference/store/projection_cost.rs) with [actual selection and locked claims](../../hosted/server/tests/request_selection/statement_metrics/exchanges/selection.rs). Keep a plain one-row control. At 1 and 1,000 sources vary occupancy, prices, mixed supply and provider revisions. | Sharing fields loses a row's revision, changes candidate order or recipient, admits a stale quote or costs more on the full path. The packing benchmark alone cannot qualify a worker change. |
| Catalog refresh | Change one model or price. Compare full rebuild with a proposed partial refresh, including concurrent readers, missed notifications and a revoked grant. Combine reads for the same version; measure memory while a long stream pins the old one. | A late read replaces a newer snapshot, a missed notification leaves access open, or old and new snapshots exceed the memory budget. Revalidate at claim. |
| Database work | Separate checkout, round trips, completed statements, rows changed, lock waits, WAL and dead rows by phase. Compare plans with a small and a full catalog; repeat with a blocked wallet and one connection. | A transaction spans a supplier call, settlement failure loses committed terminal evidence, or recovery requires a second send. |
| Queue handoff | Time release → wake → claim for a first arrival and **24 already waiting**. Lose, duplicate and reorder notifications; reconnect and expire a lease. Compare a quiet workspace with a busy one using many keys. | An empty queue hides starvation or excessive polling. A cancelled, revoked or expired waiter can still claim, or a lost wake stalls the queue. |

For **resource limits**, identify the writer, readers, revision and expiry
of each signal. Keep local scheduling hints separate from shared claims.
Sample CPU quota, scheduler delay, memory, storage and connection pressure
in the background. On differently sized hosts, withhold one sample, then
make it stale. Unknown is not spare capacity. Vary short JSON, large tools,
streams and images where offered. Bound queued bytes, encoded and expanded
sizes independently, including WebSocket messages and unknown lengths.
Check limits before allocating the next buffer. Cancel at each handoff;
release local budgets once without erasing an uncertain execution.

For **Auto**, compare a proposed decision without another admission, hold
or send. Switch Auto → manual → Auto through supported settings, keeping
minute limits distinct from occupancy. Try cold start, idle, steady demand,
bursts and recovery. Slow a proxy shared by two routes, then add memory
pressure on one node. Keep an independent third path as the control. Verify
one response per cause at the affected scope, fast reduction and gradual
recovery. Roll back the policy without changing active owners or claims.

For **diagnostics**, compare scheduled and actual waits, limiting scope,
configured and effective ceilings, assignments, sends and client outcomes.
Use bounded labels and timings, never payloads, secrets or raw destinations.
Check old and new readers in both directions and measure collection cost.

#### H16 — Deployment, operations and recoverable release

**Owns:** HC-08/09/11, HD-05/07/09/10/11. Start with [deployment files](../../hosted/deploy),
[operations](../../hosted/server/src/operations.rs), [diagnostic capture](../../hosted/server/src/inference/capture.rs)
and [upgrade and recovery](../../hosted/server/OPERATIONS.md#upgrade-and-disaster-recovery).

- **H16.01 — Packaging:** pin compatible artifacts, document default/custom-site deployment and provide a source-build recipe that works in a fork without upstream CI credentials. The server build does not require the frontend.
  The [source bundle](../../hosted/server/README.md#build-a-deployment-bundle)
  records one revision and checksums the binary, versioned grants, contracts
  and optional matching site. Container and deployment-host qualification
  remain part of H16.02.
- **H16.02 — Host/edge:** measured resources, private services, non-root containers, trusted origins and cancellation checks. Qualify SSE/WS at the edge for offered transports; reject unoffered operations/upgrades without an upstream send.
  The bundle ships a loopback Caddy configuration with distinct, opt-in text
  and transfer routes. Local tests cover origin routing, withheld setup and
  recovery paths, unsupported upgrade refusal, and SSE cancellation without
  redispatch. Linux/Compose networking, edge reload/drain and capacity on the
  intended host remain open.
- **H16.03 — Visibility:** separate probe classes, bounded metrics/logs and external outage alerts with thresholds/recovery/runbooks.
  Unknown telemetry is not zero; keep source maps private and browser/server evidence distinct.
  [Private worker probes](../../hosted/server/OPERATIONS.md#runtime-probes) separate
  listener liveness and store readiness from the disposable HTTPS inference test.
  The bundle includes [off-host edge monitoring](../../hosted/server/OPERATIONS.md#off-host-outage-alerts)
  for the site and public control API. Local fixtures exercise failure, lost
  samples, webhook retry/recovery and a recurring monitor heartbeat. Off-host
  paging and receiver-side heartbeat expiry still need deployment verification.
  The [owner operations API](../../hosted/server/OPERATIONS.md#owner-operations)
  reads saved cleanup and reconciliation passes with grouped failure/recovery history.
  [Private worker alerts](../../hosted/server/OPERATIONS.md#private-worker-alerts)
  check listener/storage readiness, saved passes, overdue holds and unapplied
  terminal evidence. Local PostgreSQL and Prometheus fixtures distinguish a
  clear queue, pending settlement and missing samples without changing the
  journal. Independent live model probes, merchant signals and alerts on
  the deployed private network remain open.
- **H16.04 — Backup:** verified off-host pgBackRest/WAL, compatible vault/config and independently recoverable keys.
  The [backup procedure](../../hosted/server/OPERATIONS.md#back-up-the-installation)
  ships pgBackRest/WAL templates. The schema commits authenticated vault frames
  with their references, preserving both in the same backup/WAL chain.
  The [local TLS S3 drill](../../hosted/server/VERIFICATION.md#named-point-recovery-tests)
  uses real pgBackRest to back up and archive WAL. The delivery monitor confirms
  the exact objects, detects a repository outage and queued WAL, and confirms
  delivery again after the repository returns. Independent off-host delivery
  and key retrieval after loss of the deployment host remain open.
  For installations with account supply, also withhold the
  [account receipt](../../hosted/server/OPERATIONS.md#backup-delivery-alerts).
  A current WAL sample must not clear the missing account checkpoint alert.
  Retrieve both archives independently and verify that the restored installation,
  named point and account generation match before starting either authority.
  Verify daily encrypted off-host backups, completed WAL delivery at least
  every five minutes when data changes, and at least 30 days of recoverable
  sets. Alert on the newest jointly verified point, not the timer or upload.
- **H16.05 — Restore:** isolated closed ingress; reconcile money, revocations, deletions and uncertainty before reopening.
  The local pgBackRest/S3 drill restores the named point without the source
  data or a vault snapshot, [fences the copy](../../hosted/server/OPERATIONS.md#fence-an-isolated-restore),
  and reconstructs and verifies its vault with a separately held key. Other local
  drills cover pre-restore credentials and duplicate dispatch, credit and
  refund effects. Deployed RPO/RTO, independent evidence for the missing
  interval and reconciliation before controlled reopening remain open.
  Rehearse on another isolated host monthly and before risky migrations.
  Break the WAL chain, omit a required account archive, mismatch a checkpoint
  and withhold the key in separate runs. Stay closed on each. With a valid
  set, reconcile an outstanding hold, late refund, revoked access and deleted
  connection. Measure loss and time to safe reopening from host failure
  against the [15-minute RPO and two-hour RTO](../architecture/HOSTED_DEPLOYMENT_TARGET.md#initial-operations-contract).
  A standby is not a substitute for this drill or a second active authority.
- **H16.06 — Upgrade:** preflight, stop/drain, single migrator, readiness/smoke checks and schema-compatible rollback or roll-forward.
  The [upgrade procedure](../../hosted/server/OPERATIONS.md#check-an-upgrade)
  checks the installed migration history before downtime and requires an exact
  schema match for binary rollback. Fixtures verify the [first-release baseline](../../hosted/server/README.md#database-baseline)
  on empty PostgreSQL, rejection of incompatible history, and atomic vault seeding.
  Inventory which supported installations applied the [historical substitutions](../../hosted/server/tests/schema_baseline/equivalence/history.rs)
  in 0151, 0172, 0175, 0177 and 0179. Preserve applied checksums; use new
  migrations with complete definitions. Run [PostgreSQL 16 equivalence](../../hosted/server/tests/schema_baseline/equivalence.rs)
  for clean and incremental installs, then check each supported release pair:
  functions and overloads, constraints, indexes, roles and grants. Synthetic
  history does not identify what a deployed installation has applied.
  Rehearse the [management-only restart](#management-restart-drill) separately.
  An incompatible schema, link or policy change still requires a full drain.
  A deployed release-pair drain and smoke rehearsal remain open.
- **H16.07 — Runbooks:** key/identity/provider/storage/payment/migration failures with safe commands, stop conditions and recovery evidence.
- **H16.08 — Diagnostics:** owner-only fresh-proof/CSRF API, one bounded fenced capture, fixed expiry and persistent counters.
  Missing caps disable capture; optional sink failure cannot lose settlement/audit or cause inference.
  [Temporary diagnostics](../../hosted/server/OPERATIONS.md#temporary-diagnostics)
  covers one in-progress request. Verify the owner API on disposable PostgreSQL
  and through the [browser session](../../hosted/web/tests/integration/diagnostic-capture-flow.mjs).
  Deployment-scale qualification remains open.
- **H16.09 — Readiness/outbound:** version-bound evidence and scoped destinations; no circular prerequisites or health gate on maintenance entry.
  The checklist verifies schema, owner session and revision-bound test access.
  Test listings and sandbox payments cannot pass public-launch checks.
- **H16.10 — Lifecycle:** SC-07/08 drills preserve callbacks, refunds, exports and one active authority through closure/migration.

**Acceptance:** run [health cases](../../hosted/server/tests/request_selection/health_probe_cases.rs),
[maintenance and customer closure](../../hosted/server/tests/request_selection/customer_access_cases.rs)
and [restore](../../hosted/server/tests/request_selection/restore_cases.rs).
Closing one customer is not closing the installation. Add isolated deployment,
restore and service-closure drills to prove cut points,
revocation, capture budgets, sink failure and retained obligations. Canary secrets
must be absent from API/log/support output. Measure actual RPO/RTO and workload;
documented objectives are not results. Deploys, restarts and paid probes need authorization.

#### H17 — End-to-end paid-product acceptance

**Owns:** HC-12 and every package's evidence. This is the public-release gate, not
another implementation shortcut. Real integrations require explicit authorization.

Start from the [local coverage](#local-coverage) for the exact candidate build.
Choose one offer and one installation. Run the [journey gates](#journey-test-gates)
with a test merchant and synthetic supplier first. Reconcile every send, hold,
settlement and refund before repeating a step with external systems. If a gate
fails, return to its [owning package](#package-dependency-map), fix the failure
and rerun the affected journey. Record missing permissions as blockers, not passes.

- **H17.01 — Customer:** qualify supported login → wallet/funding → key/model → correct charge/receipt/report → recovery.
- **H17.02 — Owner:** qualify setup/recovery, promised controls and safe investigation across authorization/retention boundaries.
- **H17.03 — Failures:** execute the cross-package matrix and [reference-derived cases](../architecture/HOSTED_TARGET.md#selected-patterns-and-owning-packages) with Relay evidence.
  Include negative cases for abuse, key revocation, cross-workspace access,
  changed outbound destinations and unverified notification recipients.
- **H17.04 — Distribution:** qualify empty-host/default and custom-site installations, compatible artifacts and applicable WS-01–WS-24 surfaces. Test the stock release and a downstream source build with a changed guide, its own branding and a test merchant. Block unconfigured services: `/docs` must work anonymously, policy links must be the operator's and checkout must reach only the configured test merchant. With no merchant, funding stays disabled. `/app/help` stays absent.
- **H17.05 — Commercial:** resolve HD-01/02/09 with actual merchant, tariff, region/source permissions and customer terms.
- **H17.06 — Operations:** prove measured backup/recovery/capacity, alerts, sink failure, capture stop and rollback in production builds.
- **H17.07 — Sign-off:** trace SC-01–SC-09 to named tests and HD blockers; separate synthetic arithmetic from authorized live evidence.
- **H17.08 — Reopen rule:** bind sign-off to server/web/schema versions, offered operation and transport, credential/merchant scope, tariff and recovery evidence. Recheck affected gates after a change. Rehearse disabling just one offer and entering maintenance with pending holds and payments; do not roll back the journal or reopen on an old green check.

**Exit:** all first-release obligations have verified evidence or the public scope
is explicitly revised by the product owner. No paid route is activated by default
merely because a container, login page or model listing works.

#### Journey test gates

Use the cheapest layer that can actually prove the claim. Existing
[web unit tests](../../hosted/web/tests/unit) and [browser specs](../../hosted/web/tests/e2e)
prove presentation with fixtures. The [core import fixture](../../crates/relay-core/tests/host_management/import_workflow.rs)
proves metadata preservation and failure propagation using an in-memory host.
Neither proves a server vault, tenant boundary, durable money movement or provider permission.

| Run when | Test boundary and required observations |
| --- | --- |
| Changing a pure rule, projection or component | Unit/contract vectors: exact rates and rounding; unknown vs zero; rolling interval edges; catalog order/visibility; per-row validation/confirmation. Use synthetic data and a fixed clock. |
| Changing a server handler, job, migration or connector host port | Isolated migrated PostgreSQL, test vault, fixture identity/payment callbacks, counting loopback provider/proxy. Call real handlers; assert durable rows, generations, balanced postings, attempt/send counts before and after failure/restart. No real external calls. |
| Connecting a tab or changing a served action | Run the **production-built** web client against that server as anonymous, customer A, customer B and owner in separate sessions. Follow the actual route/buttons; inspect authorized network responses and resulting server state. No mocked mutation success or shared fixture snapshot. |
| Changing pairing, renewal or transfer | Run the Desktop adapter and disposable server together with isolated stores. Interrupt both sides at each ownership handoff, revoke pairing, restart and repeat with Desktop closed. Compare source/destination generations, active refresh owners and observed proxy route. |
| Before opening or reopening paid service | H16 isolated upgrade/restore/drain drills with pending requests/payments; H17 separately authorized real sign-in, merchant funding/refund and permitted provider/client receipt. Record installation, offered variant and versions. Never point CI at customer accounts or real money. |

**Action-to-test map.** Start with the linked cases. Extend them where the
last column needs more evidence. A browser spec with mocked responses does
not establish server behavior; run integration scripts through the owning
[server tests](../../hosted/server/VERIFICATION.md#verify).

| Action and related UI tests | Existing starting points | Required pass/fail evidence |
| --- | --- | --- |
| Landing → Models/prices → Start; sign in, return or sign out (`landing-entry.spec.ts`, `sidebar.spec.ts`) | [Identity](../../hosted/server/tests/customer_identity.rs) · [login guard](../../hosted/web/tests/integration/customer-login-guard.mjs) | Anonymous prices even with registration closed contain no private rows. Cancelled callback creates no workspace; two valid returns create one. A protected deep link rechecks identity. Back after logout or late A response in B's session reveals no A data. |
| Balance → quote, top up, return, receipt/refund; Keys → create/edit/reissue/revoke (`hosted-billing.spec.ts`, `customer-key-create.spec.ts`) | [Checkout](../../hosted/web/tests/integration/checkout-flow.mjs) · [keys](../../hosted/web/tests/integration/own-keys.mjs) · [refund race](../../hosted/server/tests/request_selection/refund_race.rs) | Quote/cancel gives zero checkout calls; confirming an expired or changed quote is rejected. A lost confirmation recovers one intent; fake redirect gives no credit, duplicate verified event gives one. Drop issuance reply: one masked key, no second secret. Reissue invalidates the old secret without adding a key or resetting usage. A revoked/expired/over-budget key has zero new sends; refund and inference cannot spend the same funds. |
| External client → Overview → Usage → detail/export (`overview-charts.spec.ts`, `customer-usage-controls.spec.ts`) | [Funded request](../../hosted/server/tests/first_funded_request.rs) · [usage reports](../../hosted/server/tests/request_selection/usage_report_cases.rs) · [browser](../../hosted/web/tests/integration/usage-report-flow.mjs) | Use the [worked receipt](#one-request-statistics-fixture). Assert both outcomes, exact units and tenant isolation across chart, table and CSV, not merely a successful response or screenshot. |
| Customer Models/Status; owner Pool rules (`models.spec.ts`, `customer-status.spec.ts`, `hosted-pool-serving.spec.ts`) | [Order](../../hosted/server/tests/request_selection/catalog_order_cases.rs) · [publication](../../hosted/server/tests/request_selection/model_publication_cases.rs) · [status](../../hosted/server/tests/request_selection/model_status_cases.rs) | Inject a new discovered ID: owner sees it without a frontend build; listing, customer scope, effective tariff and telemetry each require their own evidence. New customer receives approved standard access, not private routes. Order changes once, no draft price on storefront, no green without observations; removal of a grant clears cached customer rows. |
| Owner setup/passkey; Connections → account/file/API/proxy (`owner-sign-in.spec.ts`, `hosted-source-actions.spec.ts`, `hosted-proxy-toolbar.spec.ts`) | [Bootstrap](../../hosted/server/tests/bootstrap.rs) · [source intake](../../hosted/web/tests/integration/web-source-intake.mjs) · [grant cases](../../hosted/server/src/vault/grants/tests) | Anonymous/customer cannot claim ownership or import. Try wrong issuer/principal, cancelled/expired consent, repeated callback, one invalid row and one unchanged duplicate. Only confirmed eligible items persist; a failed write never reports Saved. No pool membership, customer grant, published offer or secret echo. |
| Owner security → set up, replace or turn off 2FA; passkey → code | [owner_passkeys.rs](../../hosted/server/tests/owner_passkeys.rs), [owner_recovery.rs](../../hosted/server/tests/owner_recovery.rs) | No access between proofs. Competing submissions accept one code once. The limit survives a restart; a missing key does not bypass 2FA. Changes end owner sessions and fence pending proofs; server-local recovery clears the factor. |
| Owner security → link or unlink a method → sign in | [Profile](../../hosted/server/tests/customer_profile.rs) · [separate OIDC registrations](../../hosted/server/src/auth/federation/tests.rs) · [browser](../../hosted/web/tests/integration/owner-federation-flow.mjs) | Only pre-linked owners reach the authorized destination. Switching methods cannot skip 2FA. Unlink/reset fences affected attempts and sessions. |
| Paired source copy vs local account move | [Copy](../../hosted/server/tests/desktop_source_copy.rs) · [move](../../desktop/src-tauri/src/local_pool/account_move/tests.rs) | Preserve the original static source. For a supported move, interrupt after drain and after destination commit before reply. Recover the same operation with at most one refresh owner. Check inherited authenticated proxy, shared binding, explicit direct and unsupported method. No direct fallback. Verify server-side dispatch after restart with Desktop closed. |
| Pool → picker/member pencil/rotation/rules (`hosted-pool-serving.spec.ts`) | [Membership](../../hosted/web/tests/integration/pool-members.mjs) · [rotation](../../hosted/web/tests/integration/pool-rotation-flow.mjs) · [dispatch](../../hosted/server/tests/request_selection/workspace_dispatch_cases.rs) | Cancel/undo unsaved selection changes nothing. Save, pause, park, restore and reorder; stale revision cannot overwrite. Review paid backup, cancel, then save and reload: only the selected offer/sources change, with zero upstream sends. Observe a blocked fixture request on its member/model; the highlight clears on finish. No predicted next member. Member order is not storefront order. |
| Owner Overview → Usage/case; Notifications → customer bell (`hosted-owner-usage.spec.ts`, `owner-notifications.spec.ts`, `notifications.spec.ts`) | [Owner reports](../../hosted/server/tests/request_selection/owner_usage_cases.rs) · [diagnostic capture](../../hosted/web/tests/integration/diagnostic-capture-flow.mjs) · [notices](../../hosted/web/tests/integration/service-notices.mjs) | Show posted charges, not deposits. Inspect a masked request/refund by reference without impersonating. Draft has zero recipients; duplicate publish/interrupted fanout gives each eligible customer one notice, later registrants none. A reading it leaves B unread and cannot change its target's state. |

Across these journeys, open/refresh/back, switch locale/theme or filters and
repeat a lost acknowledgement. Ordinary reads and presentation actions must not
make provider sends, create keys, enqueue imports, post money or publish notices.
Call the underlying API with wrong role/foreign IDs as well as checking the UI.
Unplug the backend: prices, funds and status become unavailable, not fixture
values; offer a safe read/status retry, never an automatic repeat of a mutation.
Cover keyboard-only, narrow screen, supported locales and inaccessible clipboard
on the critical paths; do not multiply every database fault by every viewport.

#### One-request statistics fixture

Use the [SC-03 worked amounts](../architecture/HOSTED_ACCOUNTING_TARGET.md#money-scenarios-and-worked-checks)
as independent expected values, not totals calculated by the UI under test.
Steps 1–3 describe an isolated one-request case. The [funded control](#funded-request-regression-checks)
shares its first amounts, not the entire time window or later report totals.
Step 4 is a **future estimator** case, not current settlement behavior.

1. A verified synthetic payment funds A with **10.000000 USD**, B with nothing.
   At 23:55 UTC A sends one text request: 40,000 ordinary input tokens at 20 USD
   per million and up to 30,000 output at 40 USD per million. No cache/tier fees.
   Assert one **2.000000** hold, available **8.000000**, one physical send.
   B cannot use A's key record, wallet, request lookup or export via B's session.
2. Final evidence is 10,000 output tokens: **50,000** normalized tokens and a
   **1.200000** charge. Post after midnight. Assert one closed hold, zero reserved,
   **8.800000** available, one logical request. Repeat the same idempotent POST,
   payment event and settlement delivery: same logical ID, no additional send,
   credit or debit. A status read is not a replay of the generated answer.
3. Pin UTC `[from,to)`, model, key and report watermark. A's chart bucket for the
   **start day**, filtered Usage totals, request receipt and CSV must agree on
   1 / 50,000 / 1.200000. The journal debit has the **next day's posting time**.
   Owner aggregates include A once; B sees no rows/charge or private metadata.
   With a second funded B request in a separate run, owner totals include both;
   A's saved report remains unchanged. A foreign export cannot be downloaded.
4. Only after an estimator is approved and implemented, start a fresh
   **10.000000 USD** wallet. Forward substantive streaming output but supply no
   usable provider usage, partial or final.
   Observe held/pending, advance the controlled clock to the saved deadline,
   settle the approved **0.600000** estimate, then deliver authoritative
   **0.400000** evidence twice. Assert one **0.200000** credit, **9.600000**
   available, no second request/send. A report pinned before the correction
   retains its watermark or explicitly expires; a fresh report for the same
   start window shows net **0.400000** and the later posting. An unknown token
   count is never presented as zero. Until then, test the existing partial
   usage and waiver branches under [H10](#h10--execution-settlement-and-uncertainty).

#### Cross-package failure and acceptance coverage

| Scenario | Primary packages | Required result |
| --- | --- | --- |
| Two callbacks register one subject | H04, H06 | One identity/workspace/wallet; no orphan credit account |
| Customer supplies a foreign resource ID | H02, H06, H09, H12, H14 | No cross-workspace data, charge, grant or existence disclosure |
| Customer A closes a workspace with a dispatched request and a pending payment; B stays active | H04, H06, H08–H10, H12, H14, H16 | A cannot create new keys, funding intents or dispatches. Close the original hold once and reconcile a later verified payment once, even if its callback repeats. Closure alone sends no refund. After restore, A's revoked key still fails; B's access and wallet are unchanged. |
| Two keys spend the same remaining balance | H04, H09 | Guarded reservation, no negative wallet or multiplied limits |
| Two tenants share one member; one loses a grant while queued | H01, H07, H09, H10 | No doubled physical capacity or private-state reuse; the denied dispatch has zero upstream sends |
| A second generation starts on an open socket after key revocation | H01, H09, H10 | Previous handshake/hold authorizes nothing; reject before send and finish the first request independently |
| Provider evidence exceeds the qualified price bound | H04, H07, H10 | Debit at most the hold; preserve uncapped evidence and stop selling the affected variant until its bound is verified |
| New model discovered; then tariff, grant or monitoring goes stale | H07, H12, H14, H15 | Inventory updates without frontend constants; public, authorized, status and runnable projections retain their own rules |
| Commit succeeds but acknowledgement is lost | H04, H08, H09, H10 | Lookup/reconcile same operation; no extra generation/credit/debit |
| Multiple events describe the same payment | H08 | One economic credit independent of distinct delivery event IDs |
| Process dies after dispatch intent | H03, H10 | Proven not-sent or uncertainty; no lease-based blind resend |
| Client disconnects after output | H10 | Supported cancellation/evidence policy, not automatic free execution |
| Late usage differs from estimate | H04, H10, H12 | Lower amount credited once; higher expense not extra customer debit |
| Source is removed during refresh/request | H03, H07, H15 | Fence preserved; no secret resurrection or broken history |
| Continuation is foreign/expired/partially saved | H11 | Clear rejection; no cross-user replay or silent extra retention |
| Browser signs out before an old response arrives | H13, H14 | Cache/UI cannot expose previous authenticated data |
| Detail expires while money evidence is retained | H04, H12 | Honest detail-unavailable state; financial totals remain auditable |
| Refund/chargeback arrives after spend | H04, H08 | Explicit obligation/restriction/compensation; no destroyed history |
| Restore point predates revocation or a payment | H03, H08, H16 | Reconcile/invalidate affected state before ingress; never trust old DB alone |
| Backend/web versions differ | H02, H13, H16 | Qualified compatibility or clear refusal, not misinterpreted money/schema |
| Single host and colocated monitoring are lost | H16 | External alert plus independently usable backup/key recovery |
| Confirmed cancellation versus unknown disconnected outcome | H10, H12, H14, H15 | Distinct explanation/counters; no unsupported refund, outage alert or blind resend |
| Failed attempt recovers within a successful logical request | H10, H12, H15 | Nested attempt evidence, no extra failed request or duplicated customer charge |
| Response completes but settlement remains unresolved | H04, H10, H12, H14, H15 | Successful execution and pending accounting both visible; status lookup does not regenerate |
| Upstream error contains secrets, markup or customer content | H12, H14, H15, H16 | Allowlisted safe evidence only in API/UI/logs/support output; no raw-message fallback |
| Optional diagnostics sink drops events or fills storage | H03, H10, H12, H16 | Partial/unavailable coverage and bounded health signal; durable money/audit safeguards remain intact |
| Capture races, expires, loses authority or restarts | H03, H05, H16 | Single scoped allowance, fixed deadline and recoverable counters; otherwise capture stops, no implicit extension |
| Browser render/read fails after a mutation may have committed | H08, H09, H13, H14 | Safe fallback and same-operation status recovery; no invented zero balance or repeated effect |
| Refund approval races inference spending | H04, H08, H09 | Separate atomic refund encumbrance; same funds cannot be spent/refunded twice |
| Notice delivery is duplicated, unknown or no longer consented | H03, H06, H12, H14 | One logical notice, bounded delivery/recheck, no money/access mutation or unverified recipient |
| Readiness expires or config changes before activation | H02, H05, H15, H16 | Revision-checked activation rejects stale evidence; no frontend bypass |
| A scheduled price/removal job is late or runs twice | H04, H07, H09, H12 | One effective revision; old holds protected, inconsistent new admissions blocked |
| Maintenance/closure races queued work and payment callbacks | H02, H08, H09, H10, H16 | New effects fenced, accepted obligations reconciled, no blind replay or discarded money |
| Owner moves host/domain or retires the installation | H03, H05, H08, H12, H16, H17 | One active authority, reviewed identity migration, retained obligations/export/revocation |
| One caller floods login, keys, queue or integration URLs | H05, H06, H09, H16 | Bounded scoped work and outbound authority, no victim enumeration, cross-tenant access or global budget multiplication |

For each row, expand test IDs, exact fixtures, injected cut point, expected states,
money postings, public error and operator signal in the owning package before code.
This matrix defines the minimum review coverage.

#### Scenario evidence checklist

Use the [scenario walkthroughs](../architecture/HOSTED_TARGET.md#step-by-step-scenario-map)
to review the following in order within each journey. The middle column
identifies where to start, **not** proof that the final check has passed.

| Scenario | Existing starting points | What still needs proof for release |
| --- | --- | --- |
| SC-01 | [Bootstrap](../../hosted/server/tests/bootstrap.rs) · [owner recovery](../../hosted/server/tests/owner_recovery.rs) | Start closed → recover owner → reject stale readiness → explicitly activate the reviewed scope. |
| SC-02 | [Funded control](#funded-request-regression-checks) · [key isolation](../../hosted/server/tests/request_selection/workspace_dispatch_cases.rs) | Verify identity → fund wallet → issue key → send once → recover the receipt after loss. |
| SC-03 | [Credit](../../hosted/server/tests/payments_postgres.rs) · [refund race](../../hosted/server/tests/request_selection/refund_race.rs) · [late evidence](../../hosted/server/tests/request_selection/text_late_cases.rs) | Reconcile exact reserve, charge, refund and correction against the balanced journal, including duplicate events. |
| SC-04 | [Request diagnostics](../../hosted/server/tests/request_selection/request_diagnostic_cases.rs) · [capture](../../hosted/server/tests/request_selection/diagnostic_capture_cases.rs) | Distinguish unknown cause → authorize bounded investigation → stop capture without replay or disclosure. |
| SC-05 | [Service notices](../../hosted/web/tests/integration/service-notices.mjs) | Freeze recipients → interrupt and retry delivery → verify consent, isolation, expiry and no money effects. |
| SC-06 | [Publication-plan PostgreSQL cases](../../hosted/server/tests/request_selection/model_publication_plan_cases.rs), [funded browser journey](../../hosted/server/tests/first_funded_request.rs) | Exact review/receipt, notice and activation, saved holds, cancellation, and emergency supersession |
| SC-07 | [Maintenance](../../hosted/server/tests/request_selection/customer_access_cases.rs) · [restore](../../hosted/server/tests/request_selection/restore_cases.rs) | Verify a [management-only restart](#management-restart-drill) under traffic. Separately fence admission → drain → restore in isolation → reconcile obligations and confirm the independent outage signal. |
| SC-08 | [Backup recovery](../../hosted/server/tests/backup_recovery.rs) · [payments](../../hosted/server/tests/payments_postgres.rs) | Add a whole-installation closure/migration drill: one active authority, funds, exports, late events and verified teardown. |
| SC-09 | [Onboarding and transfer](#journey-test-gates) · [additional route](#qualify-one-additional-route) | Keep onboarding and transfer distinct → preserve proxy and ownership → park → admit → publish → prove visibility and measured status separately. |
