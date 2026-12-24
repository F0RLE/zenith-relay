# Hosted verification and measurements

[Installation](README.md#choose-an-installation) · [Operator shortcuts](README.md#operator-shortcuts) · [Architecture](../../docs/architecture/README.md#hosted-text-request)

These procedures check a restricted build. Read the prerequisites for each fixture, including [local HTTPS](README.md#local-https-qualification). Local results are not [release acceptance](../../docs/roadmaps/HOSTED.md#remaining-release-work).

| Question | Start here |
| --- | --- |
| What needs to be installed? | [Build and contracts](#verify) · [Temporary PostgreSQL](#temporary-postgresql) · [Browser](#browser-and-https) · [SDKs](#client-sdk-checks) |
| Which journey changed? | [Installation and checkout](#installation-and-checkout) · [Owner recovery](#owner-recovery) · [Funded request](#funded-request-and-live-usage) · [Sign-in](#direct-and-partner-sign-in) · [Report corrections](#report-snapshots-and-owner-corrections) |
| Did the server choose and finish the right work? | [Selection and queues](#request-selection-and-recovery-queues) · [Dispatch and fairness](#server-dispatch-and-fairness) · [Terminal evidence](#terminal-evidence-and-recovery) · [Device observations](#device-observations) |
| Which part is slow? | [Baseline and comparison controls](#measuring-hosted-requests) · [Database](#database-exchanges-and-preparation) · [Large pools](#large-account-pools) · [Reports](#reports-and-monthly-windows) |
| Can the installation recover? | [Monitoring](#health-and-monitoring) · [Disk pressure](#simulating-disk-pressure) · [Diagnostics](#diagnostics-and-operations-recovery) · [Restore](#isolated-restore) · [Named points](#named-point-recovery-tests) |
| What runs outside the server? | [Installed Codex](#installed-codex-retry-probe) · [Web and outbound fixtures](#web-and-outbound-fixtures) |

## Verify

From the repository root, `bun run ci hosted --plan` shows the server checks
without running them. Use `hosted-ui` for the web build and `worker` for the
standalone worker. For a full `hosted-integration` run, prepare the built site,
Chromium, [PostgreSQL](#temporary-postgresql), [Caddy](#browser-and-https) and
[backup tools](#isolated-restore), then set `RELAY_HOSTED_TEST_WEB=1`.
`hosted-package` uses PostgreSQL, Caddy and a verified `RELAY_HOSTED_TEST_BUNDLE`
instead. Remove `--plan` only after preparing the corresponding fixtures.

The Hosted web unit suite checks `openapi.yaml` and `inference.openapi.yaml`
against the Axum route declarations, including conditional routes and the
listener-specific exceptions in `hosted/web/tests/unit/contracts/hostedRoutes.ts`.
Run `bun test --tsconfig-override tests/tsconfig.bun.json tests/unit/contracts`
from `hosted/web`. This checks the union of builds, not which routes are enabled
on a running installation. Use the PostgreSQL and edge tests below for that.

From the repository root:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml
cargo test --locked --manifest-path hosted/worker/Cargo.toml
cargo test --locked --manifest-path crates/relay-core/Cargo.toml --test hosted_execution_boundary
```

Run `bun test scripts/build/hosted-bundle.test.mjs scripts/build/hosted-installer.test.mjs` to check packaged
service files and checksums. On Linux with systemd tools, this also validates
the bundled systemd units offline.

### Temporary PostgreSQL

Set `RELAY_TEST_PG_BIN` to a PostgreSQL **bin** directory containing `initdb`
and `pg_ctl`, then run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test schema_baseline --test bootstrap --test payments_postgres -- --ignored`.
`schema_baseline` applies version 1 twice and checks that it seeds exactly one
closed installation and no customer data. It compares clean and incremental
installs, pins historical function-body substitutions by version and checksum,
and verifies each affected overload before and after its upgrade. New migrations
must declare complete function definitions. Run it with PostgreSQL 16.
Each test creates and stops its own temporary SCRAM-protected cluster on loopback;
no test accepts an external database URL. On Unix run as a non-root user.
For the installer’s first sign-in, also set `RELAY_TEST_CADDY` to the absolute
Caddy executable path and `RELAY_HOSTED_TEST_WEB=1` with the production web build
and Playwright Chromium installed. Run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --test installer_owner -- --ignored`.

### Browser and HTTPS

With `RELAY_TEST_PG_BIN`, `RELAY_HOSTED_TEST_WEB=1` and Playwright Chromium, run
the local account journey against a separate HTTPS server and database:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml --features local-account-workspace \
  --test owner_passkeys local_accounts_import_and_sign_in_use_the_real_hosted_workspace -- --ignored
```

#### Edge proxy and WebSocket load

Set `RELAY_TEST_CADDY` to the absolute Caddy executable path and run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --features caddy-tests --lib --test request_selection -- --ignored edge_ --skip hosted_websocket_capacity_1000_with_caddy`.
The cases cover route and cookie isolation, readiness-based balancing without
replay, redacted errors, Gemini cache methods, native Responses WebSocket
continuation, private probes, and completed and disconnected SSE on HTTP/1.1
and HTTP/2. A separate journey signs
in two customers and an owner, checks wallet, key, history and CSV isolation,
logs out the owner without ending their customer session, and revokes a key with
one request in flight and another waiting. To test the bundled
Caddyfile, set `RELAY_HOSTED_TEST_BUNDLE` as below.

Run the opt-in WebSocket load case with the same Caddy and PostgreSQL:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml --features caddy-tests \
  --test request_selection -- --ignored --nocapture hosted_websocket_capacity_1000_with_caddy
```

One text worker keeps 1,000 native connections across ten workspaces after
their first completed turn. The test observes idle pings on both hops,
continues two turns while the worker is full, and reconnects 64 clients. The
provider and database are local fixtures; this measures connection capacity,
not provider throughput.

### Client SDK checks

For the official Python SDK smoke test, install `openai==3.60.0` in an isolated
environment and set `RELAY_TEST_OPENAI_PYTHON` to its absolute Python executable.
With the same Caddy and PostgreSQL settings, run:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml --features openai-sdk-tests \
  --test request_selection sdk_responses_over_https -- --ignored
```

The SDK trusts the fixture CA and checks SSE, the status receipt, and replay
with the same operation ID after completion or disconnection. The test uses a
local supplier and verifies the wallet and upstream send count.

For Claude and Gemini, install `anthropic==2.14.0` and `google-genai==3.6.1`
in an isolated environment and set `RELAY_TEST_NATIVE_PYTHON` to its absolute
Python executable. Use the same Caddy and PostgreSQL settings:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml --features native-sdk-tests \
  --test request_selection over_https_supports_count_json_sse -- --ignored
```

These tests check the key-scoped catalog, token counts, JSON and SSE replies,
Claude request IDs, Gemini signed text history, stream interruptions, request
receipts, and duplicate operations against local suppliers.

### Health and monitoring

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored health_probe_cases`
to check probe deadlines, lost vault access, read-only PostgreSQL, restore fences
and absence of inference or journal effects. The bootstrap test covers readiness
loss and recovery while the control process stays up.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored worker_metrics_cases`
to check scoped grants, missing data, overdue holds, unapplied terminal
evidence and read-only collection through an actual settlement.
With disposable PostgreSQL and `basic_archive`, run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --lib backup_monitor`
and repeat with `-- --ignored` for the database checks. The latter compiles a
pgBackRest JSON fixture and exercises role isolation, primary/standby and restore
fences, real archive status, and missing repository objects.
From a checkout, run
`promtool test rules hosted/deploy/monitoring/alerts.test.yml hosted/deploy/monitoring/worker-alerts.test.yml hosted/deploy/monitoring/backup-alerts.test.yml`
for alert thresholds, stale samples and recovery. For local delivery, set
`RELAY_TEST_MONITORING=1` and absolute `RELAY_TEST_CADDY`, `RELAY_TEST_BLACKBOX`,
`RELAY_TEST_PROMETHEUS` and `RELAY_TEST_ALERTMANAGER` executable paths, then run
`bun test scripts/build/hosted-monitoring.test.mjs`. The fixture uses loopback
HTTPS, private worker and backup scrapes, and a disposable webhook receiver.

### Installation and checkout

For a packaged-install check, set `RELAY_HOSTED_TEST_BUNDLE` to the absolute
path of a locally built bundle and run `cargo test --locked --release --manifest-path
hosted/server/Cargo.toml --test bootstrap -- --ignored`. For the checkout browser
journey, set `RELAY_HOSTED_TEST_WEB=1` for `hosted/web/dist` or set it to the
absolute path of a separate web build.
Install the web package's Playwright Chromium or set `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`.
When a site is present the test uses a fresh browser profile and a virtual
authenticator, not a real passkey.
With the same web build and browser, run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test customer_identity -- --ignored`
for owner approval, customer login and checkout against the built site. It checks
origin, CSRF, session and intent binding, one-use assertions and receipt recovery
after a lost response across qualification and payment actions. The loopback
issuer counts actual calls: busy starts preserve pending attempts; stale and
expired callbacks never exchange a code; expiry during exchange creates no
session. Checkout checks draft isolation, changed revisions, check expiry,
ordered methods, both fee choices,
fixed and custom amounts, cap reduction, and retirement without cancelling
accepted invoices. It also checks quote expiry, lost browser and merchant replies,
cross-wallet reads, the concurrent open-invoice cap and a verified $10.00 credit
for one $10.50 payment, including history after a restart. It reopens the same
invoice twice after quote expiry and rejects cross-wallet, mismatched, expired
and paid handoffs. The same journey checks notice revision and session binding,
rollback, receipt recovery, audience cutoff, private read markers and expiry.
It requests a $2 refund from that $10 credit, verifies the exact decision and
replays a lost approval response with the same operation ID. Retiring the
original method does not stop the refund. A lost merchant reply keeps $2
reserved until lookup posts the refund once. It also checks failure releases
the reserve, declining creates no posting, and payment history stays isolated
across wallets after restart.
The journey also checks suspension, reinstatement and closure through the
owner browser, exact receipt lookup after a lost response, access isolation,
and denial of case reads and writes by a valid paired Desktop.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --lib
identity::tests -- --ignored` for the Google and Telegram flow with loopback
issuers and for enabling Email without changing a stored customer realm.

### Owner recovery

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test owner_recovery -- --ignored`
for concurrent replacement attempts, old-key and session denial, factor reset,
one audit receipt and an unchanged funded wallet. The normal listener exposes
no recovery route, and the fenced restore refuses the local command.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test owner_passkeys -- --ignored`
for backup enrollment, sign-in with both keys, rejection of foreign-session and
replayed challenges, and competing revocations of the last two keys. It also
covers 2FA setup, replacement and removal, no session between proofs, expired or
stale completions, concurrent code reuse, unavailable storage key and the code
check budget across a restart.

### Funded request and live Usage

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test first_funded_request -- --ignored`
for atomic source/proxy provisioning, idempotent replay, qualification through a counting proxy,
model access in the owner catalog, a verified USD 10 credit, a USD 2 hold, a USD 1.20
charge for 50,000 tokens across price changes, a separate USD 0.31 purchase
expense pinned at dispatch, linked customer receipts, monthly cap enforcement,
emergency suspension and its customer inbox notice, duplicate delivery and recovery
across worker restarts. Both journeys open customer and owner Usage before
admission and verify the same cost cell through settlement using real change
events. With `--nocapture`, compare `live usage` from database timestamps to
the first observed DOM values on the same machine, not provider latency. Model and
limit writes check revision conflicts, owner attribution and receipt
recovery without re-signing in. Two-source pricing checks exact values, stale
inputs at immediate and scheduled confirmation, and customer visibility. The
scheduled-change journey checks API cancellation and receipt lookup, automatic
announcement when saving a higher price, recovery after a dropped save
acknowledgement, and activation of the announced tariff after supplier costs change.
The cap scenario checks a
one-microUSD shortfall, exact fit and outstanding cost after the customer hold
has closed. The browser pauses and resumes an API source, checks a lost response
without a second change, and verifies that a revoked source offers no controls.
Both tests pair a native device, check inventory before/after restart, and revoke
the grant. A supplier price change after reservation must prevent the claim;
a fresh reservation tests the new rate, including incomplete usage.
The persistent workspace also recovers sign-in and refunds USD 2 from the
original checkout after generation. Before and after restart it verifies
USD 1.200600 in net generation charges, USD 0.730160 in supplier costs and
USD 6.799400 left in the wallet. Both tests use synthetic identities and
credentials; neither contacts a real provider or merchant.

#### Model monitoring

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored model_monitor`
for scoped grants, rolling retention, and collector runs against a counting
loopback Prometheus fixture. It covers recovery and outage readings, neutral
gaps, conflicts, republication and status reads with no provider calls.

#### Desktop source copy

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test desktop_source_copy -- --ignored`
for one-use approval in the owner browser, exact-plan and device fences, a
lost-approval reply, atomic native commit, and qualification through the copied proxy.

### Direct and partner sign-in

For direct and partner sign-ins, set `RELAY_TEST_PG_BIN` and run:

```sh
bun scripts/build/cargo.mjs test --locked --release --manifest-path hosted/server/Cargo.toml --lib -- --ignored --test-threads=1 vault::grants::tests::
```

These tests use the transfer API, a disposable database and the encrypted
vault. They check approval, cancellation, renewal races, reopening a saved
credential, catalog discovery, a single native send and revocation. Only
loopback TLS peers act as issuers and suppliers.

Filter that command to `vault::grants::tests::partner_cases::converted::`
for the [wire-pair tests](src/vault/grants/tests/partner_cases/converted.rs).
Each direction checks qualification and tool continuation, premature EOF
and loss of the worker. Inspect the hold, reported usage and journal after
recovery, not just the client stream. The same suite checks native Ultra
storage modes and Cloud Code continuation across workers, including a gzip
refusal. These tests supply a controlled load reading so optional diagnostics
are reproducible; they do not qualify a live provider.

### Request selection and recovery queues

With PostgreSQL, run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored`.
Scenarios are grouped by topic under [`tests/request_selection/`](tests/request_selection/);
shared fixtures and loopback suppliers live in [`tests/support/`](tests/support/).
`text_terminal_cases::journal_disk_full_rolls_back_holds_and_recovers_captured_usage_once`
injects PostgreSQL `disk_full` (53100) on the hold and settlement journal writes.
It checks that a failed hold never dispatches and that a saved reply settles
once after writes recover. It does not fill a filesystem or simulate loss of WAL.

`recovery_queue_cases::thousand_holds_with_one_and_two_recovery_workers`
compares the recovery gauges with open requests and their deadlines after
each batch. The oldest age comes from deliberately backdated holds, not
time spent waiting during the test. The measured close rate includes these
checks but excludes seeding and the final wallet audit.

### Simulating disk pressure

On Windows or Linux, run these `request_selection` tests with disposable
PostgreSQL (`RELAY_TEST_PG_BIN`). They change disk readings on a loopback
worker and check recovery without restarting it or filling a filesystem.

```sh
bun scripts/build/cargo.mjs test --locked --manifest-path hosted/server/Cargo.toml \
  --features storage-fixture-tests --test request_selection -- --ignored \
  --test-threads=1 --nocapture worker_metrics_cases::disk::
```

One scenario keeps a stream active across a critical reading. The other
blocks only `conversation_samples` writes until the real queue overflows,
then switches to 80% and back to 79%. It checks all three skip counters,
terminal records, the wallet and resumption of writes. Run these tests alone.

To replay a fixed reading in the default loopback fixture, use the same
feature and set `RELAY_TEST_DISK` **only for the test process** to
`used_percent:free_MiB` (e.g. `79:4096`, `80:4096`, `50:255` or `90:4096`).
Omitting it keeps real measurements. Both tests above supply their own
sequences. `serve-text` never reads this variable. An explicit storage
watch cannot be combined with the fixture; a real critical or low-space
reading still takes priority. Do not use simulated readings for capacity runs.

#### Diagnostic write comparison

For a paired diagnostic-write control use
`--features statement-metrics-tests,storage-fixture-tests` with PostgreSQL 16
and `pg_stat_statements`. Run `statement_metrics::diagnostics::funded_json_dialog_control`
alone with `RELAY_TEST_DISK=79:4096` and `80:4096`, alternating the order.
Both send the same explicit synthetic dialog on the JSON baseline below.
The test verifies one saved observation or one counted skip for every start,
including warm-ups, and measures table and index growth after warm-up.
Only optional **writes** differ; this is not a benchmark with all telemetry removed.

For the cost of observing a turn as well as saving it, compare the same
dialog control to `statement_metrics::diagnostics::funded_json_no_dialog_control`,
both at `79:4096`. The latter omits the explicit dialog header and checks
that there are no samples and no skipped writes. Aggregate metrics stay on.

### Measuring Hosted requests

Start with the isolated command below. Change one input at a time. The
profiles here are synthetic experiments, not server defaults or evidence
that a release meets the [capacity criteria](../../docs/roadmaps/HOSTED.md#capacity-drill).

| Compare | Controls |
| --- | --- |
| Request path | [Baseline](#isolated-baseline) · [Windows sampling](#windows-sampling-and-scenarios) · [Result modes](#reading-the-result-modes) · [Public catalog](#public-catalog) |
| Storage and locks | [Database exchanges](#database-exchanges-and-preparation) · [Vault](#vault-io) · [Settlement and slot handoff](#settlement-and-slot-handoff) · [Storage growth](#storage-growth-and-retention) |
| Arrival rate and concurrency | [Mixed traffic](#mixed-load-controls) · [Fixed peak](#fixed-peak-profile) · [Adaptive window](#adaptive-window-and-rejections) · [Overlapping replies](#overlapping-replies) |
| Size and selection | [Large requests](#large-request-bodies) · [Candidate selection](#selection-and-claim-cost) · [Large pools](#large-account-pools) |
| Other work during traffic | [Exports and pool changes](#exports-and-pool-changes) · [Reporting windows](#reports-and-monthly-windows) |

#### Isolated baseline

To compare changes to admission, storage or settlement, run this test alone
with `RELAY_TEST_PG_BIN` pointing to PostgreSQL 16 with `pg_stat_statements`.
Only its disposable cluster preloads the extension.

```sh
bun scripts/build/cargo.mjs test --locked --manifest-path hosted/server/Cargo.toml \
  --features statement-metrics-tests --test request_selection -- --ignored --exact \
  --test-threads=1 --nocapture statement_metrics::funded_json_baseline
```

The control separates the first request on a fresh fixture, the next 15
warm-ups and 256 measured sequential JSON Responses with 100 input and 100
output tokens, one workspace, one model and two loopback suppliers. Cold
here means the first generation, not process launch or a cold OS cache.
Compare the same build profile and hardware. Latencies include reading the
body. SQL totals cover top-level worker, vault and report-reader calls,
not the sampler. The exchange and mixed controls also group statement
counts and cumulative execution time by role and phase in the disposable
database. Only fixed labels leave PostgreSQL, not statement text or parameters.
Concurrent execution times overlap; their sum is not client latency.
The control prints the package and schema versions, build mode, host parallelism,
worker pool limit, checkout and SQL timeouts, and PostgreSQL settings. Record
the tested revision and hardware separately. Peak open, active and lock-blocked connections for
these SQL roles are sampled at 10 ms intervals. `lock_wait_samples`
counts samples with any lock wait. Only then does the observer read
`pg_locks`. `lock_age_p50_p95_p99_us` uses the last observed age per
backend and wait start, not the full duration. `lock_paths` shows
`waiting<-blocking/lock_type`; `inactive` means no active command and
`unknown` means an unidentified blocker. A single wait may have several
blockers or change paths, so do not sum these counts. Brief waits may go
unseen; no observed ages means no percentiles, not zero latency.
Schema growth includes indexes and page slack; WAL is cluster-wide. Tuple sizes include
warm-ups. For memory, sample the printed test PID separately from PostgreSQL.
This is a regression baseline, not a sustained throughput or disk forecast.

That PID includes the client and both fixture suppliers. To isolate the
worker, substitute `statement_metrics::mixed::routes::isolated_api_worker`.
Read `isolated_worker` lines as they arrive, not from a buffered test log.
Each transport (JSON, then SSE) starts a fresh `serve-text` child.
Sample its PID at `completed=0` (ready, before generation), `1` (first
complete response) and `33` (32 more). `phase=idle` follows two seconds
without requests, before checking supplier sends, responses, settlements
and wallet. The worker's background tasks remain active throughout.

#### Windows sampling and scenarios

On Windows, build `request_selection` with `--no-run` and pass the printed
executable path to `pwsh -File scripts/diagnostics/hosted-worker-samples.ps1 -TestBinary <path>`
from the repository root. Keep `RELAY_TEST_PG_BIN` set to an absolute path.
The script sets `RELAY_TEST_WORKER_SAMPLER` for the test only. The driver
waits for an acknowledgement on stdin at each boundary, so no next request
can start during the reading. Never set this variable for a standalone run.
The sampler rejects missing boundaries and readings over 10 ms late.
`elapsed_us` is time between samples, including driver overhead. For client
latency use the `mixed` lines. `cpu_ms` is cumulative at readiness, then a
delta per interval, not wall time. Divide the warm delta by 32. Short
intervals can fall below the OS
counter resolution. Resident and private bytes are snapshots; peak RSS is
since process launch. These are not allocator or thread-creation counters.
Repeat without the sampler to compare latency.

Choose `-Scenario` on Windows, or run the corresponding exact test without
the sampler. Except for `api`, the test prefix is
`server_dispatch_cases::server_account::routes::`. These use a signed TLS
fixture, not a subscription or a live provider.

| Scenario | Test | JSON | SSE | Clients per wave / account slots |
| --- | --- | --- | --- | --- |
| `api` (default) | `statement_metrics::mixed::routes::isolated_api_worker` | short | short | 1 / n/a |
| `signed` | `signed_routes` | short | short | 1 / 1 |
| `signed-batch` | `isolated_short_batch` | short | short | 4 / 4 |
| `plain` | `isolated_plain` | 1 MiB string input¹ | paced | 1 / 1 |
| `large` | `isolated_large` | 1 MiB with 128 tools | paced | 1 / 1 |
| `large-batch` | `isolated_large_batch` | 1 MiB with 128 tools | paced | 4 / 4 |
| `large-queue` | `isolated_large_queue` | 1 MiB with 128 tools | paced | 4 / 1 |

¹ Sizes include the envelope and 128 bytes of trailing whitespace. The
fixture verifies the input and schemas but reports fixed usage, not a
tokenizer estimate. Paced SSE uses a short request and 64 deltas, with
15 ms between events. The client checks the entire stream including the
terminal. This is not the sustained long-stream peak test.

The fixture renews readiness every five seconds. Sequential replies wait
2 ms; batched replies wait 250 ms so even large requests can overlap.
Compare like delays only. Each wave waits for all four responses before
starting the next. `peak_open` and `peak_claimed` count overlapping database
intervals from start or claim until close, not simultaneous supplier sends.
`warm_claim_us` includes work before claiming, not just queue time.

The HTTP loopback fixture builds a client per call: it has no direct IPv4
pin and bypasses the direct HTTPS transport cache. Its TCP count does not
measure reuse on pinned HTTPS, a CONNECT tunnel or an auxiliary node.

#### Public catalog

For the single-host public catalog comparison, use the [baseline command](#isolated-baseline) with
`public_models_cases::cache::single_host_catalog` instead of `statement_metrics::funded_json_baseline`.
The control times the live installation check plus retrieval of public JSON
bytes from PostgreSQL or a test-only shared snapshot in Rust. It checks those bytes
against the HTTP catalog outside the timer. Each rotating series separates
one first read and 16 warm-ups from 256 reads with one or four concurrent
readers. The fixture supplies the new snapshot key after a price change
and a model pause. It does not measure invalidation delivery, HTTP rendering,
generation or authorization caching.

Run `public_models_cases::cache::updates::` separately for a catalog of ten
models on 1,000 accounts. The HTTP control checks an unchanged catalog, a
single price change, a batch, a withdrawn route and a missed test snapshot
key followed by resynchronization. `http_us` covers the next read through
client decoding, not the write. `sql_ms` covers the catalog statement only.
`warm` and `retained` count reusable supply sets. `probe_tuples` and
`inventory` count sequential tuple reads plus index fetches in a separate
full projection, not unique rows or allocations. The upgrade control compares
all status rows and public prices with schema 194. Display order is computed
once per published scope within the statement, never reused across requests.

#### Database exchanges and preparation

Run `statement_metrics::exchanges::funded_json_database_exchanges` separately
with the [baseline options](#isolated-baseline) to compare top-level SQL calls with request/reply
turns by role on the worker and vault connections. The disposable fixture adds two loopback
listeners and counts the first nonempty reply after one or more writes on
each connection. It verifies one batched exchange versus three individual
ones. This counts neither packets nor statements. It includes connection
setup during the sample, pool synchronization and background traffic, but
not the admin sampler. It records no contents. Do not use timings from this
extra hop for comparison with the direct baseline.
Use `statement_metrics::exchanges::funded_proxied_json_database_exchanges`
for a third, lower-cost source via a loopback proxy. It checks that the proxy
received every send and no supplier received a direct request. `tcp_proxy`
includes warm-ups. Compare each route with itself across revisions.

Run [`statement_metrics::exchanges::trace::`](tests/request_selection/statement_metrics/exchanges/trace.rs)
alone to attribute turns by phase. The observer holds back the first reply
bytes while a separate fixture connection checks the phase and query start
time on that socket. Parse/Describe can change `query_start` before execution.
Use completed statement counts to verify that a query ran. `after:<phase>`
means the last observed query did not change, not another execution of that
SQL or proof of what caused the exchange. The tests
compare turns with top-level statement counts for warmed JSON and report
requests, then isolate recurring checks while a stream waits for a slot.
The queue sample excludes listener setup, initial planning and release.
Do not use these instrumented runs to compare latency.

`statement_metrics::exchanges::prepared_installation_check` isolates the
migration check on one warmed vault connection. It reports bytes in both
directions, exchanges and PostgreSQL execution time for 256 calls, excluding
preparation and pool checkout. Compare its bytes with the worker totals above,
not its elapsed time with end-to-end latency.

`serve-text` keeps the worker and vault pools separate. Both synchronize
connections on return and probe them again on checkout after at least one
second idle. `statement_metrics::exchanges::inference_vault_reuses_fresh_connections_and_checks_idle_ones`
checks immediate reuse, idle probes and replacement after disconnect.

#### Vault I/O

For the vault only, measure connection use and file work separately:

```sh
bun scripts/build/cargo.mjs test --locked --manifest-path hosted/server/Cargo.toml \
  --features statement-metrics-tests --lib -- --ignored --exact --test-threads=1 \
  --nocapture vault::read::timing::connection_hold_and_file_cost
```

`read_source` starts a transaction and takes the shared vault lock **before**
reading the saved route and both requested slot revisions in one statement.
This gives the read a fresh snapshot after a concurrent writer finishes.
The marker and files are still verified under the lock. Neither authorization
nor decrypted data is cached. The control uses one pre-opened connection,
16 warm-ups and 256 samples per route. `hold` measures from just after the
checkout probe to the pool's release callback; `read` covers the full call.
`files` is a separate warm control for the marker and file verification using
already selected slots under the same lock, not an estimate obtained by
subtracting percentiles. It does not simulate a slow disk or a contended pool.

#### Reading the result modes

Keep the result modes separate. `sequential_http` waits for each reply;
`paced_http` schedules arrivals independently. In a paced run `window_ms`
is the plan, `arrival_span_us` measures the first to last actual start,
`max_arrival_gap_us` exposes a pause even if the generator caught up, and
`drain_us` covers the last start through the last client outcome. Setup,
funding and audit time do not count as traffic. `tcp_peak_open` and
`tcp_after_drain` count simultaneously open client sockets on the worker
listener, including idle keep-alive connections. `tcp_new` counts new accepts
on the Relay and supplier listeners during the sample, not connections
reused from setup. These do not count pending tasks, permits or database
connections. `sql_fixture` exercises
database operations directly and `seeded_projection` copies row shapes.
Neither row counts nor historical timestamps prove continuous service.

#### Mixed load controls

For a short mixed control, replace the [baseline](#isolated-baseline) test name with
`statement_metrics::mixed::funded_mixed_control`. The client schedules
100 requests at 100 ms intervals without waiting for previous replies:
80 SSE and 20 JSON. Each synthetic supplier delays replies by 20 ms.
`supplier_wait_p50_p95_p99_us` measures actual timer waits including
scheduler delay, separately from admission. It excludes request parsing
and transport. Do not subtract percentiles of different measurements.
The two stream qualifications are excluded from the send counts.
`success_pct` divides validated completions by actual starts, not planned
arrivals. Per-transport reports separate first useful output, successful
completion and failure times. JSON needs the expected output and usage;
SSE needs the exact fixture through its terminal. Only a complete text
delta starts the useful-output sample, not a comment or `response.created`.
`partial` counts failures after useful output and `missing_useful` counts
starts without any. `None` means no measurements for that distribution.
Run `statement_metrics::mixed::calibration::refusal_queue_keepalive_and_lost_terminal`
separately to check a denied start, a delayed successful stream and a
truncated stream against the wallet, sends and worker timings.
All mixed controls reconcile purchases against the supplier periods, revenue
against the journal, and charges against each wallet. No open requests,
unpriced costs, outstanding holds or recovery backlog may remain after the
last reply. The short control checks the cache counters against
the fixture: 80 replies report reads, but only 8,000 of 100,000 input tokens
are cached. The metrics scrape is outside the measured network interval.

`statement_metrics::mixed::funded_thousand_workspace_control` uses that
same schedule for 1,500 requests across 1,000 funded workspaces. Of these,
900 send one request each and 100 send six each. Operation IDs repeat
between customers. The control verifies ownership and transport for each
receipt, every wallet, and the two single-slot suppliers. It reports
end-to-end percentiles by cohort, not concurrent sessions or a peak rate.
Funding and the subsequent wallet audit are outside the measured interval.

#### Fixed peak profile

For the **50 requests/s** profile, use `--features peak-load-tests` instead
of `statement-metrics-tests` in the command above. Run exactly one case at a
time on an idle, dedicated host:

- `statement_metrics::mixed::funded_peak_rehearsal`: 3,000 arrivals in one minute.
- `statement_metrics::mixed::funded_peak_fifteen_minutes`: 45,000 arrivals in
  15 minutes (36,000 SSE and 9,000 JSON). The same 1,000 workspaces repeat
  every 30 seconds, with 180 requests per regular and 30 per quiet workspace.

Both keep the two single-slot suppliers and 20 ms delay. The generator starts
one request every 20 ms regardless of replies, reaps completed tasks while
scheduling, and fails at 512 pending tasks rather than slowing down. Compare
the last actual start with the scheduled window and the elapsed time including
the final replies. A run fails if any start falls beyond the window, P95 launch
lag exceeds one interval, or either P95 full admission (including queueing)
or P95 active admission exceeds 250 ms. The launch
checks measure the generator, not server latency. A rehearsal or a passing
schedule unit test is not a sustained peak result.

`statement_metrics::mixed::funded_peak_independent_clock_control` repeats
the one-minute schedule with separate blocking sleeps for arrivals and
synthetic replies. It keeps the 20 ms minimum delay, worker settings and
all acceptance assertions. Compare observed supplier pauses, including
on rejection, to isolate timer overshoot. This diagnostic does not replace
the normal rehearsal or change any server or OS timer.

#### Adaptive window and rejections

`statement_metrics::mixed::funded_adaptive_window_control` runs the same
one-minute schedule with an approved ceiling of four per API source. Each
starts at one, without prewarming. The test checks actual overlapping sends,
the final window of each source, all receipts and the same timing budgets.
It does not qualify the two single-slot profile. A fixed-width ordinal in
the synthetic input links each pause to the client start and its receipt,
even with overlapping sends. No operation header is forwarded.

On the first observed rejection, broken delivery or invalid reply, the
generator stops launching, takes one bounded snapshot (up to one second)
and collects all outstanding client outcomes before failing. It reports
unstarted arrivals separately. The snapshot covers worker permits, queue,
SQL pool, request counts and completed stages. Stage totals add elapsed
time across overlapping requests and retries. Send counts exclude setup.
These observations are not atomic or final balances. No client retry is made.

Both successful and rejected runs report `permit_window` from one database
snapshot covering the first reservation through observation. `first_claim_us`
is the delay to the first permit, `held_us` sums the occupied time of both
slots (including open permits), and `idle_since_close_us` is present only
after a permit closed and none remain open. The three `*_pending_us` fields
(`both_free`, `one_free`, `full`) partition wall time with at least one
reservation awaiting a claim or release. Simultaneous handoffs count once.
`pending_request_us` sums waits across requests, so it can exceed wall time.
On success, the test reconciles this sum and `occupied_slot_us` against
individual intervals. A pending reservation does not prove eligibility.
`held_p50_p95_us` measures completed claim-to-close intervals. For fixed
single-slot sources, `handoff` measures close to next claim on the same
physical supplier only when that successor was already reserved at close.
This includes database commit time and fresh authorization, not just wakeup time.
Terminal and application times sum only observed events. Missing samples
are not zeroes.

#### Settlement and slot handoff

`statement_metrics::mixed::settlement::slot_release_includes_posting_checks_with_a_thousand_workspaces`
isolates one settlement including deferred journal checks. It reports function
times and verifies both sides of the hold and close against the workspace
and installation accounts. These use separate indexed lookups; no posting
check is skipped or moved after the release.

To isolate database work from that queue, run
`statement_metrics::contention::two_free_sources_with_live_waiters`.
It compares two free suppliers with no competing heartbeats and with 24
waiting workspaces. The oldest request must get a permit; the newest must
yield. Each case reports the first quote and claim, then P50/P95/P99 for
ten repeats on the same connection. Each case compares the installed
functions with a rollback-only control that removes their plan overrides.
Both use the same holds but separate backends. The first trial and each
group of five repeats report nested statement planning time alongside the
combined quote and claim time. Planning is included, not added to it.
Only these trials enable nested planning counters. The test rolls back each
trial and releases all holds. These are SQL timings, not HTTP throughput.
The quote, locked claim and shared binding lookup use generic plans
within those calls only. Other statements keep the caller's plan mode.
The targeted branch first looks up the source, then its current evidence
by item. The large-pool control measures the change in inventory and
route-head counters within each transaction, not pending reads from other
uses of the pooled connection. It checks all three caller plan modes and
the real locked JSON and SSE claims.
PostgreSQL can reuse statement plans on a worker connection for the key's
model list, streaming availability, offer and request supply, account-only
rule, reserved membership, quote projection, occupancy and queue rank.
A comparison computes the claimant's rank once in the same
snapshot as its competitors. It still reads the applicable rows on each
call. Plan reuse never extends a heartbeat,
freezes an access decision or grants a permit.

#### Selection and claim cost

Run `statement_metrics::exchanges::selection::` separately to measure the
full candidate reply and the locked claim. On the same 10,000 account/model
links it varies admission for one model (one or 1,000 physical accounts).
It removes only the optional membership entry inside a rollback, then repeats
with the current pinned set. Both paths must return the same complete ordered
items, including their account bindings and prices. `unrelated_window` then
widens an API source for another model. A separate backend counts function
calls for the quote alone: one projection per candidate, no API width lookups
for unrelated sources. The ranked quote only attaches `api_slots` for matching
windows configured above one, subject to current revision and capacity checks.
An absent width means one, not unlimited capacity. The locked claim remains
authoritative. A two-source SSE control compares no competition with the
oldest and newest of 24 waiters.

After release, `selection_shape` compares the original items with three
hypothetical JSONB layouts: shared offer fields, shared top-level fields and
shared account fields as well. It counts PostgreSQL text bytes including new
envelope keys and checks exact reconstruction in order. These are not wire
measurements or a change to the worker format. The scale fixture deliberately
uses identical policies; distinct quotas and prices may reduce the savings.

To measure the cost of factoring out one repeated account template, run
`--features statement-metrics-tests --lib -- --ignored --exact --test-threads=1 --nocapture inference::store::projection_cost::account_quote_packing`
on disposable PostgreSQL. The test uses the installed `text_quote_item`
function to build synthetic inputs. Variation 0 repeats all but three IDs,
1 alternates occupancy, and 2 gives every policy a different priority.
After a warm-up pair it alternates the order of nine paired measurements.
SQL time starts with already assembled JSONB and includes rendering text.
Rust time covers typed decoding and collecting identities in order, not
ranking, claiming, network transfer or rebuilding full JSON. Full field
reconstruction is checked separately. Neither format changes the live worker.

For the same comparison starting from rows instead of finished JSONB, use
`inference::store::projection_cost::account_quote_before_aggregation`.
Both timers on the SQL side include constructing and rendering the output.
The compact variant retains each policy and occupancy; only matching
account bindings share the first route's fixed fields. Variations 3 and 4
alternate provider revisions or give each row a unique revision. This
fixture excludes authorization joins, API sources and conversion metadata;
it does not establish equivalence for arbitrary live pools.

The selection and claim cases exclude preparation and report totals over five trials. Count
wire turns on one borrowed connection, not pool checkout, return or rollback.
Shared hits are buffer accesses, not distinct pages; reads need not be physical
disk I/O. A second connection samples the source advisory lock by backend and
source. Report the number of observed intervals and median lower/upper bounds,
from confirmed possession and from the last prior absence to rollback reply.
Missed intervals are not zeroes. Sampling adds load; these diagnostics are
neither exact lock durations nor client latency measurements.

#### Exports and pool changes

Compare `statement_metrics::mixed::funded_mixed_control` with
`statement_metrics::mixed::funded_mixed_exports` to isolate customer reports
on the same 100-request schedule. The latter checks two report opens and
eighteen exports without changing either supplier.
`statement_metrics::mixed::funded_mixed_pool_changes_and_exports` adds an
owner pause and resume for each supplier in turn.
Before the second pause the test waits for a claim with both suppliers
in its reservation and for all holds limited to the first remaining supplier
to leave the queue. HTTP arrivals continue throughout. The separate
`resumed_source_cannot_replace_the_only_member_of_an_older_hold` test forces
an abrupt switch: if the only reserved supplier is paused before the claim,
the hold is released without a purchase. A newly resumed supplier is not
added to that reservation.

The pool-change test checks new claims during both pauses, including continued
use of the other supplier. In both export profiles eight pairs of customer
exports check the pinned receipt list
and rejection of a different workspace; a fresh report must include later
settlements. The SQL counters and connection samples include `report_reader`
alongside the worker and vault roles. Reader setup is outside the interval.
The reported export time is for each pair of concurrent database reads, not
an HTTP download.

#### Overlapping replies

For overlapping requests use `statement_metrics::mixed::funded_slow_reply_control`:
16 SSE and 4 JSON, one arrival every 500 ms, with a 600 ms supplier delay.
It requires concurrent use of both suppliers. All mixed controls check
that claim-to-close intervals never overlap on the same single-slot API
source. `overlaps` counts arrivals with an earlier claim still open.
`mean_held_us` uses the actual claim-to-close intervals, not a sum of percentiles.
Claim to terminal observation includes transport and supplier time, not
just Relay work. Observation to application measures the separate delay
before accounting applies the evidence. Neither measures lock wait time.
The worker's `terminal_capture` histogram measures each attempt to commit
terminal evidence, including the connection wait measured by `terminal_checkout`.
`terminal_reconcile` measures the subsequent accounting statement on the
same connection, excluding optional affinity writes. The two statements
commit separately. Failed capture does not start accounting on this path.
`http_excluding_supplier_pause_p50_p95_p99_us` subtracts the measured pause
from each matching request before computing percentiles. It still includes
both loopback transports, queueing and fixture overhead, not just Relay CPU.

#### Large request bodies

For large requests use `statement_metrics::mixed::funded_large_context_control`.
It runs two independent series with **1 MiB** and **2 MiB** HTTP bodies.
Each sends 16 SSE and 4 JSON requests at 500 ms intervals. The bodies are
prepared from templates and padded after the JSON, not inside the input.
Each ordinal replaces an equal number of filler bytes before the client
start. Work to prepare a launch can affect generator lag, not Relay timing.
The fixture counts one token per ASCII input byte and credits a test wallet
for each series. Check sends, receipts, purchases and released holds as in
the short control. Neither these token counts nor the lower request rate
model a real provider's context limit or throughput.

If these bodies are slow with an empty queue, isolate preparation using
`bun scripts/build/cargo.mjs test --locked --manifest-path crates/relay-core/Cargo.toml --test hosted_execution_boundary -- --ignored --exact --nocapture large_http_preparation_costs_before_and_after_admission`.
Repeat with `large_http_history_and_tools_preparation` for the same sizes
with 65 messages and 315 function schemas instead of one string. The tests
time parsing and binding at admission and revalidation and binding at the
send fence without PostgreSQL or the network. They check normalized bytes
and the binding on every iteration. Compare the same build profile and
machine, then repeat the funded control. Do not add the four medians to
estimate P95.

Launch lag, full response time and the database interval from reservation
to claim use individual observations. The latter includes slot contention
and excludes earlier HTTP work. By contrast, `p50_p95_p99_upper_seconds`
reports **upper bounds** from the [routing histograms](OPERATIONS.md#runtime-probes).
`dispatch` includes the queue; `selection` includes the scheduler lock wait.
Retries of a selection can increase the sample count without a second send.
Do not sum or subtract percentiles.

For HTTP text, `http_admission` includes key checks, body upload and parsing,
reservation and dispatch. It stops before the provider reply. The active
variant excludes only time waiting in the dispatch queue, not slow uploads
or database contention. Both record one sample per confirmed claim, none
for refused requests, duplicate operations or WebSocket turns. Compare
sample counts against attempted requests and errors separately. A short
control is not a [deployment capacity test](../../docs/roadmaps/HOSTED.md#capacity-drill).

#### Large account pools

For the large account pool, filter `request_selection` on
`ten_thousand_links_retain_one_thousand_physical_permits`. It compares
two requests on an isolated `serve-text` worker after clearing the optional
supply cache. Stage totals are counter differences for each request, not
percentiles. With `statement-metrics-tests` the test also profiles the
tool check, reservation and quote with and without the cache, then the
locked claim. It repeats the quote and claim for SSE with a separate hold.
Each phase runs in a rollback-only SQL transaction and
retires its connection so pending counters cannot appear in the next phase.
It reports function calls and elapsed time, not statement text. Those
transactions use the worker role and send nothing. They are **not** the
HTTP observations; profile overhead, connection state and cache warmth differ.
After both holds are released, a separate read as the fixture owner reports
execution time and per-table buffer hits and loops for the route evidence
used to select compatible inventory, first for all 1,000 sources of a model
and then for one source. It compares the resulting bindings with the entire
expected set in both directions. It prints neither the plan nor its literals
and does not run in the timed HTTP series.
On this fixture an unadvertised tool is rejected on both paths. A cold
feature check selects eligible suppliers once for both profile fields,
separately from catalog visibility. The warm check skips both scans.
Neither Responses check evaluates native Messages features. A request
must explicitly allow conversion before the converted profile is read.
On a cold reservation the publishing source satisfies both existence
checks. The locked check reads its probe; the snapshot checks all 1,000
probes independently, with no reduction in the number of candidates.
Each account has an explicit slot policy. Reservation checks
generation blocks as a set. Only cold quotes repeat the full compatibility
and probe scan. Both SSE quotes check all 1,000 stream permissions again.
Both transports calculate one flat purchase bound per candidate and
share physical occupancy across the whole set. A quote checks the indexes
for pending manual checks and unfinished scheduled probes before testing
their leases. Only a live probe makes an otherwise free source busy.
The locked claim still checks live capacity and probes twice. Without
a matching policy the quote retains the independent capacity check.
With no cooling supplier the claim rechecks the selected source's latest
compatible inventory, probe and price. A cooling member can constrain the
price of another source, so that case still evaluates the full pool.
Neither path narrows the automatic account-only rule to the selected source.

Run `large_pool_sequential_admission` separately with `statement-metrics-tests`
to measure 100 further requests on the same model. The two initial requests
are excluded from the sample but included in billing and send assertions.
For comparison, run these filters individually with the same feature:

- `large_pool_uniform_models`: two warm-up passes over all ten models,
  then ten requests per model, alternating models on every request. After
  checking sends and receipts, the test fails if fewer than 95 of the 100
  measured active admissions finish within 250 ms. Repeat on an idle host.
- `large_pool_function_tools`: one warm-up pair, then 50 pairs of JSON
  requests. The client returns the observed function call and its result
  before the final answer. The synthetic peer checks the call ID and result.
- `large_pool_mixed_transport`: one JSON and one SSE warm-up, then
  80 SSE and 20 JSON requests on one model. The peer checks the requested
  transport and the client compares the full event stream. The test reports
  the combined sample and each transport separately.

Each control takes counter differences between requests and reports
nearest-rank P50/P95/P99 in microseconds, including retries within one
request. For the ten slowest admissions over 250 ms, `slow_sample` reports
all phases of the same request. Compare its one-based ordinal with
`supply_sample`: the observed cache publication for that model and
transport changed or was absent after the request. This observation is
not proof of a cache miss. `claims_with_send_to_accounts` maps each number
of confirmed, consumed permits to the number of physical accounts, including
idle accounts. It covers the 100 measured sends, not concurrent load.
`admission_and_accounting` adds each request's HTTP admission (including
queue waits), evidence capture and settlement before computing percentiles.
It excludes the supplier exchange, stream delivery and optional cache writes.
All four use the same synthetic usage and prices.

#### Reports and monthly windows

Use `--test request_selection -- --ignored --test-threads=1
filtered_exports_stay_pinned_while_live_purchases_settle` without extra
features to check reporting during traffic. A gate holds one synthetic
reply across report creation. New purchases settle while the reader checks
the saved page, CSV rows and JSON receipts. Only a fresh report may include
the newly completed requests. This tests the database projections, not a
browser download or the monthly history volume.

For a bounded 30-day query control use the [baseline command](#isolated-baseline)
with `usage_report_cases::monthly::monthly_window_after_restart_and_with_warm_buffers`.
Two workspaces have 43,200 and 720 synthetic unsent rows; the first also
has one funded purchase. The test drains the normal projection queue,
restarts only the disposable PostgreSQL cluster and compares fresh reports
with a repeated read of the same snapshot. A separate restart isolates
`EXPLAIN ANALYZE` of the live page branch. The OS page cache is not cleared.
These timings cover SQL calls, not browser rendering or a full month at
the target traffic rate. The injected rows are not a ledger-size estimate.

With the same feature, run `rolling_month_observes_one_funded_request`
alone to compare customer and owner reads during a hold and after settlement
over 43,200 projected rows. This measures database reads, not browser paint.
`--lib sizing::tests -- --nocapture` compares both bounds on the same
synthetic output sequence, including a price change. This is not a prediction
of customer savings or of the cost of refused traffic.

#### Storage growth and retention

For the storage comparison, use the [baseline command](#isolated-baseline) with
`statement_metrics::storage::compare_array_and_reference_storage_by_outcome`
instead of `statement_metrics::funded_json_baseline`. The PostgreSQL bin
directory must also include `pg_basebackup` and `pg_verifybackup`. One
disposable database runs 64 reservations per combination of paid/included
supply and completed/not-sent outcome, first on schema 131 and then after
upgrade. Each model has 16 sources. The test checks the wallet, purchase
costs and both generations of request references.

`total` is allocated relation growth including table indexes and TOAST.
`toast` includes TOAST indexes; `indexes` counts only the parent tables'
indexes. Growth can include new pages or reuse existing space. The before
and after sizes sum the files in each verified physical backup manifest,
not streamed WAL, compression, encryption or remote storage consumption.
These local copies are neither a financial archive nor an off-host recovery
test.

The same storage control exports and verifies a separate encrypted ledger
snapshot. It reports a full 512-operation page, the last one-operation page
and the index separately. Estimate full pages **per workspace** from closed
operations, not postings. Allow for a partial page and a growing index per
snapshot. A snapshot covers the workspace's closed history, not just changes
since the previous copy. This sample does not set an archive retention policy.

For reporting storage, run
`statement_metrics::storage::periods::retained_year_and_rolling_month_by_projection_shape`.
It takes row shapes from the ordinary projector, then measures allocated
partition growth in a rollback-only transaction. It fills 365 daily and 720
hourly slots for 64 synthetic workspaces with one model each. Half use a
single occupied five-minute bin per hour; half use all twelve. Scale usage by
occupied workspace/model buckets, wallet changes by occupied workspace
buckets only. The result includes indexes and TOAST, not a year of traffic,
vacuum overhead, WAL retention or backups. Cell contents are sizing samples,
not report history. Rerun with representative data before sizing a deployment.

### Server dispatch and fairness

For the installed server's dispatch policy, set `RELAY_TEST_PG_BIN` and run:

```sh
cargo test --release --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored --test-threads=1 server_dispatch_cases::
```

These tests use a persistent operating workspace in a disposable database,
customer keys and standalone `serve-text` processes. A non-local HTTPS origin
must reject local account registration and unapproved loopback destinations.
With server account supply the fixtures cover pinned TLS, rotation across two
accounts, a worker restart, JSON and SSE receipts, replay, a quota wait and
a disabled installation. They also verify that image generation and edits
charge once per result without a supplier purchase. The last hop is a synthetic supplier,
not a live subscription. Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --lib -- --ignored --test-threads=1 supply::publication_test`
for the separate owner publication, renewal and inventory checks.
The same binary on localhost checks supplier selection, replay and settlement
against counting fixtures. Add `--features caddy-tests` before `--test` with
`RELAY_TEST_CADDY` set to exercise the installer's HTTPS route. To test a
specific release, set `RELAY_HOSTED_TEST_BUNDLE` to its absolute directory;
both `migrate --workspace` and `serve-text` then use the packaged executable.
Unset it and run separately with `--features local-account-workspace` for a
positive localhost account control. None of these fixtures proves provider acceptance.

Run `--ignored --test-threads=1 --nocapture serve_small_workspaces_under_continuous_shared_supply_load`
to compare one, two and four worker processes on a single machine. The fixture
keeps one supplier streaming and twelve lanes competing for the other, checks
intermittent workspaces, and reconciles sends, attempts and settled receipts.
It also checks the number of HTTP admissions across workers and that the
sum of active time and the sum of queue waits match total admission time
within the histograms' microsecond precision. Like the mixed control, it
reports percentile bounds. With several workers it merges corresponding
buckets **before** computing ranks, so each request has the same weight.
Filter on `repeated_executor_loss_during_shared_supply_load` for a longer run
with three serving processes and a fourth lost after sending in each of eight
waves. The fixture varies supplier delays, replays the client operation and
terminal receipt, and checks every workspace balance and outstanding hold.
The reported times are not deployment capacity guarantees.

### Terminal evidence and recovery

Use `--ignored --test-threads=1 text_terminal_cases::` to exercise both
sides of the terminal commit on disposable PostgreSQL. One test kills its
own `serve-text` child while settlement waits on the wallet, after a separate
session has read the committed result. The restarted worker must close the
hold once without a second supplier send. If the database is down when the supplier
replies, the worker cannot confirm usage. The test keeps the original slot
busy until its 65-second cutoff, checks a second slot can serve new work,
and verifies the customer hold is released without replay or cancellation
of the still-unpriced supplier exposure.

#### Publication changes and in-flight requests

Filter on `model_publication_plan_cases` for the scheduling tests: deadline
races, saved holds, cancellation/replay, restart, maintenance, disabled offers
and emergency supersession. The fixtures advance their own temporary database,
not the production clock.
Two counting providers exercise whole-request purchase ranking, cap and capacity
changes between quote and permit, long cooldowns without replay, fixed customer
tariffs, stale and incompatible supply, key revocation and actual-supplier fencing.
The `supply_confirmation_race` filter checks selling edits against permit
acquisition, cap changes against in-flight purchase accounting, and both
orderings of a pause and a physical permit. It verifies the original tariff
through fallback and settlement, unchanged pricing inputs, blocked checks and
receipt replay.
The `model_suspension_cases` filter checks admission racing a confirmed
suspension, saved-tariff settlement and queued release, scoped delivery and
same-operation replay after restart. A full manual inbox does not block it.
The `customer_access_cases` filter checks closure against waiting admission
and dispatch, release of a queued hold, and exactly-once settlement of a sent
request and an accepted payment without affecting another workspace.
The `refund_and_real_inference` filter checks concurrent admission, the shared
wallet limit, journal rollback and restart recovery of a refund during maintenance
without consuming a simultaneous inference hold.
The SSE cases exercise independent qualification, unbuffered text, terminal
identity, replay, idle timeout, disconnect and recovery after a wallet lock.

### Installed Codex retry probe

For the installed Codex retry probe, set `ZENITH_CODEX_BIN` to the absolute
executable path alongside `RELAY_TEST_PG_BIN`:

```powershell
bun scripts/build/cargo.mjs test --locked --manifest-path hosted/server/Cargo.toml --features codex-tests --test request_selection installed_codex_hosted_retry_accounting -- --ignored --nocapture
```

The first case sends the client's original HTTP request. The other cases use a
test-only text adapter without adding operation IDs, and count provider sends,
holds and debits across refusals, broken streams and lost final replies. The
no-retry SSE case checks the client setting, not server-side deduplication.

### Device observations

The `device_observation_cases::metrics` scenario exercises the Desktop pool
snapshot and speed from paced SSE, including scope, retention and unchanged receipts.
The partial/waiver case waits for the original deadlines (about 65 seconds).

### Report snapshots and owner corrections

The `usage_report_cases` filter isolates UTC boundaries, tenant scoping, report
limits and a late credit between pages. The [customer journey](../web/tests/integration/usage-report-flow.mjs)
checks chart-to-receipt navigation, filters and the exact CSV before and after
a posted correction. A saved report must not change underneath the reader.

The `owner_overview_cases` filter checks rolling and All time bounds, cross-workspace
aggregation, unknown token totals and late counts before a charge correction posts.
The `owner_usage_cases` filter checks exact boundaries, tied-date pagination,
error membership and expired/customer session denial. The [owner journey](../web/tests/integration/owner-usage-flow.mjs)
verifies navigation, lookup and the corrected receipt in the UI. It checks
`late_usage` and `credit_posted` on the API timeline, not in the dialog.

### Diagnostics and operations recovery

The `request_diagnostic_cases` filter covers binding, deduplication, retention,
capacity and separate owner/customer views. The SSE tests verify observations and
the unchanged terminal evidence, journal and send count when the diagnostic write
fails. The funded browser also checks owner diagnostic filters, customer support
copy and the same receipt correction independent of diagnostic history.

Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test operations_recovery -- --ignored`
for operation writer isolation, missing and stale observations, sink failure,
grouping and expiry. The [owner operations fixture](../web/tests/integration/owner-operations-flow.mjs)
uses the browser session to check failure and recovery events through the
[operations API](OPERATIONS.md#owner-operations). There is no Operations tab.

Use the `diagnostic_capture_cases` filter on `--test request_selection` for
capture authority/fences, mutation-free preparation, completed-request rejection,
duplicate and concurrent limits, expiry, audit recovery, web-session reset and
a stream completing with the collector denied. The [capture fixture](../web/tests/integration/diagnostic-capture-flow.mjs)
checks confirmation, replay denial, recorded milestones and stop through
the owner API. Capture must not cause another send or charge.

### Isolated restore

The `restore_cases` filter on `--test request_selection` needs `pg_basebackup`
and `pg_verifybackup`. Both cases stop the original before starting the copy
on a second loopback port. They replay customer closure from independent
evidence, check the separately held vault key and preserve pending holds and
receipts. Neither a dispatch nor a refund may be repeated after restart.

- `physical_restore_fences_missing_claims_and_keeps_obligations` stops at the
  base backup. It still references a source removed **after** the backup.
  The fence prevents serving that stale copy; it cannot infer a later deletion.
- `missing_wal_blocks_restore_until_source_removal_is_replayed` also needs
  `basic_archive`. Recovery to a named point after deletion must fail without
  its WAL segment. After delivery the fixture waits for PostgreSQL to accept
  SQL and verifies promotion at the exact replay position before connecting
  Relay. Neither the old provider key nor its proxy is usable, even with the
  older encrypted files present.

These local drills do not prove off-host delivery, a safe reopening time or
the maximum recoverable interval. Keep ingress closed until later changes have
been reconciled against evidence independent of the restored installation.

### Named-point recovery tests

With the same PostgreSQL tools and its `basic_archive` module:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml --test backup_recovery \
  archived_wal_restores_the_vault -- --ignored --nocapture
```

On Linux, use a non-root account, OpenSSL 3 on `PATH` and the absolute paths to
pgBackRest, MinIO and its client (`mc` or `mcli`). The
[Hosted CI job](../../.github/workflows/build.yml) provisions these and runs
the drill with PostgreSQL 16:

```sh
export RELAY_TEST_PGBACKREST=/usr/bin/pgbackrest
export RELAY_TEST_MINIO=/path/to/minio
export RELAY_TEST_MINIO_CLIENT=/path/to/mc
cargo test --locked --manifest-path hosted/server/Cargo.toml --test backup_recovery \
  pgbackrest_tls_s3 -- --ignored --nocapture
```

Both tests replay WAL to the exact named point in a separate fenced database
without the original data, vault or staged snapshot. They rebuild the vault
from PostgreSQL and verify the exact frames, including a proxy shared by two
sources. They reject the wrong key or a missing file; later rotations and
revocations are outside the replay point. The S3 test creates its
own loopback TLS repository with generated credentials. It verifies backup and
WAL evidence, stops the repository to check the pending archive queue, then
verifies delivery again. The monitor and restore use a read-only S3 identity.
The same suite checks atomic vault seeding and retry on the release schema.
Printed timings are not deployed RPO/RTO.

### Web and outbound fixtures

With the web build and Chromium, run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --test desktop_source_copy -- --ignored`.
The tests cover source-copy approval over HTTPS, atomic vault writes, restart recovery,
shared proxy reuse and independent revocation, and qualification through the copied
authenticated proxy. A rejected proxy produces no direct traffic.

With PostgreSQL and Bun available, run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --lib -- --include-ignored`.
The outbound fixtures verify TLS and redirect handling, that a connection error
does not replace the pinned client, and that a saved check rejects a changed or
missing pin after restart. They make no external calls.
