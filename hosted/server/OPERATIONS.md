# Hosted operations and access

[Installation](README.md#choose-an-installation) · [Operator shortcuts](README.md#operator-shortcuts) · [Architecture](../../docs/architecture/README.md#hosted-text-request)

For the restricted installation. See [worker setup](README.md#add-a-remote-worker), [supply](SUPPLY.md), [request execution](EXECUTION.md) and [recovery tests](VERIFICATION.md#named-point-recovery-tests).

[Runtime probes](#runtime-probes) ·
[Off-host outage alerts](#off-host-outage-alerts) ·
[Private worker alerts](#private-worker-alerts) ·
[Owner sign-in and recovery](#owner-sign-in-and-recovery) ·
[Upgrade and disaster recovery](#upgrade-and-disaster-recovery) ·
[Owner controls](#owner-controls) ·
[Owner Usage](#owner-usage) ·
[Customer access](#customer-access)

## Runtime probes

Check each running worker at its own loopback HTTP address, not through Caddy:

| Probe | A `200` means |
| --- | --- |
| `GET /health/live` | The listener responds. No database, vault or network check. |
| `GET /health/ready` | The worker can read a compatible, writable PostgreSQL installation that is not restore-fenced. Text checks both its inference and vault connections; transfers check the vault connection. Both also verify the existing vault binding and encrypted marker. |

Readiness returns `503` on failure, after a one-second deadline, or if another
readiness or metrics check holds the listener's probe slot. Both probes return
an empty, non-cacheable response.
They do not change state, load supplier credentials or contact providers.
Keep these paths out of public and custom-site edge routing.

Use liveness for process supervision and readiness for dependency alerts.
Regular maintenance, an empty pool or a supplier outage need not fail either
probe. Neither endpoint qualifies a route or permits a change of service mode.
If PostgreSQL goes offline, a running `serve-text` worker stays live, reports
unready and retries reconciliation until connections recover. An incompatible
installation or active restore fence still stops the worker.

Readiness, guarded reads and physical claims check the live migration history
in the same SQL statement as the operation. The binary sends the expected row
count and a SHA-384 fingerprint of the ordered version/checksum pairs. Missing,
extra, failed or malformed entries fail the check. No database verdict is
cached. [Upgrade checks](#check-an-upgrade) still compare each migration
individually to identify a compatible prefix and list pending versions.

For end-to-end inference, run the [HTTPS/SSE fixture](VERIFICATION.md#verify) separately against
disposable PostgreSQL and a counting loopback provider; it checks output and
settlement without a real merchant or provider.

## Off-host outage alerts

Copy `prometheus.yml`, `blackbox.yml`, `alerts.yml` and `alertmanager.yml` from
the bundle's `deploy/monitoring/` to a private directory on a separate monitor
host. Use the checked versions: Prometheus 3.13.5, Blackbox Exporter 0.29.1
and Alertmanager 0.35.0.

1. Replace both `https://relay.example.invalid` targets in `prometheus.yml` with
   the installation's public HTTPS origin. Use the exact URLs without redirects,
   authentication, query parameters or fragments. Keep the `site` and `control`
   labels and set a distinct, non-secret `relay_monitor` label per installation.
2. In the same directory, give Alertmanager access to two private files: the
   exact HTTPS operator webhook URL in `receiver-url` and its bearer token in
   `receiver-token`. Use a receiver that accepts Alertmanager JSON, returns an
   empty `2xx` for accepted delivery and an empty `5xx` for a temporary failure.
   Deduplicate incident retries using alert identity and status. Treat each
   `firing` `RelayHostedMonitorHeartbeat` as a renewal, not an incident. The
   receiver should report monitoring loss after three minutes without one for
   that `relay_monitor` label. Keep the URL and token out of source and logs.
3. From that directory, check the configuration, then run each process under
   a non-root supervisor with private state directories and bounded log rotation:

   ```sh
   blackbox_exporter --config.file=blackbox.yml --config.check
   promtool check config prometheus.yml
   amtool check-config alertmanager.yml

   # Run separately:
   blackbox_exporter --config.file=blackbox.yml --web.listen-address=127.0.0.1:9115 \
     --history.limit=0 --log.level=warn --log.prober=error
   alertmanager --config.file=alertmanager.yml --web.listen-address=127.0.0.1:9093 \
     --cluster.listen-address= --storage.path=alert-state --log.level=error
   prometheus --config.file=prometheus.yml --web.listen-address=127.0.0.1:9090 \
     --storage.tsdb.path=prom-data --log.level=warn
   ```

Keep these listeners private. Restrict outbound HTTPS from the exporter to the
two configured targets and from Alertmanager to the approved receiver. Use
verified TLS; never disable certificate checks. Do not proxy `/probe`, private
Relay health paths or the monitoring UIs to the public Internet.

The monitor checks `/` for HTML and `/api/hosted/v1/public/config` for Relay JSON
over HTTPS every 15 seconds. It keeps only status, timing, certificate expiry
and probe success samples with fixed component labels. A check is unverified
if it fails, disappears or has no successful sample newer than 45 seconds.
After two minutes unverified, Alertmanager sends an incident notification;
the same group sends `resolved` when verified checks return. These checks
do not validate sign-in, payments or inference. Alertmanager sends the independent
monitor heartbeat about once per minute, even when the edge is unreachable.

- **Respond:** Check the monitor's `up{job="relay_hosted_edge"}` and
  `probe_success{job="relay_hosted_edge"}` separately. Failed scrape: inspect
  exporter and monitor connectivity. Site failure: check DNS, TLS, edge and
  web assets. Control failure with the site up: check the edge route and
  [private liveness and readiness](#runtime-probes) from the Relay host.
- **Recover:** Verify fresh successful observations from the monitor host and
  receipt of the `resolved` message. An acknowledgement or missing samples are
  not recovery. An Alertmanager expiry after Prometheus stops is not recovery
  either; confirm fresh data before closing the incident.
- **Qualify delivery:** In staging, interrupt the site/API edge and restore it.
  Confirm both messages reach the actual on-call destination. Verify that
  the receiver detects missing heartbeats when the monitor or delivery path
  is stopped, and recovers after delivery resumes.

## Private worker alerts

`GET /metrics` on each worker's loopback listener uses the same readiness check
as `/health/ready`. It needs a loopback Host header and no session or API key.
A busy probe slot returns `503`.
Keep `/metrics` and the health paths off any public edge or custom site.

| Sample | Meaning |
| --- | --- |
| `relay_hosted_storage_ready` | `1` if the configured PostgreSQL and, where applicable, vault checks pass; `0` otherwise. Inspect `up{job="relay_hosted_workers"}` and `/health/live` separately. |
| `relay_hosted_job_state` | Saved state of the five observed cleanup tasks on control or the request reconciler on text. The `state` label is `succeeded`, `failed`, `stale` or `unobserved`. |
| `relay_hosted_settlement_overdue` | Text only. `stage="hold"` checks open holds at least 20 seconds past their close or unclaimed hold deadline. `stage="terminal"` checks unapplied terminal evidence at least 20 seconds old. `1` means at least one match; `0` means none. |
| `relay_hosted_recovery_outstanding`, `relay_hosted_recovery_blocked`, `relay_hosted_recovery_quarantined` | Installation-wide due requests, the subset waiting for a lease, retry or wallet headroom, and requests with at least five consecutive failures. Read one replica, not a sum. |
| `relay_hosted_recovery_oldest_seconds` | Age of the oldest outstanding deadline, observation or unpaid credit. Zero for an empty queue. |
| `relay_hosted_recovery_processed_total`, `relay_hosted_recovery_retries_total` | Per-process applied recovery attempts (including partial evidence) and scheduled retries. Use `sum(rate(relay_hosted_recovery_processed_total[5m]))` for throughput, not the customer request rate. |
| `relay_hosted_websocket_connections`, `relay_hosted_websocket_connection_limit` | Occupied connection slots and the worker's ceiling. |
| `relay_hosted_websocket_upgrade_busy_total` | Upgrades refused with `429` by the worker's connection or upgrade-auth budget. |
| `relay_hosted_websocket_bridge_history_bytes`, `relay_hosted_websocket_bridge_history_limit_bytes` | Retained SSE-bridge input bytes and the current process budget. A decrease blocks new checkpoints rather than evicting other sockets' history. |
| `relay_hosted_text_requests_active`, `relay_hosted_text_request_limit` | All admitted requests (working + waiting) and the adaptive **working** limit. Lowering the limit does not revoke existing work. |
| `relay_hosted_text_working`, `relay_hosted_text_waiting`, `relay_hosted_text_queue_credit` | Work using the process window, parked turns and the extra admission allowance for parked turns. None measures provider concurrency. |
| `relay_hosted_text_queue_limit`, `relay_hosted_text_queue_limit_bytes` | Current process limits for pending reservations and registered waiters, in entries and bytes. |
| `relay_hosted_text_workspace_limit`, `relay_hosted_text_auth_limit`, `relay_hosted_text_image_limit`, `relay_hosted_text_count_limit` | Current local ceilings, not a guarantee that the database or supplier will grant a send. |
| `relay_hosted_text_auth_pending` | Turn key checks awaiting a slot or a database result. Not yet admitted or counted against the rolling rate. |
| `relay_hosted_text_refused_total{reason}` | Reasons: `auth`, `workspace`, `worker`, `pressure`, `holds`, `queue`, `queue_bytes`, `workspace_bytes`, `registration`, `deadline`, `database`, `quote`, `rate`, `forecast`, `images`, `counting`. Appears after the first refusal. Not every failure is an HTTP 429. |
| `relay_hosted_text_workspace_busy_quotes_total`, `relay_hosted_text_source_busy_quotes_total`, `relay_hosted_text_proxy_busy_claims_total` | Quotes blocked by workspace or all remaining sources, and claims blocked by shared proxy or destination capacity. These count waits, not failed generations. |
| `relay_hosted_disk_used_percent` | Highest whole percent of unavailable blocks on the Linux or Windows text worker's monitored filesystems, including reserved space. Omitted when not measured. |
| `relay_hosted_text_optional_writes_paused` | `1` while the worker suspends optional diagnostic and capture writes. Includes low free space and missing or stale required measurements. |
| `relay_hosted_text_optional_incomplete_total{reason}` | Worker-local events skipped while `paused`, rejected by a full or closed `queue`, or `unconfirmed` after a negative result, error or timeout. A timeout does not prove the write failed. Excludes idle capture polls, terminal evidence and accounting. |
| `relay_hosted_text_routing_seconds` | Per-worker histogram. `http_admission` measures HTTP text handler entry to a confirmed dispatch claim; `http_admission_active` subtracts that request's own queue waits. `feature_check` measures the optional HTTP capability query. `reservation` measures the attempt to reserve funds before dispatch, including refusals. `queue` sums parked and initial waits; `dispatch` measures registration through confirmed claim, including waits. `quote`, `selection` and `claim` count individual attempts, including unsuccessful ones. `reservation_checkout`, `quote_checkout` and `claim_checkout` measure the part of each stage spent acquiring a PostgreSQL connection, including pool checks. The installation check gates the claim in the same SQL statement. `quote_decode` measures decoding the returned row. `selection_wait` and `selection_locked` separate waiting for the scheduler from work inside its lock. `first_output` measures confirmed claim to verified first output for completed streams without an earlier read pause. Do not add stages together. |
| `relay_hosted_text_deferred_quotes_total`, `relay_hosted_text_preceded_quotes_total`, `relay_hosted_text_busy_claims_total` | Heartbeat-only rechecks, rechecks yielding the sole free source to an earlier waiter and busy results at the final database check. |
| `relay_hosted_text_local_selection_misses_total`, `relay_hosted_text_unstarted_lease_wakeups_total` | Local selections with no eligible candidate despite ready routes, and early rechecks triggered by returning an unclaimed local lease. Neither grants a database permit. |
| `relay_hosted_text_local_selection_yields_total` | Quotes that yielded to higher-ranked local attempts on the same set of ready resources. |
| `relay_hosted_text_sse_setup_interruptions_total` | Responses SSE streams interrupted with only a validated setup prefix. Setup frames still reach clients promptly. Neither HTTP 200 nor absence of output proves non-execution; reconcile the original claim without replay. |
| `relay_hosted_text_affinity_eligible_total`, `relay_hosted_text_affinity_retained_total` | Confirmed dispatches with a matching preferred route in the quote, and those retaining it. Neither proves a cache hit. |
| `relay_hosted_text_affinity_skipped_total` | Optional preference writes skipped after settlement, including stale or contended updates. |
| `relay_hosted_text_work_comparisons_total`, `relay_hosted_text_work_choice_changed_total` | Sampled Automatic selections compared with the same snapshot without duration estimates, and how often the choice differed. No second dispatch. |
| `relay_hosted_text_measured_cache_hits_total`, `relay_hosted_text_measured_cache_misses_total` | Positive and explicitly zero reads for settled completions with measured input and output. Omitted reads do not count as misses. |
| `relay_hosted_text_measured_input_tokens_total`, `relay_hosted_text_measured_cache_read_tokens_total` | Input and cached tokens for that same sample. Divide summed read increases by summed input increases for the token-weighted fraction. |
| `relay_hosted_text_rate_header_samples_total`, `relay_hosted_text_rate_header_zero_total` | Direct API JSON replies and accepted HTTP streams with a valid rate header pair, and the subset reporting at least one zero. Counts responses, not tokens, accounts, or confirmed exhaustion. |
| `relay_hosted_text_rate_header_5h_total`, `relay_hosted_text_rate_header_7d_total` | Responses reporting each Claude usage window. Presence only, not utilization or remaining capacity. |

Routing samples start after the first quote, reset with the worker and contain
no model, source, key, request or workspace labels. They are not billing records.

If readiness fails or the read-only projection cannot be read in 250 ms, job
and settlement samples are omitted. A scrape never closes a hold, invokes a
provider or emits request identifiers. Late credits, merchant reconciliation,
provider refresh and backups need separate checks.

Copy `worker-alerts.yml` and `worker-scrapes.yml` alongside the monitor config.
Scrape on the Relay host or over a trusted private bridge limited to `/metrics`;
do not forward the worker's other routes. Keep the independent HTTPS monitor
off-host. To enable private checks in a monitor configuration:

```yaml
rule_files: [alerts.yml, worker-alerts.yml]
scrape_config_files: [worker-scrapes.yml]
```

Set the actual private ports in `worker-scrapes.yml`. If text or transfers are
intentionally not deployed, remove that target **and** its `worker_expected`
entry in `worker-alerts.yml`. Keep the expectation during failures. Check the
config with `promtool check config prometheus.yml` before starting the monitor.
The private scrape keeps disk pressure, admission and refusal metrics but
filters out routing histograms. Allow for the **full** response body before
filtering, including the histograms emitted after the first quote.

For installer-managed blue/green, use `rolling-worker-scrapes.yml` **instead
of** `worker-scrapes.yml`. It scrapes only control and transfers through
the currently selected route on `127.0.0.1:1450`. Remove the `text`
`worker_expected` rule for the default installer, which has no text worker.
With Compose, scrape from a private monitoring process sharing `ingress`'s
network namespace; the installer does not publish port `1450`.

- **Disk pressure:** This rule fires immediately at 70%. Check space on the
  vault and each watched mount, WAL delivery and retention jobs. Extend storage
  or reclaim verified disposable data. Do not delete ledger or live WAL files.
- **Runtime unverified:** Check `/health/live` then `/health/ready`. A responding
  listener with failed readiness points to its DB connection, schema, restore
  fence or vault; check those before restarting.
- **Jobs unverified:** Inspect the task/state labels, [owner operations](#owner-operations)
  and worker logs. A fresh successful pass clears this alert, not the settlement
  alert.
- **Settlement overdue or unverified:** Check the two stages and investigate the
  original requests in owner Usage. Restore the worker or its storage; do not
  resend the customer request or edit its journal. Confirm new samples with
  both stages `0` after reconciliation.

The unverified rules page after two minutes without verified data. Scrapes 45 seconds old
or older are not evidence of recovery. Test delivery and recovery separately for
a missing worker, unavailable storage and overdue settlement.

## Owner sign-in and recovery

### Manage owner passkeys

From the first signed-in Overview, follow **Owner security** to **Profile**.
Within five minutes of signing in with a passkey, select **Add passkey**.
Create the backup on another device or security key and verify the new key.
The enrollment expires after three minutes. Any of the up to eight active
keys can sign in as the same owner.

To revoke a key in **Profile**, sign in with a different active passkey.
The server keeps at least one active key and ends sessions that used the revoked key.
The list shows labels, creation time and which key signed in; it does not
return stored verifiers. The database records each committed add or revoke
in `relay_hosted.owner_passkey_changes`.

### Owner profile

Open **Profile → Account & security** for the owner's name, sign-in methods,
passkeys and authenticator. **Customer cabinet** opens the owner's linked customer
profile in another tab. Its display name is shared with the admin profile, but
customer balances, permissions and browser sessions are separate. Opening the
cabinet does not replace another customer's active sign-in or skip customer 2FA.

Enable the installation's [customer sign-in methods](#restricted-customer-sign-in)
to offer Google, Telegram or email in **Profile → Sign-in methods**. After
recent owner verification, confirm the provider account in the same browser.
Connecting a method here and enabling owner 2FA lets that method start owner
sign-in; a fresh authenticator code is still required. A method connected only
in the customer cabinet does not grant owner access. Unlinking in the admin
profile ends owner sessions for that method, not customer sessions.

**Active sessions** shows Relay or the browser name, operating system, cabinet
and last activity. The client label is not used for authentication.
The current sessions cannot be ended from this list. By default the
location is unknown. Set `ZENITH_RELAY_HOSTED_TRUST_SESSION_GEO=1` only if the
origin is reachable exclusively through trusted ingress that strips incoming
`CF-IPCountry`, `CF-IPCity` and `CF-Region` headers and sets its own. Relay stores
the labels, not an IP address or the raw User-Agent.

### Trusted Desktop for provider credentials

Migration `0136_desktop_authorization.sql` starts unclaimed installations in
strict mode. Already claimed installations retain compatibility. Apply both
the runtime and vault role grants with the migration. Keep the owner login
and recovery methods available; a management pairing is not a trusted app.

Open the exact HTTPS server in Windows Relay, sign in as the owner, and use
**Connections → Trusted apps** to register this installation. Confirm the
action as owner. On an upgraded server with an account workspace, complete
a provider sign-in through this installation before enabling strict mode.
Check the other required workflows as well. Activation cancels
old browser approvals. Revoking the last app does not restore browser access;
register another installation instead. Without a supported trusted app,
ordinary owner management remains available but protected actions do not.
See [Desktop Hosted scope](../../docs/architecture/HOSTED_TARGET.md#desktop-hosted-scope).

### Existing separate owner sign-in registrations

Use separate owner client registrations and the installation's HTTPS
`public_origin`. Register the exact callback(s) for the enabled provider(s):

| Config table (`client_id`) | Callback path | Client secret file setting |
| --- | --- | --- |
| `[owner_oidc.google]` | `/api/hosted/v1/auth/admin/google/callback` | `ZENITH_RELAY_HOSTED_OWNER_GOOGLE_SECRET_FILE` |
| `[owner_oidc.telegram]` | `/api/hosted/v1/auth/admin/telegram/callback` | `ZENITH_RELAY_HOSTED_OWNER_TELEGRAM_SECRET_FILE` |

Give `serve` the configured client secret files and a dedicated cryptographically
random **32-byte binary** `ZENITH_RELAY_HOSTED_OWNER_OIDC_KEY_FILE`. Use absolute
paths outside the website, protected with Unix `0600` or a private Windows ACL.
Restore the same key file with the database. If the key or client registration
changes, unlink the unavailable method and link the new registration explicitly.

Existing links from these registrations remain available at `/admin/login` with
[authenticator 2FA](#require-an-authenticator-code). Remove them under
**Profile → Passkeys**. New links use the shared profile workflow above.

The [local browser journey](src/auth/federation/tests.rs) uses synthetic
provider identities. Verify each enabled registration against the deployed TLS
edge with an operator test identity before enabling it for routine use. Keep
authorization callback queries out of edge access logs.

### Require an authenticator code

Give `serve` a separate cryptographically random **32-byte binary** key file via
`ZENITH_RELAY_HOSTED_OWNER_TOTP_KEY_FILE`. Use an absolute path and protect the
file with Unix `0600` permissions or a private Windows ACL. Keep this key
separate from database backups and other Relay keys. Restore the same key with
the database; removing the setting or using a different key does not allow
passkey-only sign-in for an enrolled owner.

Within five minutes of signing in with a passkey, open **Profile → Two-factor
authentication → Set up**. Scan the QR or enter the key in your app, then
continue and save with a fresh code.
On subsequent sign-ins, enter an unused code after the first proof. If the code
was just used, wait for the app to show a new one.
**Replace app** needs a code from both apps; **Turn off 2FA** needs a code from
the current app. Each change ends owner browser sessions and pending sign-ins.

### Recover owner access

If all owner passkeys, the enrolled app or its storage key are lost, recover
against the same installation and RP.
With the migrator credential, record the installation UUID (`SELECT id FROM
relay_hosted.installations WHERE singleton`) and grant a dedicated `relay_recovery`
login just the [recovery grants](owner-recovery-grants.sql):

```sh
psql -v ON_ERROR_STOP=1 -v recovery_role=relay_recovery -f hosted/server/owner-recovery-grants.sql
```

Keep this credential offline when not recovering. Stop the regular web listener
and restrict access to the temporary listener to the operator at the configured
origin. Select the recovery credential and a new operation UUID:

```sh
zenith-relay-hosted recover-owner --installation INSTALLATION_UUID --operation OPERATION_UUID --web-dist PATH_TO_DIST --code-dir PRIVATE_DIR
```

Open `/setup/recovery`, enter the one-use code from the local file and create and
verify the replacement within three minutes. Only a verified replacement changes
the database. The commit keeps the same owner, revokes previous passkeys and
sessions, clears the authenticator and linked sign-in methods, invalidates paired
Desktop grants, and appends a recovery receipt.
It does not change customer authority, wallet history or the service mode.

If the confirmation was lost, repeat the command with the **same** operation UUID
to check whether the recovery committed. A committed operation issues no new
code. The migration owner can inspect `relay_hosted.owner_recoveries` by operation.
If the storage key was lost, configure a new one or unset its setting.
After the recovery listener stops, restart `serve` and sign in with the
replacement. Re-enroll the authenticator and [sign in again from Desktop](SUPPLY.md#desktop-sign-in-and-paired-devices)
if needed. This does not renew revoked device grants.
Normal `serve` has no recovery endpoint.
A [fenced restore](#fence-an-isolated-restore) cannot use this procedure to reopen.

## Upgrade and disaster recovery

### Check an upgrade

Use [rolling update](README.md#update-or-roll-back) for an exact schema and compatible
install layout. This procedure applies to databases on the
[release baseline](README.md#database-baseline) with pending migrations.

With the **candidate** binary, the current configuration and the runtime database
credential, run `zenith-relay-hosted upgrade-check` before scheduling downtime.
It reads one database snapshot and prints the installed version, target version
and ordered pending migrations. It rejects a different origin, gaps or failed
entries, checksum changes and a database ahead of the binary. It does not run
migrations, reset sessions or change the service mode.

A compatible history is only a preflight result. Rehearse the same release pair
and grants on a disposable installation before upgrading a live one:

1. Verify the candidate [bundle](README.md#build-a-deployment-bundle) and keep the old
   server, site and configuration available. Check the target installation and
   save the candidate's preflight result.
2. Enter [maintenance](#service-readiness-and-maintenance). Drain accepted
   work while callbacks and reconciliation still run. Use a deadline based on
   the installation's request limits. If the drain cannot be verified, stop
   the upgrade; investigate unresolved sends and money movements rather than
   retrying them. Stop ingress and all Relay workers, preserving pending
   callbacks for redelivery. Record a verified [compatible recovery set](#back-up-the-installation)
   before modifying the schema.

   A never-opened installation already denies admission. If its mode is still
   `setup`, verify **no** earlier qualification, customer requests, payment
   intents, ledger entries or pending transfers. If any exist, use the normal
   maintenance procedure. Otherwise fence the site's public routes (allow only
   the updater's read-only probe), stop both slots, recheck the same facts and
   take the recovery set. Do not change the mode or grant access to run an upgrade.
3. Select the migration owner's credential and run the candidate's `migrate`
   once. Use `migrate --workspace` to initialize a new or never-opened
   installation as an operating workspace. This keeps the owner and saved
   connections. An earlier reviewed scope requires an explicit migration plan.
   Reapply the matching grants for each installed role as the migrator
   with `ON_ERROR_STOP=1`. On an error or lost acknowledgement, keep ingress
   closed and rerun `upgrade-check` against the same database before deciding
   what to run next. Never edit migration checksums or discard pending work
   to make the upgrade pass.
4. Require no pending migrations. Start the matching site and services
   privately with their runtime credentials. For installer-managed slots, keep
   public ingress closed but permit the updater's trusted HTTPS probe to the
   existing Caddy, then run the matching package's `--update` command.
   Check [readiness](#runtime-probes),
   the admin and customer boundaries, and the pending journal/holds before
   restoring ingress. In the rehearsal, complete a synthetic request and
   receipt using the upgraded services. Reopening on the live installation
   requires the applicable approval; liveness alone is not approval.

Only switch back to the old bundle if its own `upgrade-check` reports an exact
schema match, and the old configuration, grants and site have been verified.
If a new migration has committed and the old binary rejects it, roll forward
with a compatible repair. Do not replace the live database with a pre-upgrade
backup as a binary rollback; a database restore follows the
[isolated recovery procedure](#fence-an-isolated-restore).

### Back up the installation

Keep encrypted backups off-host. Use [pgBackRest](https://pgbackrest.org/user-guide.html)
with `deploy/backup/pgbackrest.conf` and `postgresql-archive.conf` from the
bundle. Configure a private stanza for the sole PostgreSQL primary, an
installation-specific S3 prefix and verified TLS. Keep storage credentials
and the repository passphrase in protected storage outside the bundle and
PostgreSQL data directory. The archiver and backup job must be able to read the
private configuration as the PostgreSQL OS user.

After configuring archiving on the primary, run `stanza-create`, `check` and
`backup --type=full` as that user with
`pgbackrest --config=/etc/relay-hosted/pgbackrest.conf --stanza=relay-hosted`.
After verifying the first full backup, install `relay-hosted-backup.service`
and `relay-hosted-backup.timer` from `deploy/systemd` on the **primary only**.
Review the OS user, PostgreSQL paths and stanza first. Enable the timer separately
with `systemctl daemon-reload` and `systemctl enable --now relay-hosted-backup.timer`.
It runs as `postgres` at 02:00 UTC plus up to ten minutes of jitter, full on
Sunday and differential otherwise. Missed runs coalesce into one on startup;
check the last full after downtime. This timer is independent of Relay restarts.
Do not enable it on a recovery copy. It does not capture account files.

Retain the base and WAL chain for each advertised restore point.
Align repository expiration, object versions
and vault/config expiry with the retention policy. Set up
[backup delivery alerts](#backup-delivery-alerts) and disk alerts.
The template's 240-second WAL switch interval is not a delivery guarantee.

Relay stores each authenticated vault frame in PostgreSQL in the same
transaction as its binding or slot. Base backups and archived WAL cover
credential writes, rotations and removals at the same recovery point as the
database. No separate vault snapshot is required for points after initialization
or successful seeding. Retiring a generation removes its frame from the current
database after its last reference; older backups and WAL can still recover it
until those objects, including retained object versions, expire.

To capture one compatible recovery point:

1. From `/admin/service`, enter [maintenance](#service-readiness-and-maintenance).
   Drain accepted work, preserve pending deliveries, and stop Relay workers
   and operator changes to the vault and configuration through the restore point.
   Keep PostgreSQL and the archiver running. Identify a completed base backup
   on the source timeline that precedes the point. If a vault needed seeding,
   capture the point only after a successful seed.
2. On the **same** primary, create a unique named point with the DB operator
   credential and switch WAL. For a bound account workspace, use the
   [account checkpoint](#pair-a-server-account-inventory-with-wal) **instead**
   of this SQL; do not create a second point:

   ```sql
   SELECT lsn, pg_walfile_name(lsn) AS wal_segment
   FROM pg_create_restore_point('relay-UNIQUE_UUID') AS lsn;
   SELECT pg_switch_wal();
   ```

   Record the point name, time, LSN and numeric source timeline. Check the returned
   segment through a read from the off-host repository (`archive-get` with
   `--repo=1`, the exact segment and a new private destination). A successful
   `check`, local WAL file or later archive timestamp alone is not proof of
   delivery of that segment or the preceding chain.
3. Store compatible configuration as part of the encrypted off-host recovery
   set. Bind digests and off-host object versions to the
   installation ID, release/checksums, schema, database backup label, WAL
   point and tool versions in the private recovery inventory. Keep recoverable
   copies of the vault key, repository passphrase and other needed keys in
   independent custody, not in the set. Verify retrieval and digests
   independently before counting delivery. Keep prior verified copies until
   replacements qualify.

Run the [isolated restore](#fence-an-isolated-restore) to prove the set. Do not
claim an RPO or RTO until the deployed drill measures the recoverable point
and elapsed time for the whole installation.

#### Pair a server account inventory with WAL

The API vault recovery frames do **not** contain the control process's
`accounts.zhv`. For a configured, bound account workspace, stop control and
text processes in maintenance, keep WAL archiving on and freeze configuration
and key changes. Use the control host's original configuration and private
account and link directories. Run this offline as a backup operator with
permission to read and lock the installation and service rows, read account
edit receipts and call `pg_control_system`, `pg_create_restore_point` and
`pg_switch_wal`. Do not add those privileges to service roles.

```sh
zenith-relay-hosted backup-accounts --installation INSTALLATION_UUID --backup-dir NEW_PRIVATE_DIR
```

The command locks the workspace and checks the bound inventory, edit receipt,
private channel and maintenance state. It stages the original encrypted
inventory (including transfers and pending edits) and a sealed `point.zhv`
containing the file digest, optional pool usage totals and recovery metadata.
It returns `point`, `lsn`, `wal_segment` and the database's `captured_at`
(Unix seconds). Use **`relay-<point>`** as the
restore target name and verify remote delivery as above. A failed command,
partial directory or WAL switch is not delivery evidence. Retry in a new
directory.

For periodic captures while control is running, use the same command with
`--online` after the directory. Schedule it on the primary at least every
five minutes with a new private destination each time. Serialize jobs and
freeze changes to the configuration and key files. The backup operator needs
permission to take a `SHARE` lock on `relay_hosted.account_edits`. The command
does not open a second runtime or take the workspace writer lock. It checks
the edit journal under a non-waiting database lock and compares the encrypted
inventory, usage summary and channel identity across the WAL point. A busy
journal or changed revision means retry the entire capture in a new directory.
The default command still requires exclusive access and maintenance.

For regular delivery, `--publish` replaces `--online`. It performs the online
capture, waits up to two minutes for the primary's archiver, then uses the
[read-only backup monitor](#backup-delivery-alerts) repository settings and
checks. The backup operator needs the monitor's DB reads in addition to the
capture permissions. The output directory must be on a private off-host mount.

```sh
zenith-relay-hosted backup-accounts --installation INSTALLATION_UUID \
  --backup-dir /mnt/relay-account-checkpoints/INSTALLATION_UUID/NEW_ID \
  --publish --pgbackrest /usr/bin/pgbackrest \
  --repo-config /etc/relay-hosted/account-backup/reader.conf --stanza relay-hosted --repo 1 \
  --receipt-dir /mnt/relay-account-receipts/INSTALLATION_UUID
```

The command requires a completed base strictly before the point, reads its
manifest, checks the segment sequence and reads the **exact** named-point
segment, not just the archive tail. An unverified chain stops publication.
It reads the encrypted inventory back before writing the sealed index last,
then opens and checks the index. The receipt and index include `backup_label`.
Use only ASCII letters, digits, `-` and `_` for the final directory name.
`--receipt-dir` points to an existing private directory on a separate trusted
channel. Instead of printing the receipt, the writer creates
`account-checkpoint-POINT_UUID.json` there, reads it back, then atomically
replaces `latest-account-checkpoint.json`. A conflicting record, a different
installation or database system, or a different point from the same or an
earlier second fails publication. An identical retry can finish an interrupted
write. Keep the per-point receipt with its directory name and both SHA-256
digests outside the primary and independent of the archive. The latest file
is for monitoring, not the history. The writer's own read may hit a cache.

For an opt-in **primary-only** schedule, review the two
`relay-hosted-account-backup` units in `deploy/systemd`. They run a single job
every four minutes, independently of the daily database backup.

1. Provision `relay-hosted-snapshot` separately, with private **live, read-only**
   views of the account and link directories. Preserve owner-only modes; do not
   grant the web or API user backup rights. Set `RELAY_INSTALLATION` (UUID),
   `ZENITH_RELAY_HOSTED_ACCOUNTS_DIR` and `ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR`
   in `/etc/relay-hosted/account-backup.env`. Do not put secrets in this file.
2. Check the executable and configuration paths. Provision `db-url` and
   `reader.conf` as private systemd credentials under
   `/etc/relay-hosted/account-backup/`. Mount the encrypted archive at
   `/mnt/relay-account-checkpoints` and an independently authenticated receipt
   store at `/mnt/relay-account-receipts`. On each, create a private `0700`
   child named for the installation UUID. Require exclusive creation, atomic
   replacement, file locking and independent retention. Verify the two storage
   identities: the unit rejects a missing mount but cannot identify its owner.
3. Install both units, reload systemd and run the service once. Give the
   [monitor](#backup-delivery-alerts) read-only access to the latest receipt
   through the trusted channel. From another host, verify the retained receipt
   and both encrypted files before enabling
   `relay-hosted-account-backup.timer`. Each run writes to its own systemd
   invocation ID. Retain verified pairs for at least 30 days alongside their
   recoverable WAL and base. Monitor the age of the newest **jointly verified**
   point, not the last timer tick. Alert before the 15-minute recovery budget
   is exhausted. Never start either backup schedule on a recovery copy.

Retain both files, the matching configuration and release checksums in the
protected recovery set. Keep `accounts.key`, the control TLS key `server.pk8`
and the matching `dispatch.key`/`server.der` link material under independent
custody. Never upload the entire active workspace as a backup. A change to the
inventory, configuration or link needs a new paired point.

On the isolated replacement, restore PostgreSQL to that point and run
[`restore-fence`](#fence-an-isolated-restore) first. Set the original
`ZENITH_RELAY_HOSTED_CONFIG`, `ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR` and
`ZENITH_RELAY_HOSTED_ACCOUNTS_DIR` paths for the replacement. Put only the
matching `accounts.key` and `server.pk8` in the new private accounts directory.
Keep the link directory and backup separate. Use the operator credential for
the **replacement**:

```sh
zenith-relay-hosted restore-accounts --installation INSTALLATION_UUID --backup-dir STAGED_DIR --point POINT_UUID
```

The command checks the system identifier, exact replay LSN, installation,
schema, application version, configuration bytes, link, inventory and revision.
It writes the optional usage summary before the inventory and checks both
again. An identical retry is safe; it cannot replace different files. No
listener starts and the database stays fenced. Reconcile changes after the
point, including deleted accounts, revoked grants and unsettled edits, before
considering any return to service.

#### Seed an existing vault

If a compatible installation reports missing recovery frames, stop its workers
in maintenance. With the matching [vault grants](vault-grants.sql), select the
vault role's database credential and the existing `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`:

```sh
zenith-relay-hosted seed-vault-recovery --installation INSTALLATION_UUID --vault-dir ACTIVE_VAULT_DIR
```

The command authenticates the marker and each referenced generation before
committing the ciphertext seed. It does not change files or slot revisions.
If it fails, keep workers stopped and recover the matching key and files; retry
the same command. Missing seed frames prevent vault workers from starting.
Keep existing paired recovery sets until a post-seed restore is verified.

#### Stage a paired vault snapshot

For a separate vault snapshot, use the release matching the database schema.
In ordinary maintenance with workers stopped, select the
[backup reader](#fence-an-isolated-restore) and the existing vault key file.
With absolute paths and a new child of a private staging directory, run:

```sh
zenith-relay-hosted backup-vault --installation INSTALLATION_UUID --vault-dir ACTIVE_VAULT_DIR --backup-dir NEW_STAGING_DIR
```

Pair the authenticated snapshot with a named point taken before resuming
any vault changes. Store its digest and object version in the recovery inventory,
without the key. Discard an incomplete staging directory. Use the paired
snapshot for any point whose database backup lacks the referenced frames.

#### Backup delivery alerts

Run the monitor as a separate non-root service. Create a dedicated DB login
with `CONNECT`, no memberships, and just the
[backup monitor grants](backup-monitor-grants.sql). Apply them as the database
operator on the authoritative primary:

```sh
psql -v ON_ERROR_STOP=1 -v backup_monitor_role=relay_backup_monitor -f PATH_TO_GRANTS
zenith-relay-hosted monitor-backups --bind 127.0.0.1:1448 \
  --installation INSTALLATION_UUID --pgbackrest /usr/bin/pgbackrest \
  --repo-config /etc/relay-hosted/pgbackrest-monitor.conf --stanza relay-hosted --repo 1
```

Set `ZENITH_RELAY_HOSTED_CONFIG` and
`ZENITH_RELAY_HOSTED_BACKUP_MONITOR_DATABASE_URL_FILE` for this service. Its
private pgBackRest config (`0600` or a private ACL) must name the same repository
bucket, prefix and cipher as the archive writer, with verified TLS and a
separate list/read-only storage credential. Put repository settings in
`[global]` or the selected stanza, without command-specific overrides.
Subprocesses read the specified config, not inherited credential variables.
Keep the monitor away from the vault, writer credentials, provider and payment endpoints.

For account installations, append these arguments to `monitor-backups` on
the independent reader:

```sh
--account-receipt /var/lib/relay-backup-reader/latest-account-checkpoint.json \
--account-archive /mnt/relay-account-reader/INSTALLATION_UUID
```

Give the reader a private, read-only view of the encrypted directories and a
separate, authenticated feed of the original receipts. Replace the local
receipt atomically. Preserve private file modes and do not give it account
keys. Keep the reader on the same release and schema as the writer. Once a
minute it checks the installation, database system ID, both file digests,
the original base and the chain through the named WAL segment. The reader
reports the **capture** time, never the last read time. A missing or invalid
pair suppresses this sample without stopping the database monitor. This
checks retrieval, not decryption or replay. The operator must verify that
the mount actually reads from the remote copy.

Add `backup-alerts.yml` to the private Prometheus `rule_files` and
`backup-scrapes.yml` to `scrape_config_files`. Scrape on the Relay host or through
a trusted private bridge limited to `/metrics` with a loopback Host header.
For account installations, set `labels: { instance: backup, account_backup: "required" }`
on the backup scrape target to enable the additional alert.
Retain `instance: backup`; never route the listener through the public edge.
Check `promtool check config prometheus.yml` after the change.

The monitor checks once a minute. It matches the repository history to the
primary's system ID and major version and checks the newest successful backup
on the current timeline for a manifest. From that backup's start through the
last segment PostgreSQL reported archived, each WAL segment must have one
nonempty repository entry. A gap, conflicting copies, an invalid timestamp or
a scan exceeding 35 seconds suppresses the WAL sample. The monitor reads the
primary's segment size and lists one archive directory at a time. Before the
first backup it can report last-segment delivery only; the backup alert stays open.

The monitor streams the manifest and the last WAL object with `repo-get --raw`
and checks their byte counts against the listing. Allow for this read traffic
and a ten-second timeout per command. No payload is retained. Listing the
intervening segments does not prove their contents, decryption, replay or
coverage of older backup chains. The WAL time is the earlier of the repository object's
mtime and PostgreSQL's report. The `.ready` queue is checked separately; `0`
means empty, an omitted sample means unknown. Metrics contain only timestamps.

- **Backup unverified:** No matching backup newer than 26 hours. Check the
  daily job, stanza/cluster match, completed manifest, credentials and retention.
  After a timeline change, verify a new backup on that timeline.
- **WAL unverified:** Missing or five-minute-old WAL delivery or `.ready`
  backlog. Check `pg_stat_archiver`, archive settings, queue age, disk space and
  the exact off-host object. An idle primary may have nothing new to archive;
  verify a fresh switch and delivery before closing the alert. Do not remove
  queued WAL to clear the warning.

- **Account checkpoint unverified** (opt-in): No matching pair newer than
  ten minutes. Check the receipt channel, independent mount, exact WAL chain
  and current release. A recent WAL tail alone cannot resolve this alert.

The alerts page after two continuous minutes unverified, including loss of
scrapes. Verify fresh samples and receipt of `resolved` before closing. In
staging, interrupt the repository read path, delay a WAL upload and resume it;
confirm that delivery and recovery reach the operator. Object presence is not
a full WAL-chain or vault-restore check; qualify those with the isolated drill.

### Fence an isolated restore

Keep the replacement database on private networking. Do not start Relay, route
webhooks to the copy, or give it provider/merchant egress. Stop the original
execution authority before considering a cutover; the copy shares its
installation ID and must never run alongside it as a second authority.

Use the recorded backup label, timeline and named point. On an isolated host
with matching PostgreSQL major version, a read-only repository credential and a
**new** data directory, restore with `pgbackrest --stanza=relay-hosted --repo=1 --set=BACKUP_LABEL
--type=name --target=POINT_NAME --target-timeline=SOURCE_TIMELINE
--target-action=promote restore` using the private restore configuration.
Before starting this PostgreSQL copy, disable archiving to the source
repository, ensure it cannot stream WAL from the primary, and check private
listener, authentication and tablespace settings.
After startup, verify `pg_is_in_recovery()` is false and
`pg_last_wal_replay_lsn()` equals the recorded target LSN. Do not substitute the
end of the archive if the WAL chain is incomplete.

Restore the matching configuration. On the **replacement**
database, run `upgrade-check` with the matching release; require no pending
migrations. With the migration owner's credential for that database and the
expected ID from the recovery inventory, run:

```sh
zenith-relay-hosted restore-fence --installation INSTALLATION_UUID --operation RECOVERY_UUID
```

The command checks the configured origin and exact schema, then enters
`maintenance`, clears the qualification scope and invalidates pre-restore
sessions, inference keys and paired-device grants. A retry with the same
operation ID does not advance the epochs again. A mismatch or error means keep
the copy isolated.

Use a separate database login with `CONNECT`, no memberships, and the
matching [vault backup grants](vault-backup-grants.sql). Apply them as the
migrator if the login was not provisioned for this copy:
`psql -v ON_ERROR_STOP=1 -v vault_backup_role=relay_vault_backup -f PATH_TO_GRANTS`.
Select that login's credential. Recover the vault key from separate custody
and set `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE` to its private file. At a point
covered by recovery frames, give `restore-vault` a nonexistent directory
under a private parent:

```sh
zenith-relay-hosted restore-vault --installation INSTALLATION_UUID --vault-dir RESTORED_VAULT_DIR
```

The command authenticates the referenced frames and writes the binding marker
last. It never overwrites a directory. If it fails, keep the copy fenced and
use a new destination for any retry. For an older point, retrieve its
[paired vault snapshot](#stage-a-paired-vault-snapshot) instead. Verify the vault:

```sh
zenith-relay-hosted verify-restored-vault --installation INSTALLATION_UUID --vault-dir RESTORED_VAULT_DIR
```

This verifies the existing marker and referenced generations against the
fenced database and key. It does not write files or clear the fence. A missing
file, incompatible snapshot or wrong key stops the drill. Do not initialize a
replacement vault over these references.

The fence survives restarts and migrations. Normal Relay startup, new invoice
and refund claims, and automatic payment-credit replay are blocked. Preserve
pending deliveries and the existing journal and holds. Reconcile payments,
refunds and potentially dispatched requests against evidence outside the
backup, and reapply revocations/deletions. Absence from the restored database
is not evidence of a missing external effect. No command currently clears
the fence; this is a containment step, not a production recovery or reopening
procedure.

#### Reapply customer access decisions

After stopping access changes on the authoritative installation, run this with
its migration credential and a new private file outside the database backup:

```sh
(umask 077; zenith-relay-hosted export-customer-access --installation INSTALLATION_UUID > PRIVATE_DIR/customer-access.json)
```

Keep the successful export with the off-host recovery evidence. On a compatible,
isolated restore fenced with `RECOVERY_UUID`, use the replacement database's
migration credential:

```sh
zenith-relay-hosted restore-customer-access --installation INSTALLATION_UUID --operation RECOVERY_UUID --receipts PRIVATE_DIR/customer-access.json
```

Replay applies the original revisions in order and skips exact receipts already
present. A missing workspace, conflicting receipt or wrong fence aborts the
replay. An older snapshot cannot prove that later suspensions or closures did
not happen. Keep ingress closed if evidence is missing or incomplete; reconcile
individual key revocations and financial obligations separately.

## Owner controls

### Owner sessions

`serve` never accepts a setup code, inference key or customer cookie as an owner.
Each passkey sign-in uses an origin-bound, single-use challenge (two minutes,
at most 64 starts per process per two minutes and two preparing at once) and
requires user verification. The server
checks the installation, active assignment, credential and authorization epochs.
`GET /api/hosted/v1/account` reports whether a separate owner session is active
without renewing it.

The `__Host-relay_admin` and `__Host-relay_admin_attempt` cookies use `Path=/`,
Secure, HttpOnly, SameSite=Strict and no Domain. Sessions expire after 20 idle
minutes or eight hours total; at most 16 are retained for the owner. Clicking,
scrolling or typing in the visible workspace renews the idle window through
`POST /api/hosted/v1/auth/admin/activity` (exact Origin and CSRF). PostgreSQL
records at most one renewal per minute per session. Reads and background refreshes
do not renew it. The workspace offers **Stay signed in** two minutes before idle
expiry. A renewal does not change the eight-hour limit or the recent verification.

Logout requires exact Origin and the current overview's `X-Relay-CSRF` value. It
cancels the browser's unfinished provider proof and deletes the session before
clearing cookies. Standalone `serve` invalidates sessions on restart unless
the [local workspace](SUPPLY.md#local-account-workspace) opts in to a persistent key.
Installer-managed slots share a private browser session key; logout, expiration,
owner recovery and restore revocation still apply. Unfinished proofs do not
move between slots, and the retiring slot cannot issue a new session.

### Owner confirmation

Prices, model and pool settings, notices and ordinary source changes use the
active owner session with exact Origin and CSRF. Sensitive changes listed in the
[action matrix](../../docs/architecture/HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action)
also use a one-use confirmation for the exact command and session.

A verified authenticator code or a passkey sign-in without 2FA counts as
recent verification for five minutes. **Confirming an action does not extend
that window** unless a new authenticator code was verified. Outside the window,
Relay asks for a code if 2FA is enabled; otherwise it directs the owner to sign
in again with a passkey. After signing in again, review the change and submit it
yourself. A lost response can be checked using the same operation ID without
another confirmation.

### Owner Overview

Owner Overview reads `/api/hosted/v1/admin/overview/usage`: rolling 24h, 7d,
30d or All time over retained logical requests, optionally by exact public
model ID. Usage metrics attribute posted charges and credits to request start.
The [Profit chart](EXECUTION.md#owner-economics) uses separate financial events on the
same time axis. Refresh reads one snapshot, without running providers or extending
the owner session. The runtime role cannot invoke the private aggregate or
read its source tables directly.

### Owner Usage

The [web app](../web/README.md#requests-and-costs) presents one list and a
compact receipt. The owner API under `/api/hosted/v1/admin/usage` provides
`/requests`, `/errors` and `/requests/{id}`. The list endpoints return up to
32 rows per read, independently of the web page size. They support a rolling
seven-day default, All time (`hours=0`), or exact UTC bounds from Overview.
The first page includes model/source choices and totals over the filtered set,
including posted charges net of corrections. Continue with `next_before`
and the same bounds and filters. Bounds stay fixed; settlement and error
membership are read live. Unlike a [fixed customer report](EXECUTION.md#customer-reports),
the interval does not freeze the receipts.

`/errors` distinguishes execution
outcome from pending settlement, missing final usage and unposted corrections.
Stage, origin, category, severity and code filters match the same retained
observation. The list shows the latest match. `/requests/{id}` keeps observations separate
from the dispatch timeline, posted charge and physical supplier valuation. An
HTTP status is not proof of fault, and a permit is not proof of delivery. These
reads require the owner session and do not touch its idle timer.
Overview and rolling Usage refresh in place on `/api/hosted/v1/admin/usage/updates`
signals. `GET /api/hosted/v1/admin/usage/export` exports the loaded bounds and
applied filters as JSON, with retained owner diagnostics (see [limits](EXECUTION.md#customer-reports)).
When a claimed route is known, the owner's `attempt` includes `connectionType`
and `selectionReason`. Included grants are `account` routes with
`authorizationKind: partner_oauth` or `subscription_key`. Only a fresh, positive
counter applicable at claim adds `quotaOrigin` (`subscription_usage` for Kimi,
`plan_remains` for MiniMax, `provider_counter` for Cloud Code and Ultra).
Revoking the grant does not
change this evidence. `quota_fallback` identifies an approved backup purchase
with recorded exhaustion evidence. `quotaObservations` counts the supporting
readings, not accounts or remaining credits. The export omits observation IDs
and does not reconstruct historical limits from the current source.
When sign-in is required, successful owner verification returns to the same
Usage view or request detail with its filters. External destinations and other
unrecognized return paths fall back to Overview.

Request diagnostics are allowlisted observations, with one record per request
and code and a cap of 262,144 rows per installation. They expire 30 days from
request start. A bounded background writer can drop observations on timeout or
capacity pressure. This never authorizes another send or replaces terminal
evidence and journal entries. Absent observations mean unavailable detail.

The operator-only PostgreSQL view `relay_hosted.conversation_turns` joins
optional send samples to the **purchased** source and revision. An explicit
session/thread is keyed per workspace and customer key; neither the original
identifier nor input or output bodies enter samples. For each retained
`observed_turn`, compare client and upstream wire, `delivery` (full, delta
or replay), body sizes before and after compression, physical sends and
`total_body_bytes` (including the plain retry on gzip 415), reported cache
reads/writes and time to first streamed text. WebSocket bytes are measured
before framing. Missing evidence is NULL, not a measured zero. `worker_epoch`
identifies one ingress worker with its own in-memory replay state, not an OS
process. A change of source or worker is not evidence of restoration. The
bounded writer can omit samples. Retention is limited to 262,144 slots and
30 days. No service role reads the view. It grants no continuation, dispatch
or billing authority.

### Owner operations

`GET /api/hosted/v1/admin/operations/status` reads the last saved passes of the
projection cleanup jobs and the `serve-text` request reconciler. A reconciliation pass
becomes stale after 20 seconds; a cleanup pass after 90 seconds. A successful
pass is not proof that all holds are closed or that inference is ready.

`GET /api/hosted/v1/admin/operations/events` returns up to 128 failure groups or
recovery events per job. They expire 14 days from their first observation.
A repeated failed pass extends its
group until a recovery, a known gap or expiry. The endpoint flags known gaps and
never treats empty history as a healthy result. A failed or stale reconciliation
calls for checking the text process, database connectivity and grants using the
safe process error. Fix the underlying failure before restarting the worker;
manual `reconcile-text` does not count as a worker observation.

A failed observation write cannot change the outcome of a cleanup or
reconciliation pass.

#### Temporary diagnostics

The owner endpoint `/api/hosted/v1/admin/operations/diagnostic-sessions` accepts
one in-progress request ID from **Usage** or `X-Request-Id`, a reason and a duration.
Start requires [owner confirmation](#owner-confirmation) for that request,
reason, duration and current limits. Stop uses the owner session and CSRF.
Neither customer accounts nor paired Desktop can read or operate
captures. Repeating the same start operation returns the existing capture
without extending it.

Apply the [schema upgrade](#check-an-upgrade) with the runtime and inference grants.
Set `[diagnostics.capture]` in the configuration for both `serve` and `serve-text`.
All three caps are required to enable capture: `max_events` (1–128),
`max_bytes` (128–32768, serialized event bytes), and `max_events_per_second`
(1–16, rolling second). `default_seconds` defaults to 600 and must be within
1–`max_seconds`; `max_seconds` defaults to 1800 and may not exceed it.
Config is read at process startup. At most one capture can run.

Only new request milestones are collected: dispatch permission, upstream/first
stream frame, terminal observation, evidence and accounting states, or
interruption. The projection is partial, including during collector startup or
storage failure. It does not contain request/response bodies, headers, token
values, or supplier secrets. Budget and expiry checks run server-side at append;
stopping, signing out of the authorizing session, and a `serve` restart fence
further writes. A `serve-text` restart does not reset the deadline or budgets.
Optional writes cannot trigger inference, retry a supplier, or change settlement.

Closed metadata is visible for 14 days, extended milestones expire 168 hours
from request start, and the private audit lasts 180 days. This does not
shorten the 30-day history or its standard diagnostic filters. The owner
read hides expired milestones immediately, including those written before
upgrade; cleanup migrates old deadlines in bounded batches. Stop commits independently
of the audit sink; cleanup retries a missing closure audit. The list shows up to
12 recent captures; new captures are refused at 1024 retained start records.

## Customer access

### Restricted customer sign-in

Restrict access at the trusted HTTPS edge. Keep the site and workers on
loopback or private sockets. If a CDN terminates TLS, use its client-IP
header only from validated CDN peers. Apply the same private network policy
to the cabinet, sign-in and authenticated API paths.

1. Bind the owner first. Apply the current migrations and [runtime grants](runtime-grants.sql).
   On HTTPS, configure [Email](#enable-email-sign-in), Google or Telegram under
   `[customer_federation]`. The methods can coexist with [external OIDC](#external-oidc-sign-in).

   | Method | Exact redirect path on `public_origin` | Private client secret file |
   | --- | --- | --- |
   | [Google web client](https://developers.google.com/identity/openid-connect/openid-connect) | `/api/hosted/v1/auth/customer/google/callback` | `ZENITH_RELAY_HOSTED_CUSTOMER_GOOGLE_SECRET_FILE` |
   | [Telegram Login in BotFather](https://core.telegram.org/bots/telegram-login) | `/api/hosted/v1/auth/customer/telegram/callback` | `ZENITH_RELAY_HOSTED_CUSTOMER_TELEGRAM_SECRET_FILE` |

   Register separate clients from the owner methods, keep their client IDs and
   the customer realm UUID stable, and keep the secret files outside the site.
   In BotFather's **Login Widget → Allowed URLs**, add the full Telegram
   callback URL. Use the Login Widget Client ID and Client Secret, not the
   bot token, and keep RS256 signing. Telegram sign-in requests `openid profile`
   with PKCE S256; review and linking need only `openid`. Google sign-in
   requests `openid profile email`. Relay uses `sub` as the identity and
   does not store the full email.
2. Give `serve` a separate cryptographically random 32-byte binary file at
   `ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE` (Unix `0600`, Windows private ACL).
   Back it up separately from PostgreSQL. It binds the registration and protects
   case-sensitive subjects; do not replace it or reuse the vault key. A changed
   registration/key cannot silently take over earlier subjects. Omit both login
   sections to disable customer sign-in and reads on that process.
   On the Ubuntu rolling installation, set the file paths in a systemd drop-in
   for `relay-hosted-web@.service` so both slots use the same private files,
   readable by `relay-hosted-web`. Reload the unit definitions and roll out the
   configuration. Verify that `/api/hosted/v1/public/config` lists the expected
   `login_methods` before testing in a fresh browser session.
3. In the operating workspace, choose a **Sign in** method. After the provider
   verifies the identity, Relay opens the existing cabinet or creates one if
   registration is open. `/api/hosted/v1/public/config` reports `registration_open: true`
   when identity is configured and registration is available. A new Google or
   Telegram cabinet uses the name from the verified ID token when present.
   Google can also use the part before `@` of a verified email. Signing in
   again leaves the saved name unchanged.

   In a dedicated qualification installation created with plain `migrate`,
   a tester opens `/login`, completes sign-in and shares the displayed
   review ID with the owner through a trusted channel. It expires in ten minutes,
   proves no authority by itself and has no wallet. In **Access and diagnostics**
   (`/admin/operations/setup`), enter the IDs for this run (up to
   16) and confirm the change. Qualification lasts at most 24
   hours and enables only these identities.
4. Customers see their USD balance at `/app/overview`. In qualification,
   approved testers first sign in again with the reviewed identity. To add a method to the same cabinet,
   use **Profile → Account & security** within ten minutes of signing in. Choose
   **Link email** or **Sign-in methods** for Google or Telegram. Sign in at the
   provider and confirm the link in Relay. A linked
   identity uses the same wallet, API keys, scope and authenticator policy.
   Do not submit a separate review for the identity you intend to link; Relay
   rejects active reviews and proofs already bound to another cabinet. Open
   **Profile** for name changes, 2FA and sign-out under **Account & security**.
   **Set up 2FA** confirms the current account with its first available linked
   method: email, Google, Telegram, then configured external OIDC. After
   confirmation, Relay returns to the same profile for the authenticator code.
   Sessions last up to eight hours, with a 30-minute idle limit and up to eight per
   customer. Restarting `serve` invalidates browser cookies; API keys and wallet
   history are independent.

#### Enable email sign-in

Use `[customer_federation.email]` from [config.example.toml](config.example.toml)
with the existing customer realm UUID. Set `delivery = "smtp"` with the SMTP
host, verified sender and username. Put the password in a private file outside
the website and set `ZENITH_RELAY_HOSTED_CUSTOMER_SMTP_PASSWORD_FILE` to its path.
Use implicit TLS (465 by default) or required STARTTLS (`starttls = true`,
587 by default). Apply migrations and restart `serve`; check that `login_methods`
includes `email`.

Relay sends the selected language in HTML and plain text. Open the link within
three minutes in the browser that requested it to finish signing in. Only the
same-browser callback POST uses the link. An address opens its own cabinet unless
linked in **Sign-in methods**; it is not matched to a Google or Telegram account.
Relay uses a keyed address digest for sign-in and stores the verified recipient
encrypted for account confirmation. Previously linked addresses may need to
be entered once if only their digest is stored. New profiles use the part
before `@` as the initial name.

For a `local-account-workspace` build on `https://localhost`, use
`delivery = "preview"` without SMTP fields. Enter an `@example.test` address
and choose **Preview email** to render the message, copy the link or open it.
No emails are delivered in this mode.

#### External OIDC sign-in

1. At the identity provider, configure this method for verified email sign-in
   and password recovery, without social sign-in on the same client.
   Register a public OIDC client (`token_endpoint_auth_method=none`)
   with authorization code, PKCE S256 and RS256 ID tokens. For **Link email**,
   honor `max_age=0` and include `auth_time`, `email` and `email_verified=true`
   in the signed ID token after fresh sign-in. Register exactly
   `{public_origin}/api/hosted/v1/auth/customer/{id}/callback` as the redirect.
2. In the server's private config, enable `[customer_oidc]` from
   [config.example.toml](config.example.toml). Use the exact HTTPS issuer
   URL and its authorization, token and JWKS endpoints on the same
   origin as the issuer. Set `show_as_email = true`. To enable **Change password**
   in Profile, set `password_reset_url` to the provider's HTTPS recovery page
   on that same origin, without query parameters or a fragment. The link
   appears only in sessions started through the email method, including after
   Relay 2FA. The provider sends the reset email or verifies a passkey if supported.
   In the absence of a saved name, Profile uses the part before `@` when the
   current email sign-in supplies a verified address in its ID token.
   Keep the digest key and reuse the existing `[customer_federation]` UUID, if set. Relay preserves
   the stored customer realm and existing Google and Telegram accounts.
3. Restart `serve`. In `/api/hosted/v1/public/config`, check that the value of
   `email_login_method` appears in `login_methods`. Then test `/login` through
   the approval flow above. Relay does not match accounts by email address;
   the identity provider handles passwords and recovery.

If an installation was originally bound to `[customer_oidc]`, retain that
registration when adding Google or Telegram and use the same UUID in both
sections. HTTP issuers are only for a loopback test site and literal loopback
issuer.

#### Service readiness and maintenance

To pause **API access only**, the owner can send
`PATCH /api/hosted/v1/admin/api-access` with `{"enabled":false}`. This stops
key creation, reissue and new bearer API requests without revoking existing
keys or changing sign-in, registration, payment settings or cabinet history.
Dispatched requests keep their settlement rules.

For **service-wide maintenance**, use the controls below.

In the operating workspace use **Profile → Maintenance**. Pausing and resuming
require [owner confirmation](#owner-confirmation) for the current revision.
New registrations, inference, key issuance and funding stop. In-flight requests
and accepted payments can still settle. Existing customers can sign in and read
their own history. Resuming reuses the same scope, pool and keys.

In dedicated qualification the checklist also reports test scope expiry.
Testers can read until approval expires; use `/login?review=1` to prepare
the next scope. An isolated restore does not grant either form of access.

#### Sign-in limits

`serve` admits up to 64 starts per rolling three minutes and six per rolling
20 seconds for the same short-lived browser cookie. At most four starts can
prepare at once, independently of the four slots for token exchange and final
sign-in. Excess starts return `429` with `Retry-After`; they do not replace a
pending attempt. If the exchange slots are busy, the callback redirects to
`/login#busy` without consuming the attempt. The page never retries automatically.

An attempt lasts at most three minutes. Before contacting the issuer, the
server checks the installation and service revision, plus the configured
issuer binding and scope expiry in qualification. It then verifies the
subject and rechecks session eligibility in PostgreSQL. Setup and explicit
review sign-in only return review IDs. Signing out cancels an unfinished
provider proof, including during token exchange or session creation.
The sign-in page distinguishes a cancelled or stale attempt, missing browser
state, a provider outage and a failed verification. An unclassified failure
does not disclose whether an account exists or suggest the owner blocked it.
Attempt counters are process-local,
pruned on the next start and discarded on restart. They use no email or
subject input.

For remote qualification, keep `serve` on loopback behind a trusted HTTPS
ingress restricted to the intended testers. Bound request sizes, connection
concurrency and start/callback rates at that ingress, with separate budgets
so busy starts do not consume callback capacity. Apply per-source limits
using the peer observed at the trusted edge, not caller-provided `Forwarded`
or `X-Forwarded-For`; `serve` does not read those headers for login limits.
Cookies can be cleared, so the browser budget does not replace edge limits.
Exclude callback queries and cookies from logs. Qualify the ingress and real
issuer before opening access. In-app notices work independently; external
recipients stay disabled until HD-13 is qualified.

#### Customer profile

Apply migrations, then reapply the [runtime grants](runtime-grants.sql)
and [payment worker grants](payment-grants.sql). A personal invitation link is
generated with each customer workspace. The base rate defaults to 5%.
Set `ZENITH_RELAY_HOSTED_REFERRAL_BPS=0` to pause new invitations without
rotating existing codes or removing rewards.
Open the invite link before the first sign-in that creates the workspace.
Existing accounts cannot add or change an invitation.

- The first confirmed live top-up of $10 or more earns the new customer 5% as API
  credit, capped at $15. A partner link can set 7–10% instead. Test top-ups earn neither bonus.
- The inviter's rate is fixed per payment: 5% initially, 7% at $500, 10% at $2,000
  in net top-ups past the seven-day hold. The owner can grant the partner tier.
  Earlier calculated rewards are not redeemable; their live net top-ups count toward tiers.
- After seven days, available rewards can move to the API balance with no minimum.
  API credit cannot fund a cash refund. Refunds reduce both bonuses and disputes
  freeze the affected reward. A shortfall after redemption offsets future partner
  earnings, not personal deposits.
- Wallet payouts start at $50 and wait until the next Monday at 12:00 UTC. The
  customer chooses an enabled asset and network, enters a compatible receiving
  address, and reviews the fee and exact amount. Relay reserves the requested USD
  amount and keeps the address and terms with the payout record.

To enable a payout route, add `[[referral_payouts]]` to the server
[configuration](config.example.toml) and restart the server. With no routes,
customers can still transfer rewards to API credit.

| Asset | Preset IDs |
| --- | --- |
| USDT | `usdt-tron`, `usdt-ethereum`, `usdt-solana`, `usdt-avalanche` |
| USDC | `usdc-ethereum`, `usdc-solana`, `usdc-base`, `usdc-arbitrum`, `usdc-polygon`, `usdc-avalanche` |
| Other | `btc-bitcoin`, `ltc-litecoin`, `eth-ethereum`, `sol-solana`, `bnb-bsc`, `trx-tron` |

Set `fee_micro_usd` in whole cents (`3000000` is $3.00) and `fee_payer` to
`recipient` (deduct from the requested amount) or `operator` (the service pays
separately). Set `usd_per_asset_micro_usd` to the fixed USD value of one asset
unit. USDT and USDC presets default to `1000000` ($1.00); other assets require an
explicit value. Relay rounds down to the asset's smallest unit.
For a custom route, replace `preset` with `code`, `asset`, `network`,
`decimals`, and `address_format` (`tron`, `evm`, `solana`, `bitcoin`,
`litecoin`, or `custom` with a full-match `address_pattern`). Enable only routes
that can be paid to an address without a memo or destination tag. Changing rates,
fees or routes does not change existing requests.

**Admin → Referrals** separates current requests from paid transfers. The owner
gets an inbox notice, copies the wallet address from the payout card, sends the
exact amount outside Relay and records the transaction hash or transfer ID.
Declining a request requires a three-second confirmation. **Return to available**
releases a processing payout without a separate review dialog. The customer sees
the active payout in Profile and receives status notices; paid history stays in
the owner queue. Reconcile
existing processing requests with the external wallet before retrying or
reopening a restored installation. Release the reservation only once nonpayment
is confirmed. Historical card and USDT records keep their former recipient and
transfer IDs; new requests always use the configured wallet routes.

Hosted checkout is sandbox-only. To fund the program with real payments, qualify a
live adapter for confirmed credits and cumulative refund/dispute evidence in the
isolated payment worker.

Customers can enable authenticator 2FA in **Profile → Account & security** after
confirming a linked sign-in method. Scan the QR or enter the setup key, select
**Continue**, then enter the code from the app and select **Save**. An enabled account
needs an unused authenticator code or a previously saved recovery code to sign in.
Unlinking needs a code unless that same session signed in with a code from the
current authenticator in the last five minutes. Enabling or disabling 2FA ends
other browser sessions but leaves API keys intact. Keep the customer digest key
with the installation’s protected backup material: a separate derived key seals the
authenticator secrets. Support cannot read or regenerate recovery codes.

### Customer access cases

As owner, open one workspace from request detail, an exact workspace filter
in **Usage**, or a refund case. There is no customer directory or paired
Desktop access. **Suspend access**, **Reinstate access** and **Close account**
each require a reason and [owner confirmation](#owner-confirmation) for the exact workspace
and revision. If the response is lost, **Check result** looks for the same
operation's receipt without changing access.

Suspension and closure end browser sessions, invalidate API keys, and block
new payment intents and requests. Queued requests cannot be sent and their
holds are released. Dispatched requests and already accepted payments still
reconcile. Reinstatement permits a fresh sign-in and new keys; it does not
restore old credentials. Closure is permanent and does not delete receipts,
adjust the balance, or issue a refund.

**Profile → Account & security** links to closure support when `[policies].support` is
configured. The customer should save their receipts and request any refund
separately before losing access. Only close after verifying the customer's
request. The support link does not perform an account change.

### Customer API keys

`GET /account/setup` reads the current workspace’s progress without renewing
the customer session. A usable key unlocks connection instructions, an admitted
request confirms contact, and only a completed request finishes setup. This
read never calls a model or returns key material.

An approved tester opens **API keys** from Overview, enters a name and selects
**Create key**. Copy the secret before closing the result. Reloads and retries
return only masked metadata; the server keeps a one-way verifier. If a client
loses the issuance response, look up the same `operation_id` using `GET /keys`.
**Reissue** rotates the secret in place. Copy it once and update connected
apps: the previous secret stops working immediately. The ID, prefix, expiry,
pause and history stay the same. To overlap credentials during migration,
create a separate key instead. **Delete** blocks new use and
removes the key from `GET /keys` before pagination. Usage history and masked
`operation_id` lookups remain available. Signing out does not revoke a key.

Under **Model access**, choose **All available** (including future offers) or
select exact model IDs. Edit this list from the key menu; rotation preserves
it. The list only narrows the workspace's access. The server applies it to
discovery and dispatch. `GET /keys/models` lists choices, while
`PUT /keys/{id}/models` changes the policy by revision without returning a secret.

Select a key to see its charges, pending holds and **Requests** filtered by key ID.
The browser displays timestamps and interprets the expiry date in local time.
The optional **Monthly limit** applies to the UTC calendar month of admission.
`POST /keys` accepts `monthly_limit_micro_usd` as a positive decimal integer string.
`PUT /keys/{id}/budget` requires that field (explicit `null` removes the cap)
and `expected_revision` from `budget_revision`. Reissue preserves the current cap,
charges and in-flight holds. If charges plus all holds including the new one
would exceed the cap, admission returns `402 relay_key_budget_exceeded` before
dispatch. Lowering the limit does not cancel in-flight requests. Settlement
replaces the original hold with the actual charge; later credits do not reset it.

**Pause** blocks new requests without interrupting dispatched work. **Enable**
restores the same valid key, with its history intact. Revoked and expired keys
cannot be enabled.

Each qualification allows 32 issuances per workspace and authorization epoch,
including rotations. `POST /keys` rotates with a fresh `operation_id`, the same
`name`, `replaces_key_id` and `expected_operation_id` from the current list.
Two tabs using the same version cannot both rotate. A retry with the same
operation ID returns masked metadata only. Keys cannot outlive their approval.
Suspension and revocation block subsequent credential checks. Neither owner
sessions nor inference keys can manage a customer's keys.

### In-app service notices

In `/admin/notifications`, create, edit or discard a draft. To send a saved
revision, choose **Send**, then **Confirm sending**. The server atomically records one inbox item
per already enrolled, eligible customer in the current qualification scope.
If nobody is eligible, the draft remains unpublished.
Later sign-ins cannot add recipients. The owner sees the fixed recipient count,
not customer identities or read activity. Open a row for the customer preview.
The row menu can duplicate a manual message into an unsaved draft, append a
correction for the same recipients without resetting read state or expiry,
or remove a manual publication from all inboxes. Corrections are marked as
edited. Neither action resends the message.

Automatic model notices cannot be edited or removed as messages. Before the
effective time, cancelling the linked plan replaces its announcement with a
cancellation. **Change price** opens the model’s pricing editor without
cancelling the plan or sending a message.

The customer bell refreshes when opened or when returning to the page. Price
announcements show changed retail rates per million tokens and the local effective
time. **Open model** jumps to its catalog row. Announcements made in the same
minute for the same effective minute share a collapsible entry. **Mark as read**
applies to all displayed unread items, including those in collapsed entries.
Reading or publishing a notice does not change access, pricing or money.
Revocation and expired approval deny later reads; a new qualification scope
does not inherit manual or emergency notices from an old scope. Scheduled-model
notices remain visible to their original recipients if separately reapproved.

The API allows 16 manual drafts and 32 unexpired manual publications. The
latest 32 resolved automatic model notices have a separate limit. Up to 32
pending model announcements do not compete for those history slots.
Manual notice commands use the expected revision and a UUID operation ID. On a lost
response, retry the same command without changing the ID; the server returns
the original acknowledgement. Publication and acknowledgement commit together.
The runtime prunes manual messages and read markers after 30 days and keeps
up to 2,048 manual acknowledgements for a 30-day replay window. Announcements
expire 30 days after their effective time; replacements expire 30 days after issue.
