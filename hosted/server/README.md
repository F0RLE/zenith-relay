# Relay Hosted server

Run the Hosted server separately from Desktop. Visitors can read the home page,
`/docs` and `/legal` without signing in. These pages use the verified installation's branding.

Use [Docker Compose or the Ubuntu installer](#install-on-a-vps), or
[provision the owner manually](#install-locally).
With OIDC configured, the owner can admit individual testers. Each tester gets
access to their own wallet, API keys and request history. Public registration,
checkout and public inference remain closed.

## Database baseline

The first release starts on a **new, dedicated PostgreSQL 16+ database**.
[`0001_baseline.sql`](migrations/0001_baseline.sql) creates the schema and its
initial settings. Subsequent schema changes are append-only from `0002`.

Create a fresh database for this baseline. The server rejects databases with
incompatible migration histories; do not edit their SQLx records to make them
start.

## Install on a VPS

Point your domain's DNS records at the VPS and allow inbound TCP 80 and 443
for managed HTTPS. Pick one installer per VPS:

| Method | Requirements | Actions artifact |
| --- | --- | --- |
| Docker Compose | Linux x86-64 or ARM64, local Docker Engine with the Compose plugin, Bash, GNU coreutils, curl and flock | `relay-hosted-compose-linux-amd64` or `relay-hosted-compose-linux-arm64` |
| Without Docker | Ubuntu Server 24.04 LTS x86-64, systemd, sudo and the Ubuntu `universe` repository | `relay-hosted-ubuntu-24.04-amd64` |

Both install the site and a dedicated PostgreSQL database, then print a private
setup link. Open it, create and verify a passkey, and continue to `/admin`.
Public registration, payments and inference start closed.

### Docker Compose

Download the matching artifact from a trusted Actions run and extract it into
a private directory on the VPS. Use Docker Engine 29 or newer, the Compose
plugin, an account with access to the local Docker socket, and storage that
supports POSIX ACLs for `.relay/`.

```sh
sha256sum --strict --check SHA256SUMS
bash ./install.sh
```

Enter the domain. The installer loads the bundled Relay image, pulls the
PostgreSQL 16 image if needed, starts Relay and Caddy, and waits for trusted
HTTPS before displaying the owner setup link. Keep the installer open and
finish setup in the browser within three minutes. Do not share the link.
Run the same installer to get a new link if it expires. Use
`--domain relay.example.com` to skip the prompt or `--start-only` to start
the stack without opening owner setup.

Rerun the same package to resume. Keep `.relay/` with this installation: it
contains the database, vault, credentials, configuration and TLS storage.
PostgreSQL has no published port. Its private network connections use SCRAM
over TLS with hostname verification against an installation-specific CA.
Back up PostgreSQL consistently and keep a separate protected copy of the
vault and key files, including `data/postgres-tls/` and `data/postgres-ca.crt`
under `.relay/`. To manage the stack from the package directory:

```sh
docker compose --env-file .relay/compose.env --profile '*' ps
docker compose --env-file .relay/compose.env logs --tail 50 edge
docker compose --env-file .relay/compose.env --profile '*' down
bash ./install.sh --start-only
```

`down` leaves `.relay/` in place. Use the installer to start the selected slot.
Keep this installation directory; extract each new package separately.

### Without Docker (Ubuntu)

Use **Ubuntu Server 24.04 LTS x86-64** with systemd, sudo and the Ubuntu
`universe` repository enabled. Point your domain at the VPS. For managed HTTPS,
allow inbound TCP 80 and 443 in the VPS firewall and make both ports available
to Relay.

Copy the verified `.run` file to the VPS as `relay-hosted.run` and run:

```sh
sudo bash ./relay-hosted.run
```

Enter the domain. Relay checks DNS and port conflicts, prepares a dedicated
PostgreSQL database and roles, then starts the website, vault worker and HTTPS
edge. If DNS is not ready, correct the A/AAAA records and recheck in the same
terminal. Open the private HTTPS link it prints, then create and verify the
passkey. The browser enters `/admin` without a second sign-in. Keep the
installer open until setup finishes. If the link expires, request a new one
in the installer. Add sources and configure tariffs in the panel.

- **Existing HTTPS proxy:** run with `--advanced` and choose `existing`, or
  pass `--existing-proxy`. Point your domain's existing TLS virtual host to
  `http://127.0.0.1:1440`, preserving `Host`. Disable caching, request replay
  and credential logging for Relay. The installer verifies the actual HTTPS
  route before displaying a setup link; it does not edit or restart your proxy.
- **Existing PostgreSQL (16+):** use `--postgres-dir /root/relay-db`. Provide a
  private directory (`0700`) with four root-only URL files: `migrator.url`,
  `runtime.url`, `setup.url`, `vault.url`. Use separate login roles on one
  dedicated empty database; only the migrator needs `CREATE`. Remote URLs
  require `sslmode=verify-full`; any custom CA must be readable by the services.
  The default uses the local PostgreSQL 16 `main` cluster with a new database
  and four new logins, leaving other databases alone.
- **Other options:** `--domain relay.example.com` skips the domain prompt.
  `--data-dir /mnt/disk/relay-hosted` chooses a new vault and TLS storage
  directory under `/var/lib`, `/mnt` or `/srv`. Use `--public-ip` if the VPS
  is behind NAT and its public address is not on a local interface.

Rerun the **same** file to resume an interrupted install. Existing credentials,
vault key, domain and owner are retained. If the browser loses its response
after binding the owner, use the enrolled passkey at `/admin`. An already
completed installation is not upgraded by rerunning the installer.

If Ubuntu provisioning finished but no owner enrolled, stop the old installer
and run the verified new `.run` with `--update`. The database schema and
deployment tools must match. Rerun the new `.run` without options for the
private setup link. If the update was interrupted, repeat `--update` first.

The installer keeps releases under `/opt/relay-hosted/releases` and the active
route under `/opt/relay-hosted/rollout`. Back up PostgreSQL, `/etc/relay-hosted`,
the rollout state and `/var/lib/relay-hosted` (or the selected data directory).
The edge binary comes from the Ubuntu `caddy` package, independently of any
system Caddy service.

### Name and logo

Edit the `[branding]` block in the installation's `config.toml`:

```toml
[branding]
name = "Atelier API"
logo = "atelier.svg"
```

| Installation | Configuration | Logo directory |
| --- | --- | --- |
| Docker Compose | `.relay/data/config.toml` | `.relay/data/branding/` |
| Ubuntu installer | `/etc/relay-hosted/config.toml` | `/etc/relay-hosted/branding/` |
| Manual | File selected by `ZENITH_RELAY_HOSTED_CONFIG` | `branding/` next to that file |

The default is **Relay Hosted** with its built-in mark. Use 1–64 characters for
`name`, without control characters or whitespace at either end. `logo` accepts
a static SVG or PNG up to 512 KiB. PNGs must fit within 512 × 512 pixels. Export
SVG text as paths; linked and embedded images are ignored. The server renders
SVG to a PNG at startup and never serves the SVG markup.

Use letters `A–Z` or `a–z`, digits, `_` or `-` in the filename before the
extension. Make the file readable by the web and setup processes. Omit `logo`
to use the built-in mark; a missing or invalid file also falls back to it.

The public site, `/docs`, both dashboards, sign-in and setup share the name,
logo and tab icon. To apply a change, restart the web process and reload the
page. See the [status command](#update-or-roll-back) for the active slot
(`blue` or `green`). Restarting that slot briefly interrupts the site.

| Installation | Apply changes (example for `blue`) |
| --- | --- |
| Docker Compose | `docker compose --env-file .relay/compose.env --profile blue restart --no-deps web-blue` |
| Ubuntu installer | `sudo systemctl restart relay-hosted-web@blue.service` |
| Manual | Restart `serve` with the same configuration and web build. |

Existing Compose installs need the [deployment-tool update](#maintain-the-proxy-and-installation-tools)
if they lack the logo mount. Set an SVG only after updating the server.
Before rolling back, remove `logo` if that release does not support the
setting, or switch to PNG if it only supports PNG.

### Update or roll back

Both installers use two private application slots behind one HTTPS endpoint.
After first-owner setup, verify the new package and use:

| | Update | Status | Roll back |
| --- | --- | --- | --- |
| Compose, from the original install directory | `bash ./install.sh --update /path/to/new-package` | `bash ./install.sh --status` | `bash ./install.sh --rollback` |
| Ubuntu | `sudo bash ./new-relay-hosted.run --update` | `sudo /opt/relay-hosted/rollout/manage.sh status` | `sudo /opt/relay-hosted/rollout/manage.sh rollback` |

The updater requires an exact database schema match. It starts both
candidate processes privately and checks them before and after switching
Caddy. If the candidate fails during the switch, Relay restores the healthy
original slot without restarting it. After interruption or reboot, a local
recovery process checks the saved route and retries recovery when needed. If
it cannot verify the original slot, it leaves both running. Compose
`bash ./install.sh --recover` verifies the restored route and removes the idle
containers; Ubuntu does both automatically (`manage.sh recover` runs it now).
Status checks HTTPS, the website, the transfer worker and recovery separately.

Caddy allows up to 60 seconds for in-flight HTTP to drain. Active browser
sessions survive the switch; start an interrupted sign-in or confirmation
again. Relay retains the current and prior releases, plus the Compose image
used by the edge. Allow RAM and PostgreSQL connections for both slots during
an update. Rollback changes code and assets, not the database.

### Promote a development build to staging

For a native Ubuntu staging install, keep one PR open to `main`. Push
your branch and wait for Build, Release context, CodeQL and Build Hosted
installers to pass. No merge is needed for each test. The local operator needs
Bun, an authenticated `gh`, and an SSH alias with a verified host key and
existing noninteractive `sudo` access to the staging installation. Configure
the checkout once from the repository root:

```sh
git config --local relay.stagingHost relay-staging
git config --local relay.stagingDomain relay-stage.example.com
bun run hosted:staging
bun run hosted:staging --apply
```

The first command with Bun previews the selected run. `--apply` verifies and
ships that exact CI artifact over SSH, checks the installed domain, and uses the
normal rolling updater. Uncommitted files are not deployed. SSH keys stay on the
operator's machine. If the updater reports a schema or layout mismatch, use the
[upgrade procedure](#check-an-upgrade) or [deployment-tool maintenance](#maintain-the-proxy-and-installation-tools)
instead. Keep production on a separate release path from `main`.

### Maintain the proxy and installation tools

For Caddy, installer/Compose files, systemd units or layout changes, use the
matching **verified** package in a maintenance window:

| Installation | Command |
| --- | --- |
| Compose | `bash /path/to/new-package/install.sh --maintain /path/to/installed-directory` |
| Ubuntu | `sudo bash ./new-relay-hosted.run --maintain` |

Save any local unit or Compose changes before maintenance. The proxy and
Relay processes restart; PostgreSQL, the vault, the certificate store, the
domain and the selected application release stay in place. On Ubuntu the
replacement Caddy comes from the signed Ubuntu repository. On Compose the
`ingress` container owns the shared network namespace, so restarting Caddy
alone does not restart the slots. If maintenance is interrupted, rerun the
same command to restore the old tools before retrying. Use `--update`
separately to switch the application.

| Loopback use | Port |
| --- | --- |
| Native upstream for an existing HTTPS proxy | `1440` |
| Blue site / transfers | `1443` / `1445` |
| Green site / transfers | `1449` / `1447` |
| Active-slot private metrics | `1450` |
| Separate text workers / backup monitor | `1444`, `1446` / `1448` |

Layout 1 uses `1446` for the green site. Its ports stay unchanged until
`--maintain`; then switch the monitor to the new private scrape template.
If an existing backup monitor still uses `1446`, move it **and its scrape
target** together before sharing the host with a second text worker.

Use the [schema upgrade procedure](#check-an-upgrade) for database changes.
The installers do not adopt single-slot deployments. Public inference remains
closed; [qualified API workers](#run-with-systemd-on-linux) are configured separately.

## Build a deployment bundle

From a Git checkout of your fork, use the pinned Rust toolchain and the same
native build prerequisites as [local installation](#install-locally). With Bun:

```sh
bun run hosted:build --with-web
```

On Ubuntu 24.04 x86-64, use `bun run hosted:build --installer` to build the
matching binary and site into one `.run`. Check its printed SHA-256 against the
trusted release digest. `bash ./relay-hosted.run --check` verifies the embedded
archive and file manifest without installing. The VPS does not need Rust or Bun.

For Docker, build a paired bundle on Ubuntu 24.04 on the target architecture,
then pass the printed `bundle-*` directory and a new output directory:

```sh
bash hosted/deploy/compose/pack.sh /path/to/bundle-example /path/to/relay-compose-output
```

The [Build Hosted installers](../../.github/workflows/hosted-installer.yml)
workflow checks install, first-owner sign-in, update, restart recovery, legacy
layout migration and rollback on clean Compose stacks (x86-64 and ARM64)
and Ubuntu systemd (x86-64). It runs on
Hosted changes to PRs and pushes targeting `main` or `release/**`, on `v*`
tags, and manually. Download the checked packages from Actions artifacts.

Omit `--with-web` to build only the server. That path neither installs nor builds
web dependencies. Both paths use the repository lockfiles and work without
Desktop, Tauri, upstream CI or installation credentials. A Hosted-only Git
checkout needs `hosted/`, `shared/frontend/`, `crates/relay-core/`,
`crates/relay-hosted-device/`, `crates/relay-vault-envelope/`, `scripts/build/`,
`scripts/lib/`, `.cargo/` and the root package, toolchain and license files.
Build on the target OS and architecture with compatible system libraries.

Use the printed directory under `.build/hosted/`. Its `server/` contains the
binary with embedded migrations, example configuration, SQL grants and API
contracts. `web/`, when present, contains the built site from the same checkout.
The builder checks the web assets against the build manifest and leaves the
manifest and preview out of the bundle.
`deploy/Caddyfile` is the loopback HTTPS configuration; `deploy/monitoring/`
contains optional [edge](#off-host-outage-alerts), [worker](#private-worker-alerts)
and [backup](#backup-delivery-alerts) monitoring templates.
`deploy/backup/` contains the [database backup templates](#back-up-the-installation).
`deploy/systemd/` contains the [Linux service units](#run-with-systemd-on-linux).
`release.json` records the Git revision and whether the checkout had local
changes. Use a clean, tested revision for distribution. Before installation or
[upgrade](#check-an-upgrade), put the bundle in a new directory. On Linux compare
`sha256sum SHA256SUMS` against the digest recorded for the release, then run
`sha256sum --strict --check SHA256SUMS` in that directory. Keep the bundle read-only
at runtime; configuration, vaults and credentials go elsewhere.

- **Default site or a UI fork:** follow [local installation](#install-locally)
  with the bundled binary and SQL grants. Pass the bundle's `web/` to
  `setup-owner` and `serve` as `--web-dist`. Set the [name and logo](#name-and-logo)
  in config. Fork `hosted/web/` to change the pages; the deployed site needs no
  Bun or Vite process.
- **Separate site:** after provisioning with the matching setup UI, run
  `serve` without `--web-dist` if another process serves all pages. Keep the
  cabinet and its control API on the configured origin. At the HTTPS edge,
  use the shipped edge allowlist before any HTML fallback, or reproduce its
  setup, worker and private-probe exclusions. Use the shipped API contracts;
  a matching version prefix alone does not qualify a different web build.

## Run with systemd on Linux

After [installation](#install-locally), run the built site and API under separate
unprivileged users. Keep PostgreSQL and the HTTPS edge under their own services.
If replacing another launcher, stop it before starting these units.

1. From the verified Linux bundle, create the service users:

   ```sh
   sudo systemd-sysusers "$PWD/deploy/systemd/relay-hosted-users.conf"
   ```

2. Stage the bundle at `/opt/relay-hosted/current` (it may point to a versioned
   directory). Keep it owned by root and readable by the `relay-hosted` group.
   The group needs execute permission on directories and the server binary.
   Keep `web/` from the same release as the binary.
3. Use the existing installation settings and credentials at these paths:

   | Path | Owner and mode | Contents |
   | --- | --- | --- |
   | `/etc/relay-hosted/config.toml` | `root:relay-hosted`, `0640` | Shared configuration; site bind `127.0.0.1:1443` with the default edge ports |
   | `/etc/relay-hosted/web/db-url` | `relay-hosted-web`, `0400` | Runtime role's PostgreSQL URL |
   | `/etc/relay-hosted/api/db-url` | `relay-hosted-api`, `0400` | Inference role's PostgreSQL URL |
   | `/etc/relay-hosted/api/vault-db-url` | `relay-hosted-api`, `0400` | Vault role's PostgreSQL URL |
   | `/etc/relay-hosted/api/vault-key` | `relay-hosted-api`, `0400` | Existing 32-byte binary vault key |
   | `/var/lib/relay-hosted/vault` | `relay-hosted-api`, `0700` | [Bound vault](#private-connection-storage), with private files readable by `relay-hosted-api` |

   Make `/etc/relay-hosted` `0750` and `root:relay-hosted`. Give its `web` and
   `api` subdirectories mode `0750`, owner `root`, and the matching service user's
   primary group. Use `systemctl edit relay-hosted-web.service` to point enabled
   sign-in methods to their private files using the documented `*_FILE` variables.
   Keep these files outside home directories and the bundle; don't put secret
   values in the unit. For a site-only installation, omit the API credentials
   and enable only `relay-hosted-web.service` under the target.
4. Install and enable the units:

   ```sh
   sudo install -m 0644 deploy/systemd/relay-hosted.target \
     deploy/systemd/relay-hosted-web.service deploy/systemd/relay-hosted-api@.service \
     /etc/systemd/system/
   sudo systemd-analyze verify /etc/systemd/system/relay-hosted.target \
     /etc/systemd/system/relay-hosted-web.service /etc/systemd/system/relay-hosted-api@.service
   sudo systemctl daemon-reload
   sudo systemctl enable relay-hosted-web.service relay-hosted-api@1444.service
   sudo systemctl enable --now relay-hosted.target
   ```

   To run a second API worker, run
   `sudo systemctl enable --now relay-hosted-api@1446.service` and
   [route to both workers](#two-api-workers-on-the-same-origin).

| Action | Command |
| --- | --- |
| Start or stop the enabled Relay processes | `sudo systemctl start relay-hosted.target` or `sudo systemctl stop relay-hosted.target` |
| Show process status | `systemctl status relay-hosted-web.service relay-hosted-api@1444.service` |
| Follow logs | `sudo journalctl -f -u 'relay-hosted-*.service'` |
| Restart only the API worker on `1444` | `sudo systemctl restart relay-hosted-api@1444.service` |

An unexpected failure restarts its process after 5 seconds. A manual stop
stays stopped; there is no daily restart. `active` is process status; verify
storage readiness separately, for example:

```sh
curl -sS --max-time 3 -o /dev/null -w '%{http_code}\n' http://127.0.0.1:1444/health/ready
```

A temporary `503` is not a restart trigger. For a rolling API restart, check
that the other worker returns `200` before stopping either one. Wait for the
restarted worker to return `200` before moving to the next. The unit gives the
default 180-second drain a 210-second stop timeout. If you increase
`server.text_drain_seconds`, set a higher `TimeoutStopSec` in a drop-in for
`relay-hosted-api@.service`. Schema changes follow the [upgrade procedure](#check-an-upgrade).

## Local HTTPS qualification

Use [the Caddyfile](../deploy/Caddyfile) with Caddy 2.11.9 and a disposable or
dedicated qualification installation. Before migrating, set
`server.public_origin = "https://localhost:1440"` and
`auth.admin_rp_id = "localhost"`; keep `server.bind = "127.0.0.1:1443"`.
The origin does not change after installation. Set `RELAY_EDGE_STATE` to an
absolute, operator-only directory outside the bundle for TLS keys.

From the bundle (use `hosted/deploy/Caddyfile` in a checkout):

```sh
caddy validate --config deploy/Caddyfile --adapter caddyfile
caddy run --config deploy/Caddyfile --adapter caddyfile
```

Trust only this installation's `pki/authorities/local/root.crt` under
`RELAY_EDGE_STATE` in the test client or a dedicated browser trust store.
Caddy does not install trust automatically. For example:

```sh
curl --cacert "$RELAY_EDGE_STATE/pki/authorities/local/root.crt" \
  https://localhost:1440/api/hosted/v1/public/config
```

The edge and its upstreams bind to IPv4 loopback. Keep the ports distinct;
`RELAY_EDGE_PORT` and `RELAY_EDGE_CONTROL_PORT` override the defaults above
and must match the configured origin and control listener. `serve --web-dist`
serves the site and control API; the edge does not replace an API error with
the site. Optional workers are off unless enabled in Caddy's environment:

| Enable | Listener | Routes |
| --- | --- | --- |
| `RELAY_EDGE_TEXT_ROUTES=relay_text` | `RELAY_EDGE_TEXT_PORT` (default `1444`) | `POST /v1/responses` and `/v1/responses/input_tokens`, `POST /v1/messages` and `/v1/messages/count_tokens`, `POST /v1beta/models/{model}:generateContent`, `:streamGenerateContent` and `:countTokens`, [Gemini cache methods](#gemini-cached-contents), [image methods](#funded-image-generation), `GET /v1/models`, `GET /api/hosted/v1/requests/{id}/status` |
| `RELAY_EDGE_TEXT_WEBSOCKET_ROUTES=relay_text_websocket` | Same text listener | `GET /v1/responses` with a native WebSocket upgrade. Also set `server.text_websocket_qualification = true` for `serve-text`. |
| `RELAY_EDGE_TRANSFER_ROUTES=relay_transfers` | `RELAY_EDGE_TRANSFER_PORT` (default `1445`) | `GET /api/hosted/v1/transfer/status`, `POST /api/hosted/v1/transfer/commit`, `POST /api/hosted/v1/transfer/intake/{id}` |

Use the [worker-specific credentials and grants](#first-funded-text-request)
for text and the [vault role](#copy-desktop-api-sources) for transfers. Enabling
a route does not grant customer, model or transfer access. The text worker
receives the API bearer but not browser cookies or CSRF tokens, and cannot set
cookies through the edge. The edge preserves `Origin` and callback queries, discards client-supplied
forwarding metadata, rejects unlisted upgrades and keeps request details out of Caddy
logs. SSE uses Caddy's native flushing without `flush_interval -1`, so a
disconnected client stops the upstream read. Relay still accounts for the
request using its saved evidence; a disconnect is not permission to retry.

Public config, pricing, activity and owner sign-in method reads share a
separate limit: half the control pool (at least one, at most four), eight
waiting requests and a three-second total deadline. A full queue returns `503`
with `Retry-After: 1`.

The normal edge does not route setup or recovery. For HTTPS first-owner setup
or recovery, stop regular `serve` and Caddy. In a **private copy** of the
Caddyfile replace the `route` block with the following; keep the same loopback
bind, TLS state and HTTPS origin:

```caddyfile
route {
    @wrong_authority not vars {http.request.hostport} localhost:{$RELAY_EDGE_PORT:1440}
    error @wrong_authority 421
    @ceremony path /setup/owner /setup/recovery /api/hosted/v1/setup/* /assets/* /fonts/*
    import relay_proxy @ceremony {$RELAY_EDGE_CONTROL_PORT:1443}
    error 404
}
```

Run this private edge and the temporary owner command on the operator's machine.
Stop the private edge when the command exits, then start normal `serve` and the
unmodified Caddyfile. Do not expose either setup listener on a public address.
This recipe does not qualify a Linux host, containers or public inference.

### Two API workers on the same origin

Run one `serve` for the website, dashboard and admin panel. PostgreSQL rejects
a second `serve` for the installation before it can invalidate the owner's
session, even on another port. Use a direct or session-pooled PostgreSQL
connection for `serve`. If the lock connection is lost, `serve` exits;
configure the supervisor to restart it with backoff. Starting `serve` again
requires signing back in to the dashboard.

For local HTTPS qualification, start both API workers with the same inference and
vault credentials, configuration, and private vault directory:

```sh
zenith-relay-hosted serve-text --bind 127.0.0.1:1444 --vault-dir PRIVATE_DIR
zenith-relay-hosted serve-text --bind 127.0.0.1:1446 --vault-dir PRIVATE_DIR
```

Run each command in its own process. Set `RELAY_EDGE_TEXT_ROUTES=relay_text`
and `RELAY_EDGE_TEXT_BALANCING=relay_text_dual` for Caddy. Override the ports
with `RELAY_EDGE_TEXT_PORT` and `RELAY_EDGE_TEXT_SECOND_PORT` if needed.
Caddy distributes new requests and upgrades between workers that pass
`/health/ready`. Detection takes two failed probes (every two seconds); a
request can fail during that interval. Caddy never retries the request or
moves an open stream or WebSocket. Restarting Caddy itself drops open sockets.

With `database.max_connections = 4`, allow for up to 21 PostgreSQL connections:
5 for `serve` including its lock, plus 4 inference and 4 vault connections
per API worker. Budget separately for other workers, monitoring and operations.
Adding an API worker does not raise the shared workspace limits of 20 reserved
requests and 2 active sends.

On a planned API worker stop (`SIGTERM` on Unix, Ctrl+C in a console), the
listener closes and active HTTP work and WebSocket turns get up to
`server.text_drain_seconds` to finish (default 180; range 5–3600). Idle
WebSockets close with `1012`; their connection-local history is not portable
to the next worker. Set the supervisor's stop timeout above the drain budget.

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
For end-to-end inference, run the [HTTPS/SSE fixture](#verify) separately against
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
| `relay_hosted_websocket_connections`, `relay_hosted_websocket_connection_limit` | Occupied connection slots and the worker's ceiling. |
| `relay_hosted_websocket_upgrade_busy_total` | Upgrades refused with `429` by the worker's connection or upgrade-auth budget. |
| `relay_hosted_websocket_bridge_history_bytes`, `relay_hosted_text_requests_active` | Retained SSE-bridge input bytes and admitted HTTP/WebSocket text turns. |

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

For installer-managed blue/green, use `rolling-worker-scrapes.yml` **instead
of** `worker-scrapes.yml`. It scrapes only control and transfers through
the currently selected route on `127.0.0.1:1450`. Remove the `text`
`worker_expected` rule for the default installer, which has no text worker.
With Compose, scrape from a private monitoring process sharing `ingress`'s
network namespace; the installer does not publish port `1450`.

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

The rules page after two minutes without verified data. Scrapes 45 seconds old
or older are not evidence of recovery. Test delivery and recovery separately for
a missing worker, unavailable storage and overdue settlement.

## Install locally

1. Use a **new, dedicated PostgreSQL database**. Create three separate login
   roles: `relay_migrator`, `relay_setup`, `relay_runtime`. Grant the migrator
   `CREATE` on this database; grant the other two `CONNECT`, no schema creation,
   role membership, superuser or database ownership. Keep backups separate.
2. Copy [config.example.toml](config.example.toml) to a private operator directory.
   Set `ZENITH_RELAY_HOSTED_CONFIG` to its absolute path. Put each role's PostgreSQL
   URL in its own owner-readable file outside the website. Select the correct
   file for each command using `ZENITH_RELAY_HOSTED_DATABASE_URL_FILE`. Specify
   the role, host and database in the URL; non-loopback hosts require
   `sslmode=verify-full`. The only other supported URL option is `sslrootcert`.
   Never put passwords in TOML, shell arguments or the web bundle.
3. From the repository root, build the binary and optional web artifact:

   ```sh
   cargo build --locked --release --manifest-path hosted/server/Cargo.toml
   cd hosted/web
   bun install --frozen-lockfile
   bun run build
   ```

   On a configured Windows checkout, `bun scripts/build/cargo.mjs` can replace
   `cargo`. Passkey verification uses OpenSSL: install its development headers
   and `pkg-config` on Linux. Windows builds the locked vendored OpenSSL with
   MSVC, NASM and a native Perl (`perl` on PATH, or `OPENSSL_SRC_PERL`).
   Use the built `zenith-relay-hosted` executable for the commands below.
4. With the migrator credential, run `zenith-relay-hosted migrate`. It locks
   migrations (up to 60 seconds to acquire the lock), checks their checksums and
   creates one installation and one `setup` fence. Rerunning never changes the
   identity, origin, owner or mode.
   As the migrator apply these base grants on the same database. Run
   `psql -v ON_ERROR_STOP=1 -v runtime_role=relay_runtime -f hosted/server/runtime-grants.sql`
   and `psql -v ON_ERROR_STOP=1 -v setup_role=relay_setup -f hosted/server/setup-grants.sql`.
   Reapply the versioned grants after an upgrade.

   ```sql
   GRANT USAGE ON SCHEMA relay_hosted TO relay_runtime;
   GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations
     TO relay_runtime;
   ```

5. To provision the owner, stop the normal listener, select the **setup** credential
   and run `zenith-relay-hosted setup-owner --web-dist PATH_TO_DIST --code-dir PRIVATE_DIR`.
   Use an existing operator-only directory (Unix `0700`, Windows private ACL).
   Open `/setup/owner` on the configured origin. Enter the code from the file
   named in the terminal, create a discoverable passkey, then verify it. The
   private key stays with the authenticator. The verified public credential and
   owner assignment commit together. The command exits without opening service.
6. Select the **runtime** credential. Run `zenith-relay-hosted serve --web-dist PATH_TO_DIST`
   and open the configured origin (example: `http://localhost:1443/`). For an
   API-only process omit `--web-dist`. The normal server does not register setup
   endpoints. Open `/admin` on the **configured origin**, not the Vite preview;
   sign in with the enrolled passkey. An unknown migration, changed checksum/origin or missing service
   state is an error, not an invitation to initialize another installation.

**If setup is interrupted:** the code, registration and proof expire together
after three minutes and are not resumable. A stale code file from a killed
process cannot authorize a new one. Run the local command again: if an owner is
already bound it refuses without issuing a code. Do not drop the database or
delete a credential to retry. Keep the enrolled authenticator available.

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

### Add Google or Telegram owner sign-in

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

In **Profile → Owner security**, confirm linking a configured method using
[owner confirmation](#owner-confirmation), then confirm the account in the
same browser. `/admin/login` offers Google or Telegram only when the account
is linked and [authenticator 2FA](#require-an-authenticator-code) is enabled.
Signing in through either provider always requires an unused authenticator code.
Turning off 2FA hides both methods without unlinking them. Linking or
unlinking ends owner browser sessions and pending sign-ins.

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

Within five minutes of signing in with a passkey, open **Profile → Authenticator
app** and select **Set up 2FA**. Scan the setup QR or enter the key in your app,
then verify a code.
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
replacement. Re-enroll the authenticator and pair Desktop again if needed.
Normal `serve` has no recovery endpoint.
A [fenced restore](#fence-an-isolated-restore) cannot use this procedure to reopen.

### Check an upgrade

Use [rolling update](#update-or-roll-back) for an exact schema and compatible
install layout. This procedure applies to databases on the
[release baseline](#database-baseline) with pending migrations.

With the **candidate** binary, the current configuration and the runtime database
credential, run `zenith-relay-hosted upgrade-check` before scheduling downtime.
It reads one database snapshot and prints the installed version, target version
and ordered pending migrations. It rejects a different origin, gaps or failed
entries, checksum changes and a database ahead of the binary. It does not run
migrations, reset sessions or change the service mode.

A compatible history is only a preflight result. Rehearse the same release pair
and grants on a disposable installation before upgrading a live one:

1. Verify the candidate [bundle](#build-a-deployment-bundle) and keep the old
   server, site and configuration available. Check the target installation and
   save the candidate's preflight result.
2. Enter [maintenance](#service-readiness-and-maintenance). Drain accepted
   work while callbacks and reconciliation still run. Use a deadline based on
   the installation's request limits. If the drain cannot be verified, stop
   the upgrade; investigate unresolved sends and money movements rather than
   retrying them. Stop ingress and all Relay workers, preserving pending
   callbacks for redelivery. Record a verified [compatible recovery set](#back-up-the-installation)
   before modifying the schema.
3. Select the migration owner's credential and run the candidate's `migrate`
   once. Reapply the matching grants for each installed role as the migrator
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
Schedule daily backups with regular fulls; retain the base and WAL chain for
each advertised restore point. Align repository expiration, object versions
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

1. From **Admin → Profile → Service readiness**, enter [maintenance](#service-readiness-and-maintenance).
   Drain accepted work, preserve pending deliveries, and stop Relay workers
   and operator changes to the vault and configuration through the restore point.
   Keep PostgreSQL and the archiver running. Identify a completed base backup
   on the source timeline that precedes the point. If a vault needed seeding,
   capture the point only after a successful seed.
2. On the **same** primary, create a unique named point with the DB operator
   credential and switch WAL:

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

Add `backup-alerts.yml` to the private Prometheus `rule_files` and
`backup-scrapes.yml` to `scrape_config_files`. Scrape on the Relay host or through
a trusted private bridge limited to `/metrics` with a loopback Host header.
Retain `instance: backup`; never route the listener through the public edge.
Check `promtool check config prometheus.yml` after the change.

The monitor checks once a minute. It matches the repository history to the
primary's system ID and major version, checks the newest successful backup
on the current timeline for a manifest, and looks up the exact WAL segment
last reported archived. The WAL time is the earlier of the repository object's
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

Both alerts page after two continuous minutes unverified, including loss of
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

### Owner sessions

`serve` never accepts a setup code, inference key or customer cookie as an owner.
Each passkey sign-in uses an origin-bound, single-use challenge (two minutes,
at most 64 starts per process per two minutes and two preparing at once) and
requires user verification. The server
checks the installation, active assignment, credential and authorization epochs.
`GET /api/hosted/v1/account` reports whether a separate owner session is active
without renewing it.

### Owner confirmation

Prices, model and pool settings, notices and ordinary source changes use the
active owner session with exact Origin and CSRF. Sensitive changes listed in the
[action matrix](../../docs/hosted/HOSTED_RELAY_ARCHITECTURE.md#owner-confirmation-by-action)
also use a one-use confirmation for the exact command and session.

A verified authenticator code or a passkey sign-in without 2FA counts as
recent verification for five minutes. **Confirming an action does not extend
that window** unless a new authenticator code was verified. Outside the window,
Relay asks for a code if 2FA is enabled; otherwise it directs the owner to sign
in again with a passkey. After signing in again, review the change and submit it
yourself. A lost response can be checked using the same operation ID without
another confirmation.

Owner Overview reads `/api/hosted/v1/admin/overview/usage`: rolling 24h, 7d,
30d or All time over retained logical requests, optionally by exact public
model ID. It sums posted inference charges minus posted request credits at
request start time. Top-ups, holds, payment refunds and supplier expense are
not charges. Refresh reads one snapshot, without running providers or extending
the owner session. The runtime role cannot invoke the private aggregate or
read its source tables directly.

Owner Usage reads `/api/hosted/v1/admin/usage/requests`, `/errors` in the same
family, and `/requests/{id}`. Requests and Errors use 32-row pages, a rolling
seven-day default, or exact UTC bounds copied from an Overview interval.
Continue with `next_before` and the same bounds and filters. Bounds stay fixed;
settlement and error membership are read live. Errors distinguishes execution
outcome from pending settlement, missing final usage and unposted corrections.
Stage, origin, category, severity and code filters match the same retained
observation. The list shows the latest match. Detail keeps observations separate
from the dispatch timeline, posted charge and physical supplier valuation. An
HTTP status is not proof of fault, and a permit is not proof of delivery. These
reads require the owner session and do not touch its idle timer.
When sign-in is required, successful owner verification returns to the same
Usage view or request detail with its filters. External destinations and other
unrecognized return paths fall back to Overview.

Request diagnostics are allowlisted observations, with one record per request
and code and a cap of 262,144 rows per installation. They expire 30 days from
request start. A bounded background writer can drop observations on timeout or
capacity pressure. This never authorizes another send or replaces terminal
evidence and journal entries. Absent observations mean unavailable detail.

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
clearing cookies. Standalone `serve` invalidates sessions on restart.
Installer-managed slots share a private browser session key; logout, expiration,
owner recovery and restore revocation still apply. Unfinished proofs do not
move between slots, and the retiring slot cannot issue a new session.

### Owner operations

**Profile → Operations** reads the last saved passes of the projection
cleanup jobs and the `serve-text` request reconciler. A reconciliation pass
becomes stale after 20 seconds; a cleanup pass after 90 seconds. A successful
pass is not proof that all holds are closed or that inference is ready.
The page does not monitor provider refresh, payment processing or backups.

Recent events keep up to 128 failure groups or recovery events per job and
expire 14 days from their first observation. A repeated failed pass extends its
group until a recovery, a known gap or expiry. The page flags known gaps and
never treats empty history as a healthy result. A failed or stale reconciliation
calls for checking the text process, database connectivity and grants using the
safe process error. Fix the underlying failure before restarting the worker;
manual `reconcile-text` does not count as a worker observation.

A failed observation write cannot change the outcome of a cleanup or
reconciliation pass.

#### Temporary diagnostics

In **Profile → Operations → Temporary diagnostics**, enter one in-progress
request ID from **Usage** or `X-Request-Id`, choose a reason and set the duration.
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

Closed metadata is visible for 14 days, request events expire 30 days from
request start, and the private audit lasts 180 days. Stop commits independently
of the audit sink; cleanup retries a missing closure audit. The list shows up to
12 recent captures; new captures are refused at 1024 retained start records.

### Restricted customer sign-in

1. Bind the owner first. Apply the current migrations and [runtime grants](runtime-grants.sql).
   On HTTPS, configure [Email](#enable-email-sign-in) or one or both methods
   under `[customer_federation]`. The methods can coexist.

   | Method | Exact redirect path on `public_origin` | Private client secret file |
   | --- | --- | --- |
   | [Google web client](https://developers.google.com/identity/openid-connect/openid-connect) | `/api/hosted/v1/auth/customer/google/callback` | `ZENITH_RELAY_HOSTED_CUSTOMER_GOOGLE_SECRET_FILE` |
   | [Telegram Login in BotFather](https://core.telegram.org/bots/telegram-login) | `/api/hosted/v1/auth/customer/telegram/callback` | `ZENITH_RELAY_HOSTED_CUSTOMER_TELEGRAM_SECRET_FILE` |

   Register separate clients from the owner methods, keep their client IDs and
   the customer realm UUID stable, and keep the secret files outside the site.
   Keep Telegram's RS256 signing. Relay requests `openid` from Telegram and
   `openid email` from Google. Relay uses `sub` as the identity and does not
   store the returned email.
2. Give `serve` a separate cryptographically random 32-byte binary file at
   `ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE` (Unix `0600`, Windows private ACL).
   Back it up separately from PostgreSQL. It binds the registration and protects
   case-sensitive subjects; do not replace it or reuse the vault key. A changed
   registration/key cannot silently take over earlier subjects. Omit both login
   sections to disable customer sign-in and reads on that process.
3. In setup, a tester opens `/login`, completes sign-in and shares the displayed
   review ID with the owner through a trusted channel. It expires in ten minutes,
   proves no authority by itself and has no wallet. In **Overview → Service
   readiness** (`/admin/operations/setup`), enter the IDs for this run (up to
   16) and confirm the change. Qualification lasts at most 24
   hours and enables only these identities.
4. Each approved tester signs in again with the reviewed identity to see
   their USD balance at `/app/overview`. To add a method to the same cabinet,
   use **Profile → Account & security** within ten minutes of signing in. Choose
   **Link email** or **Sign-in methods** for Google or Telegram. Sign in at the
   provider and confirm the link in Relay. A linked
   identity uses the same wallet, API keys, scope and authenticator policy.
   Do not submit a separate review for the identity you intend to link; Relay
   rejects active reviews and proofs already bound to another cabinet. Open
   **Profile** for name changes, 2FA and sign-out under **Account & security**.
   Browser sessions are listed below. Sessions
   last up to eight hours, with a 30-minute idle limit and up to eight per
   customer. Restarting `serve` invalidates browser cookies; API keys and wallet
   history are independent. Use **Enter maintenance** before changing testers.

#### Enable email sign-in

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

The owner checklist reads the matching schema, current owner session and
scope-bound test approval. It does not run probes. A test listing or sandbox
checkout is not public-launch evidence.

**Enter maintenance** requires [owner confirmation](#owner-confirmation) for the current revision.
It needs no healthy provider or recent backup. New registrations, inference,
key issuance and funding stop; already sent requests and accepted payments
still reconcile. Registered testers can sign in and read their own history
until the original approval expires. An isolated restore grants no such access.
Use `/login?review=1` to get a review ID instead of a session while preparing
the next approval. Unaccepted quotes cannot carry into the new scope.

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
and [payment worker grants](payment-grants.sql). `ZENITH_RELAY_HOSTED_REFERRAL_BPS=500`
enables new invitations with a 5% base rate; the default `0` disables new invitations.
Open the invite link or enter its code before the first sign-in that creates the
customer workspace. Existing accounts cannot add or change an invitation.

- The first confirmed live top-up of $10 or more earns the new customer 5% as API
  credit, capped at $15. A partner link can set 7–10% instead. Test top-ups earn neither bonus.
- The inviter's rate is fixed per payment: 5% initially, 7% at $500, 10% at $2,000
  in net top-ups past the seven-day hold. The owner can grant the partner tier.
  Earlier calculated rewards are not redeemable; their live net top-ups count toward tiers.
- After seven days, available rewards can move to the API balance with no minimum.
  API credit cannot fund a cash refund. Refunds reduce both bonuses and disputes
  freeze the affected reward. A shortfall after redemption offsets future partner
  earnings, not personal deposits.
- External withdrawals start at $50 and wait for the weekly slot (Monday,
  12:00 UTC). Enable a method and bind an opaque recipient ID in
  **Admin → Referrals**. The customer reviews the fee and date. The owner confirms
  each decision, sends the payout outside Relay and records its
  external operation UUID. Use the payout ID to reconcile the transfer before
  retrying or reopening a restored installation. Only release a reservation once
  nonpayment is confirmed.

Hosted checkout is sandbox-only. To fund the program with real payments, qualify a
live adapter for confirmed credits and cumulative refund/dispute evidence in the
isolated payment worker. No card numbers or wallet addresses are stored for payouts.

Customers can enable authenticator 2FA in **Profile → Account & security** within ten
minutes of signing in. Setup shows a QR and a single-use recovery code. After
OIDC, an enabled account must supply an unused authenticator code or recovery
code before receiving a browser session. Enabling or disabling 2FA ends
other browser sessions, without changing API keys. Keep the customer digest
key with the installation’s protected backup material: a separate derived
key seals the authenticator secrets. Recovery requires the identity provider
and the saved code; support cannot read or regenerate it.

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

**Profile → Browser sessions** links to closure support when `[policies].support` is
configured. The customer should save their receipts and request any refund
separately before losing access. Only close after verifying the customer's
request. The support link does not perform an account change.

### Customer API keys

An approved tester opens **API keys** from Overview, enters a name and selects
**Create key**. Copy the secret before closing the result. Reloads and retries
return only masked metadata; the server keeps a one-way verifier. If a client
loses the issuance response, look up the same `operation_id` using `GET /keys`.
Reissue creates a replacement without revoking the original; migrate the client,
then confirm revocation of the old key. Signing out does not revoke a key.

**Pause** blocks new requests without interrupting dispatched work. **Enable**
restores the same valid key, with its history intact. Revoked and expired keys
cannot be enabled.

Each qualification allows 32 issuances per workspace and authorization epoch,
including replacements.
Keys cannot outlive that specific approval or extend the key they replace.
Suspension and revocation block subsequent credential checks. Neither owner
sessions nor inference keys can manage a customer's keys.

### In-app service notices

In `/admin/notifications`, create, edit or discard a draft. To send a saved
revision, choose **Send**, then **Confirm sending**. The server atomically records one inbox item
per already enrolled, eligible customer in the current qualification scope
(at most 16); if nobody is eligible, the draft remains unpublished.
Later sign-ins cannot add recipients. Published content is immutable, and the
owner sees the fixed recipient count, not customer identities or read activity.

The customer bell refreshes when opened or when returning to the page. **Mark as
read** applies only to the displayed unread items in that recipient's inbox.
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

### Private connection storage

Use a fourth, separate unprivileged `relay_vault` login with `CONNECT`.
Apply [vault-grants.sql](vault-grants.sql) with `psql -v ON_ERROR_STOP=1 -v vault_role=relay_vault -f hosted/server/vault-grants.sql`
as the migrator. Never grant these rights or mount the key/data directory in
the public web process.

1. Create an empty, private directory **outside the site, Desktop and key
   directories** on a local persistent filesystem. Provide a cryptographically
   random **32-byte binary** key in a separate private file, not hex or a
   passphrase. Unix: directory `0700`, file `0600`; Windows: restrict both ACLs
   to the operator/service identity. Do not use links or reparse points.
2. Select the vault role's DB credential, set `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`
   to the absolute key path and run `zenith-relay-hosted vault-check --vault-dir ABSOLUTE_PRIVATE_DIR`.
   The first run binds an encrypted installation marker to PostgreSQL. A repeat
   checks the marker and key; a missing bound marker or wrong key fails instead
   of initializing a replacement. No connection is imported by this command.
3. To provision a static qualification source, generate an operation UUID and
   a separate source UUID. Use the vault login with **one** explicit route:

   ```sh
   zenith-relay-hosted vault-provision --operation OP_UUID --source SOURCE_UUID --provider-file PRIVATE_KEY_FILE --proxy-file PRIVATE_PROXY_FILE --vault-dir PRIVATE_DIR
   ```

   For a direct route replace `--proxy-file PRIVATE_PROXY_FILE` with `--direct`.
   Use absolute private paths. Supply the exact synthetic bearer and the selected
   HTTP(S) proxy, including its authentication, without trailing newlines.
   Both slots and the receipt commit together or neither is visible. After a lost
   acknowledgement repeat the same command with the original IDs and inputs.
   A matching receipt confirms the original import; it does not undo later changes
   or revive revoked credentials. Different input or an existing source conflicts.
   A revoked proxy makes a proxied source ineligible rather than turning it direct.
   No provider request, pool membership or retail offer is created here.
4. The private worker API stores provider and proxy secret slots separately.
   Each write protects up to 64 KiB with ChaCha20-Poly1305, authenticating
   installation, slot, purpose, revision and generation. A synchronized,
   no-overwrite file publication precedes the PostgreSQL reference commit.
   A stale revision cannot overwrite a later write or a revocation. Failed
   commits leave the prior binding intact; collection uses a database lock and
   removes only unreferenced generation files. The authenticated frame enters
   [database recovery](#back-up-the-installation) with its reference; the key
   stays outside PostgreSQL. No automatic collection or live key rotation is enabled.

In **Admin → Connections → API sources** (`/admin/connections?tab=api`), the owner
can see saved sources before admitting them to a pool. **Proxies** shows existing
source bindings, set when adding or copying a source. **Trash** lists recoverable
sources separately from revoked keys, which remain in **API sources**. Search and
state filters apply to the current page. Source cards show model checks for the
current tester scope and credentials. Reads make no provider requests and return
neither provider secrets nor proxy URLs. **Accounts → Check file** inspects a
Desktop Zenith export in the browser. Linked sign-in methods appear in one
row with the Desktop selection marked. This does not upload or activate OAuth
sessions. Open password-protected `.age` exports in Desktop. Provider account
sign-in and quota automations are not enabled in Hosted.

These storage operations are not routes for reading credentials. Backup-aware
retention and a cross-host restore drill remain gates before admitting real
credentials.

### Pair a Desktop

1. In **Admin → Connections → API sources → Desktop → Paired devices**, enter a device name.
   Connections are included; **View overview**, **View request history** and
   **Change pool membership** are independent and off by default. Paste the invitation into
   **Relay Hosted → Settings → Review server** on the intended computer within five minutes.
2. Check the displayed origin and installation ID. Copy the approval code from
   that computer into the same invitation in the admin panel. Review the
   permissions again and approve access.
   Each invitation, approval or revocation requires [owner confirmation](#owner-confirmation).
   Keep at most 16 pending or active devices.
3. Select **Check access** in Desktop Settings. The grant lasts 24 hours;
   sections without approval do not read server data. Overview shows rolling
   24-hour, 7-day or 30-day
   totals and speed from measured streams. Pool readiness and in-flight
   activity are current snapshots, independent of the selected period.
   Usage filters by period, exact model and
   execution status; up to 32 rows per page, with a 15-minute pagination
   window. Refresh to start a new window. No customer IDs, API keys, provider
   prices, raw errors or billing are returned to Desktop.
4. **Revoke access** on the server to reject subsequent reads immediately.
   **Forget on this computer** in Settings removes only its saved pairing. Pair again with
   a new invitation after expiry, revocation, or a change of destination or
   permissions. Existing connections-only grants do not gain additional access.

Use the server's exact HTTPS origin (HTTP is accepted only for loopback).
The invitation contains public IDs; the return code identifies the native
device's verifier, not its credential. Neither can be used as a bearer. The
web runtime stores no device secret and needs no vault permission for pairing.
Overview charts use the series endpoint. Older servers show only the summary
values they support.
See the [control API contract](openapi.yaml).

### Change pool membership from Desktop

1. In **Relay Hosted → Pool**, select **Add to pool** or **Remove from pool**.
   Adding requires an enabled source outside the pool with at least one current
   model check. Saving or copying a source does not admit it.
2. Paste the five-minute code into **Admin → Connections → Desktop → Pool review**.
   Review the device, source and exact models, then confirm the change.
   Changing those inputs or revoking the device invalidates an unconfirmed code.
3. Refresh Pool in Desktop to see the acknowledged membership. Adding
   admits the latest eligible check per model; it leaves prices, model blocks
   and publication unchanged. Removing stops new work and lets dispatched work
   finish. The key and proxy stay saved. To add the source again, resume it in
   the owner panel and run fresh checks.

### Copy Desktop API sources

The copy requires the configured HTTPS origin. Apply the current
[runtime grants](runtime-grants.sql) and [vault grants](vault-grants.sql) after
migrating. On the same host, start a separate worker with the vault role's
`ZENITH_RELAY_HOSTED_DATABASE_URL_FILE` and `ZENITH_RELAY_HOSTED_VAULT_KEY_FILE`:

```sh
zenith-relay-hosted serve-transfers --bind 127.0.0.1:1445 --vault-dir ABSOLUTE_PRIVATE_DIR
```

At the TLS edge route only `GET /api/hosted/v1/transfer/status` and
`POST /api/hosted/v1/transfer/commit` to that loopback port. Pass `Authorization`
through unchanged; don't rewrite paths, retry the POST, or log bodies or
authorization. Keep the listener and vault private. Leave the browser preview
and confirmation routes on `serve`.

1. In Desktop Connections, choose **Copy API sources to the server**, select up
   to eight sources, and review their server, API endpoints and routes. In
   **Admin → Connections → API sources → Desktop → Desktop source copy**, paste
   the review code or drop the `.txt` from **Save review file**. Select **Review source**.
   It contains no key or proxy credentials. A conflicting row does not block
   review of the others.
2. For each eligible row, select **Approve one copy** and confirm it.
   Preview does not approve any copy. Each grant
   expires within ten minutes or when the pairing ends, whichever is earlier.
   Retry the same review after a lost reply; it does not extend the grant.
   **Cancel approval** withdraws that copy without revoking the pairing. If
   Desktop already saved it, the panel reports the committed result instead.
   Start a new Desktop review after cancellation or expiry.
3. In Desktop, check and confirm each approved row with **Copy to server**. Desktop
   verifies its current source matches the review before sending it. If the
   result is unknown, use **Check server result** for the same operation;
   a committed receipt can be read for seven days without sending the key again.
   Use **Check result** in the admin panel to update the Connections list.

Each copy saves a native Responses source with a canonical `/v1` endpoint and
its assigned proxy (including credentials), or an explicit direct route. Local
sources are unchanged. The destination appears in Connections outside the pool;
the copy does not discover models, publish prices or prove reachability.
Qualification uses the exact reviewed route and never drops an imported proxy.
Sources using the same Desktop proxy in one pairing share one protected server
proxy. The first copy uploads it; subsequent copies verify and reuse the exact
saved configuration. Different proxy credentials cannot share a binding.
Removing one source does not revoke the other bindings. Older review codes keep
their individual proxies.

### Add an API source in the admin panel

With the same HTTPS transfer worker and grants, route
`POST /api/hosted/v1/transfer/intake/{operation_uuid}` to that worker. Pass
`Origin` and `Authorization` unchanged, limit bodies to 3,073 bytes, and disable
body/credential logs and POST retries. Keep `/api/hosted/v1/admin/*` on `serve`.
Then set `web_api_intake = true` under `[server]` and restart `serve`.
After applying current migrations, reapply [runtime grants](runtime-grants.sql).

1. Open **Connections → API sources → Add API connection**. Enter the
   label, provider endpoint (`/v1` for Responses, `/v1/messages` for Claude,
   `/v1beta` for Gemini), provider key, and direct or proxy route.
   **Proxies → Add API source with proxy** requires a proxy URL. Include any
   proxy authentication in the write-only URL.
2. Select **Save**. Approval covers this operation and its
   exact upload for two minutes in the current session. The transfer worker
   stores the key, any proxy and the receipt together. A lost reply can be
   checked in the same browser tab without resending credentials. **Cancel
   save** closes a pending upload without accepting a late upload. If the
   worker already saved it, the dialog reports the saved connection instead.
   Expired pending permits are removed by the web server's maintenance loop.
3. Use the pencil on the saved card for [automatic discovery and model checks](#check-a-model-in-the-admin-panel)
   in local HTTPS qualification.

### Check a model in the admin panel

Apply current migrations and the runtime and qualifier grants. On a local
HTTPS qualification installation set `web_model_checks = true` under `[server]`.
Run `zenith-relay-hosted qualify-text --watch --vault-dir PRIVATE_DIR` under the
separate qualifier login with the vault settings below. The worker has no
HTTP listener. Keep the installation's [outbound approval](#direct-https-outbound-approval).
An external proxied destination is still unsupported.

The worker reads each enabled web-saved API connection's catalog after saving,
then at most once per 15 minutes per source. To restrict discovery to specific
connections, set `catalog_refresh_sources` to their UUIDs. The schedule persists
across restarts. **Models** shows the current list and warns if a refresh fails.
A failed read keeps the previous snapshot until expiry. The snapshot holds up
to 128 IDs for up to an hour and is hidden when its route or scope stops matching.

In **Connections → API providers**, use a web-saved connection's pencil and open
**Settings → Check model**. Enter the exact upstream ID and reviewed input/output charge
bounds, then select **Run check**. These bounds are not a context window.
The worker reads the saved route's catalog and, if the exact model is present,
sends one short JSON request using that route's protocol. The output cap is the
smaller of the approved limit and 64 tokens (2,048 for Gemini, including thinking).
The catalog does not verify models, admit them to the pool or publish prices.
The qualifier checks the approving session, scope, connection and credential
revisions before dispatch. An interrupted check is never sent again
automatically; reopen **Settings** to read the result. For this path the closure
bound is 65 seconds and evidence lasts at most one hour within the active scope.

A verified model stays outside the pool until separately admitted. To offer
it to testers, set prices and publish from **Pool**.

### API source lifecycle

In **Admin → Connections**, changes use the owner session. Only permanent
removal requires [owner confirmation](#owner-confirmation):

| Action | Result |
| --- | --- |
| **Pause** / **Resume** | Stop new permits and checks, or resume after draining. Membership and current evidence are retained. |
| **Actions → Remove from pool** | Pause and remove all admitted bindings for this source. Keep the key and proxy; previous checks no longer authorize the source. |
| **Actions → Move to trash** | Keep the key and proxy for recovery. Exclude the source from routing and checks. |
| **Restore outside pool** | Return to Connections paused, without previous membership or check authority. To serve again, resume, qualify a new binding, admit it in **Pool → Members**, and set its purchase rates. |
| **Delete permanently** | From trash, after all work drains, revoke this source's provider key and proxy slots together. The source cannot be restored or reused; receipts and historical accounting remain. |

Use **Refresh status** to reread draining work. Accepted requests still settle
at their original rates. A compatible admitted supplier can serve the same
published offer; if none remains, the offer is unavailable until qualified,
priced supply returns. Lifecycle changes do not create or reprice an offer.
After a lost response, **Check result** reads the exact revisioned receipt
without repeating the action.

Removal revokes live vault references, not the credential at its issuer.
Unreferenced ciphertext remains subject to private vault cleanup and backup
retention. Reapply later removals on an isolated restore before any cutover.

### Pool members and activity

In **Pool → Members**, choose **Add member**, select the verified connection
and model, and confirm. Open the card's pencil, turn individual
admitted models on or off, then select **Save**. **Settings**
holds pause, resume and removal for the whole connection. Price and publication
changes stay in **Pool → Models**.

A disabled model cannot get a new dispatch permit on this source. Already
dispatched requests keep their original accounting. If another eligible supplier
remains, the existing offer stays available at the same price; otherwise it is
unavailable until qualified supply returns. Settings apply to the exact model ID
and survive a new check or readmission of the same source. Re-enabling a model
does not admit, qualify or publish it. If the settings changed elsewhere, review
the refreshed list; if a reply was lost, **Retry** checks the same command.

In **Pool → Members**, open **Pool rotation settings**. **Automatic** uses the
lowest-cost eligible connection. **Round robin** cycles through ready connections
in the saved order, while **Primary & reserve** takes the first ready connection.
These ordered modes do not compare purchase costs. Reorder by dragging or using
the arrows, then select **Save**. New holds pin the committed rotation
revision. A policy change does not reprice or restart work.

Round robin tracks selections per model in the qualification worker. A restart
resets the cursor; multiple processes do not share a global turn order.

The board shows outstanding dispatches on the actual serving connection. It can
briefly show work draining on a removed member, and never predicts the next one.
Rotation and model flags save with the owner session and CSRF.

### Model display order

In **Pool → Models**, use the group and model handles to move a whole
publisher group or move a model within its group. A focused handle accepts
arrow keys, Home and End. **Reset order** restores discovery order for groups
and models. Collapsing a group is local. The order also applies to the customer's
**Models**, **Status** and `GET /v1/models` after access filtering. Hidden models
retain their positions. Order does not change tariffs, grants or execution.

With the migration credential, run
`zenith-relay-hosted import-catalog-publishers --file REFERENCE.json` to
replace the publisher projection from a trusted local Relay reference catalog.
It accepts the same JSON as Relay's metadata parser; a minimal example is
`{"openai/example-model":{"name":"Example model"}}`. The file must be at most
64 MiB. Only model IDs and publisher IDs are saved. Unmatched models appear
in **Other**; a reference import does not discover or publish models.

### Wallet credits

A local qualification checkout lets named testers review a
USD top-up, confirm it once and recover the same payment from **Balance**. The
server saves the amount, fee and quote before a separate worker can claim the
invoice. A lost merchant reply is resolved by lookup; a browser return never
changes a wallet.

**Continue payment** in Balance opens the original invoice
after a fresh lookup by the same merchant. An accepted quote need not still be
valid. A paid, closed, expired or unverified invoice gives no checkout link.
Reopening takes no invoice slot and creates no payment or wallet posting.

In **Admin → Payment methods** (`/admin/payment-methods`),
choose from the sandbox profiles installed by the private payment worker.
A new installation has none. Add a merchant connection, select and order its
methods, and choose who pays the fee from the adapter's supported options.
Set the USD minimum, quick amounts, custom entry and open-invoice limit.
**Save draft → Check draft → Publish** is explicit; the check applies to the
saved revision for ten minutes. Methods with no eligible amounts stay in the
draft but are omitted from checkout. Publication and disabling require
[owner confirmation](#owner-confirmation). Changing an accepted term
retires the old method ID for new confirmations; accepted invoices retain their
amounts and binding. Reordering unchanged methods or changing the open-invoice
limit keeps their existing quotes.

A personal workspace starts with an empty USD wallet. The private payment
worker accepts a paid invoice only through its configured verifier. The
accepted invoice fixes the wallet and credit; the event must match its merchant
binding, reference, payable amount and currency. Posting, balance update and
receipt commit together. Redeliveries return the original receipt, including
after a restart. A mismatched or unverified event never credits another wallet.

Reapply [runtime](runtime-grants.sql) and [payment worker](payment-grants.sql)
grants after upgrading. A local sandbox worker registers the methods for its
provisioned merchant binding using [`register_sandbox_profile`](src/payments/registry.rs).
For supported handoffs, implement `checkout_origin` and `reopen` and poll
[`resume_next`](src/payments/checkout.rs) independently of invoice creation.
Return a link only for the original invoice under its accepted terms. The
worker checks the exact HTTPS origin; the web process cannot reach the merchant
or reconcile a credit. The handoff expires after six seconds in an unlogged
exchange, is consumed on read, and never enters history. Exclude data in
`relay_hosted.checkout_resume_checks` from logical backups and omit SQL
parameter logging for payment queries. The signed sandbox adapter exists only
in tests.

#### Voluntary refunds

In **Balance → Payment history**, a tester can request part or all of a
credited sandbox top-up in whole USD cents, excluding the processing fee.
Each payment has at most one open request. The request does not affect the wallet.
In **Admin → Profile → Refunds** (`/admin/payments`), approve or decline the
case with [owner confirmation](#owner-confirmation). Approval reserves the amount only
if both the payment's remaining refundable credit and the wallet cover it.
Balances separate inference and refund reserves.

The [private refund adapter](src/payments/refunds.rs) submits a claimed refund
using its durable ID and the original invoice and merchant binding, even if
the payment method has since been disabled. After a lost reply or restart,
page `pending_lookups` and reconcile the same ID rather than submitting again.
Verified success consumes the reserve and posts a refund receipt; a verified
final refusal releases it. An unconfirmed result keeps the reserve, including
in maintenance. The browser cannot call the merchant or post the outcome.
Real merchants, non-USD settlement, fee refunds and disputes require qualification.

### First funded text request

The [text worker](inference.openapi.yaml) serves the models the owner publishes
to the current named testers. Nothing is seeded. The web process cannot read a
provider credential, run a model check or send inference.

Text HTTP bodies (including Gemini cache writes) and WebSocket creates allow
up to 4 MiB of UTF-8 JSON, before and after normalization. Oversize HTTP
requests return `413 relay_request_too_large` before a hold. The active key's
`GET /v1/models` lists each published `max_input_bytes` and `max_output_tokens`.
These limits are independent of the model ID length and the provider's context
window. Existing offers retain their reviewed limits.

1. Save a synthetic source as above and approve a tester scope in
   `/admin`. Create separate `CONNECT`-only qualifier and inference logins.
   As the migrator, apply [qualification-grants.sql](qualification-grants.sql)
   with `psql -v ON_ERROR_STOP=1 -v qualification_role=relay_qualifier -f hosted/server/qualification-grants.sql`
   and [inference-grants.sql](inference-grants.sql) with
   `psql -v ON_ERROR_STOP=1 -v inference_role=relay_inference -f hosted/server/inference-grants.sql`.
   Select each command's own credential using `ZENITH_RELAY_HOSTED_DATABASE_URL_FILE`;
   both workers also need `ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE` and the vault key file.
2. With the qualifier login, run `zenith-relay-hosted qualify-text --print-scope`.
   Prepare a review file using that scope, the source UUID, a fresh operation UUID
   and the actual model ID and limits from your local synthetic provider. Example shape:

   ```json
   {
     "id": "<new UUID>", "scope": "<printed UUID>", "source": "<vault source UUID>",
     "source_label": "Text fixture", "endpoint": "http://127.0.0.1:9100/v1",
     "model": "<exact upstream ID>", "provider_revision": 1, "proxy_revision": 1,
     "uses_proxy": true, "max_input_bytes": 40000, "max_output_tokens": 30000,
     "tokens_per_byte": 1, "overhead_tokens": 0, "close_after_s": 65, "valid_for_s": 3600
   }
   ```

   The sizing values are the operator-reviewed charge bound, not a measured context
   window. `max_input_bytes × tokens_per_byte` must be at most 4,194,304;
   overhead is added separately. For a source that never had a proxy, use `false` and revision `0`;
   after revocation, use the actual tombstone revision. For local fixtures use
   literal loopback HTTP endpoints and optional loopback HTTP proxies. For
   direct HTTPS see [outbound approval](#direct-https-outbound-approval). Store no
   secrets in the profile.
3. Run `zenith-relay-hosted qualify-text --profile REVIEW.json --vault-dir PRIVATE_DIR`.
   It reads the source's catalog and sends one short native text request through
   the selected route. A missing model, unusable proxy, incomplete usage, stale
   credential or expired scope cannot add inventory. Repeating the identical completed
   operation does not send again; an unconfirmed send is not retried. The check is
   operator work, never a customer request or charge.
4. Open **Pool → Members** at `/admin/pools` and add the verified model.
   In **Pool → Models** (`/admin/pools?tab=models`), open the model, select a source and save its **Purchase prices**
   for input, cache reads and output (USD per million tokens). Under
   **Connections → API providers**, the pencil opens **Models**. Use the
   switches and **Save** to allow or block new requests on that source.
   **Prices** edits admitted models; **Settings** contains the purchase limit.
   The **API default markup (%)**
   shown once in that dialog applies across the connection's models. A blank
   default makes no proposal; explicit zero proposes the purchase price.
   - **Fixed prices:** complete all three selling rates and save them. **Tariff
     templates** fill missing rates by variant, model, publisher, then installation
     default. Apply the result to a draft before publishing.
   - **Use API defaults** or **Model markup:** choose **Review prices**. The
     server takes the highest resulting price per component across admitted
     sources with compatible sizing and complete proposals. A model markup
     replaces, not adds to, the source default. If the inputs change, review again
     before publishing.
   - **Publish to testers** applies the reviewed rates across the scope. The
     model needs at least one admitted, compatible, currently checked source
     with purchase prices. Losing one source does not remove the listing if
     another qualifies. A warning about selling
     below purchase cost does not block publishing. Customers see only selling
     prices. Reductions affect new admissions only. The last published prices
     survive suspension and a new tester approval; immediate increases are
     rejected. Republishing unchanged terms still needs current supply. Direct
     publication of one model or a reviewed publisher batch uses the owner
     session.
   - **Schedule price increase** and **Schedule model removal** take a UTC date,
     time and private reason. Review the current and proposed terms and the
     affected counts, then confirm at least 24 hours before
     activation. Only one change can be pending per model. Models shows it
     alongside the effective terms; enrolled recipients get an inbox notice.
     **Cancel scheduled change** can be used before the deadline and
     replaces the notice. If confirmation loses its response, **Check result**
     checks the same receipt without starting a new operation.
   - **Sources and backup:** API offers serve from eligible APIs. A qualified
     subscription offer can use only explicitly approved backups, after fresh
     quota exhaustion, within the source purchase cap and the held selling rates.
     See [subscription fallback](../../docs/hosted/HOSTED_RELAY_ARCHITECTURE.md#paid-api-fallback-for-subscription-offers).
   - **Suspend model** immediately blocks new admissions and dispatch permits.
     Select a reason and confirm. The suspension and an in-app
     notice to the currently eligible, enrolled testers commit together. It
     supersedes a pending change for the model. The
     reason stays in the owner audit. Queued work that was not sent releases its
     hold; sent work settles at its saved tariff. Republishing will not revive
     a queued request from before the suspension.
5. With the inference login, run `zenith-relay-hosted serve-text --bind 127.0.0.1:PORT --vault-dir PRIVATE_DIR`.
   It can start with an empty catalog and does not need a restart after publication.
   A tester sees effective prices on `/app/models`; their bearer key lists available
   IDs at `GET /v1/models` on the worker. These are reads, not provider probes.
   Changing a credential or proxy invalidates the old observation even if the
   connection later returns to direct mode. Do not expose this listener publicly.

At the scheduled time, new admissions cannot use the old terms even if the
activation worker is late. A price increase preserves existing holds; a removal
also fences dispatch for held but unsent work. Timed activation does not grant
tester access or enable a suspended model.

Clients use the method matching their model's `wire_api` in `GET /v1/models`:

| Model `wire_api` | Text method | Relay key header | Output limit |
| --- | --- | --- | --- |
| Absent | `POST /v1/responses` | `Authorization: Bearer …` | `max_output_tokens` |
| `messages` | `POST /v1/messages` | `Authorization: Bearer …` or `x-api-key` (not both) | `max_tokens` |
| `gemini` | `POST /v1beta/models/{model}:generateContent` | `x-goog-api-key` | `generationConfig.maxOutputTokens` |

All three methods accept full text history and system instructions. For
Responses, pass the history in `input` and keep `store: false`. Replay supported
assistant messages unchanged, including `incomplete` items and `refusal` parts. Claude requires
`anthropic-version: 2026-10-21`. The [inference schema](inference.openapi.yaml)
lists the accepted fields. Relay keeps the provider's JSON and SSE format and
does not send the client's key upstream. See
[OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create),
[Claude Messages](https://platform.claude.com/docs/en/api/messages/create) and
[Gemini Generate Content](https://ai.google.dev/api/generate-content).
Set `stop_sequences` for Claude or `generationConfig.stopSequences` for
Gemini (up to five) in JSON or SSE requests. Claude reports the matched
`stop_sequence` in the message or final `message_delta`; Gemini uses `STOP`
for both natural and custom stops. An empty array sets no custom stops.
Claude text blocks can be replayed with `citations: null` or `[]`;
`cache_control: null` sets no breakpoint.
For Gemini JSON, SSE and token counting, replay the original model text
parts in order, including `thought` and
[`thoughtSignature`](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures).
Claude responses include a diagnostic [`request-id`](https://platform.claude.com/docs/en/api/errors#request-id),
also returned as `request_id` in errors. Use `X-Request-Id` when present to
check accounting status.
Qualify a native source before publishing a model with its method.

**Input token counts.** For models with `count_tokens: true` in `GET /v1/models`,
use the same key and version headers as for generation. The full JSON body
must fit 4 MiB and the published `max_input_bytes`.

| Native method | Text input | Result |
| --- | --- | --- |
| [POST /v1/responses/input_tokens](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) | `model`, full `input`, optional `instructions` | `object: "response.input_tokens"`, `input_tokens` |
| [POST /v1/messages/count_tokens](https://platform.claude.com/docs/en/api/messages/count_tokens) | `model`, `messages`, optional `system` | `input_tokens` |
| [POST /v1beta/models/{model}:countTokens](https://aistudio.google.com/api-reference/tokens/count-tokens) | Text `contents`; for system instructions use `generateContentRequest` with `model: "models/<id>"`, `contents` and `systemInstruction`. No `cachedContent`, tools or media. | `totalTokens` |

Counting creates no generation, cache, charge or receipt. Admission is paced to
one start per second per workspace and per source across all workers. Follow
`Retry-After` on 429. Retry a 503 with backoff: Relay did not contact the provider.
A 502 disables automatic retries.

The database operator verifies counting with text and system instructions on
the exact source and model (both request forms for Gemini). Record the
inventory item, purchase revision, workspace, check time and expiry (up to
24 hours) in `text_count_checks`. The latest observation can withdraw support
with `supported=false`. Generation checks do not qualify a counting endpoint.

**Message Threads.** A model advertises `message_threads.json` and
`message_threads.sse` in `GET /v1/models`. Choose `plain`, `5m` or `1h`.
Send `anthropic-beta: message-threads-2026-08-12` with `thread.type: create` or
`continue`. SDKs may include `?beta=true`; without `thread` it returns 400.
For a continuation, send just the new messages and
`thread.previous_message_id` from the last response. Omit `system` and keep
the top-level `cache_control` unchanged. For SSE, use `message_start.message.id`
after `message_stop`. Continuing a thread does not guarantee a cache hit.
The same key, model and physical supplier revision must remain authorized.
The five-minute binding stores a keyed digest, not the conversation. Anthropic
retains the conversation for this beta, which is not zero-data-retention eligible.
After an interrupted stream, recover the request status before creating another
operation. Relay does not restore the reply or replay the conversation.
See [Anthropic Message Threads](https://platform.claude.com/docs/en/build-with-claude/message-threads).

The operator records a verified `create → continue` pair in
`text_message_thread_checks` for the inventory item, purchase revision,
workspace, transport and cache mode (`0` plain, `1` 5m, `2` 1h). For SSE or
cache writes, the ordinary stream or cache evidence is also required.
The latest check can withdraw the capability with `supported=false`.

For cache writes, check `cache_write` in `GET /v1/models`. Responses accepts
`prompt_cache_options` and text breakpoints (`30m` or `12h`); Claude accepts
`cache_control` (`5m` or `1h`). For **JSON prewarm**, check `prewarm_json` and set
`prompt_cache_options.prewarm: true` without an output limit in Responses, or
set `max_tokens: 0` with a writable Claude breakpoint. Relay reserves no output
budget and requires empty output and reported `output_tokens: 0`. Ordinary
generation keeps a positive output limit. Qualification and tariffs for writes
and prewarm are operator-maintained in `text_cache_sale_rates`,
`text_cache_purchase_rates` and `text_cache_checks`; JSON, SSE and prewarm
checks are separate. Prewarm does not guarantee a cache hit on the next request.
Keep the cacheable prefix and, if supplied, `prompt_cache_key` unchanged between
prewarm and generation. Relay derives the supplier cache key per API key;
the client label is never forwarded as-is. Starting with GPT-6.2, put reusable
instructions in the first `developer` message in `input`: OpenAI bills
top-level `instructions` as uncached input. Relay does not move them.

Request status separates normal input, reads and writes by TTL in
`cache_write_usage` when write counters are reported. Unpriced or inconsistent
writes are not treated as ordinary input. See the native
[Responses](https://developers.openai.com/api/docs/guides/prompt-caching)
and [Claude](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)
caching contracts.

PostgreSQL saves one hold at the selling tariff and pins the eligible inventory.
Automatic compares each ready source's
purchase bound for the same input and output budget, without assuming a cache hit.
For ordinary HTTP Responses (JSON or SSE), each worker can prefer the last
successfully completed route for the same API key, model and `prompt_cache_key`
among equally priced ready routes for up to five minutes. This does not affect
manual rotation or continuation ownership.
The worker skips capped or cooling routes and waits only until the claim deadline
if otherwise eligible capacity is busy. PostgreSQL rechecks the grant, selected
inventory, rate revision, source capacity and workspace capacity before authorizing
the send. In qualification, each workspace has at most 20 open holds and two
active dispatches across all keys, models and supplier connections. A possibly sent
request keeps its slot until reconciliation closes it. Waiting keeps the original
hold and 30-second claim deadline.

  Each worker admits up to 32 requests locally, with up to 20 from one verified
  workspace. Keys and IPs do not create separate workspace limits.
  The worker rotates among waiting workspaces and prepares at most one claim
per workspace at a time. A blocked claim does not hold up other workspaces on
independent supply. Busy requests park until local capacity changes or the next
bounded check. PostgreSQL orders competing claims for the same supplier across
processes. Streaming releases the local supplier slot once the terminal frame
is validated, even if the client has not read it.
Reusing the same `Idempotency-Key` and content
returns `409` with the original `X-Request-Id`, never another answer or charge.
Use that originating key as Bearer on `GET /api/hosted/v1/requests/{id}/status` to read
its accounting state. A conflicting payload returns `409` without an ID.
Status, `/v1/models`, and Gemini cache metadata GETs share a read budget: half
the worker's database pool (at least one, at most four) and a three-second
deadline. On `429`, wait `Retry-After: 1` before repeating the GET. On `503`,
repeat only the GET with backoff.

The worker commits the validated terminal outcome, nullable usage counts and
observation time before settling the wallet. It stores no response body. If
accounting is interrupted, recovery applies the saved observation once against
the original deadline and selling tariff, even when recovery runs after that
deadline. Recovery starts with the listener and runs periodically. A failed
settlement is retried without skipping other due requests in the batch or
stopping the listener. `reconcile-text` runs one batch without vault access,
including while admissions are paused.

A worker lost before its send claim releases the hold at the claim deadline.
After a possible send, the request is not replayed. Without timely complete
usage, close at the saved deadline using only evidenced priceable components,
or waive the hold. Exact late usage that lowers a partial charge produces one
separate credit at the original tariff. The original receipt is unchanged.
A credit that does not fit in the wallet is retried when there is room. Late
higher usage never posts a second debit. An over-bound result caps the debit
and fences the source observation that served it. A `429` with `Retry-After`
records the provider's wait for future requests to that source and model
without retrying this request.

The physical send permit separately pins the purchase-rate revision, UTC month
and maximum supplier cost. Editing purchase prices affects future permits, not
customer holds or earlier attempts. Terminal usage that fully prices an attempt
records the supplier expense once, even if it arrives after the customer receipt
has closed. Without enough evidence, the cost remains bounded rather than being
counted as zero. A purchase cost above its bound is recorded in full and fences
the route; it never increases the customer's debit.

In **Connections → Purchase limit**, leave **No Relay limit** or set a monthly
USD cap for a saved API connection. Spend and outstanding bounds count across
its models, customers and keys, even without a cap. Changing the cap does not
reset the UTC month. If counted exposure plus the next bound exceeds the cap,
that source cannot send. With no ready alternative, the worker releases the
unspent customer hold. The cap does not fund the provider.

The worker captures terminal usage and reconciles it separately. Its dispatch
permit is bound to one request and supplier; it has no direct settlement grant.

#### Customer reports

On the normal web server `/app/overview` charts logical requests, recorded
tokens and net posted charges in rolling 24-hour, 7-day or 30-day UTC windows.
Open an interval to see the same population and exact totals in `/app/usage`.
Filter that snapshot by model, API key or execution outcome. **Download CSV**
includes every matching receipt, not just the current page, with UTC bounds,
public key prefixes and original, credited and net microUSD values. Missing
observations and unposted charges are blank. Request starts determine usage
buckets; Profile → Balance (`/app/profile`) uses journal posting time and the wallet read is current.
Refresh creates a new report with later evidence.
Expanded usage receipts show measured response time for completed requests and
generation speed when the stream produced a usable sample. Saved reports pin
these measurements; current details omit expired or unavailable measurements.
**Request details** opens the current receipt. An affected request can show a
customer-safe explanation and a status refresh or the operator's configured
support link. A failed refresh keeps the last receipt visible and marks it as
such. Support copy includes time, the request ID, execution/accounting states,
coverage and the public code when recorded. Diagnostics do not enter saved reports or CSV.

Reports pin safe receipts for ten minutes, with up to 8192 logical requests,
16 active reports per workspace and 96 per installation. Direct CSV downloads
have an 8 MiB cap and two concurrent renders per web process. Over-limit
requests do not return partial reports. Foreign and expired report IDs cannot
download files. The report cache is disposable; preserve the source journal,
not these short-lived copies, in backups. Report reads never send inference.

#### Model status

`/app/status` follows `/app/models` order and shows the customer's requests,
confirmed completions, cache reads and measured completion time for rolling
24h/7d. Company membership comes from the same snapshot as the history.
The worker measures from the start of dispatch preparation after reservation
to a validated completion, before settlement, for JSON and streaming.
The average uses recorded completion measurements. Missing values stay neutral.
Withdrawal removes the row on refresh. Status reads never contact providers.

Maintenance removes availability slots once they leave the 7-day window.
Timings are kept for 7 days, or 30 days when they include a Desktop generation sample.

To collect availability, give a dedicated PostgreSQL login (no group
memberships) the [model monitor grants](model-monitor-grants.sql):
`psql -v ON_ERROR_STOP=1 -v model_monitor_role=relay_monitor -f hosted/server/model-monitor-grants.sql`.
Set `ZENITH_RELAY_HOSTED_MODEL_MONITOR_DATABASE_URL_FILE` to its private DSN
file and run `zenith-relay-hosted collect-model-status --prometheus 127.0.0.1:9090`
with the installation's `ZENITH_RELAY_HOSTED_CONFIG`. Use a private Prometheus
listener on numeric loopback. Schedule this one-shot command externally (for
example, every five minutes), after qualifying the independent probe feed.
`serve` does not run it.

The feed is `relay_hosted_model_probe_success{publication_id="<UUID>"}`.
Publish one `1` (healthy) or `0` (failed) per UTC five-minute bin, timestamped
at the actual completion of a separately qualified check for that publication.
Omit unknown outcomes. Preserve the event timestamp; do not re-stamp a cached
gauge at each scrape. Scrape success, catalog checks and customer requests
are not probe results. One unambiguous series must cover all six bins:
all healthy → operational, all failed → unavailable, mixed → degraded.
Missing bins, duplicate observations, invalid values and duplicate series leave
the publication's slot unknown.

The collector uses the database clock and queries raw samples for at most
the last two completed half-hours, via
[Prometheus instant range-vector queries](https://prometheus.io/docs/prometheus/latest/querying/api/#instant-queries).
It sends only currently eligible publication IDs, without credentials, request
retries, redirects or proxies; each response is limited to 128 KiB and each run
to 30 seconds. Malformed or annotated query results fail closed. Output
contains counts only. An accepted slot can be an identical retry; a conflict
keeps the first observation. Previously accepted slots survive a later query
failure.

- `model_monitor_targets(origin)` returns up to 64 configured `items`
  (`model`, `publication_id`, `published_at_ms`), or `{"error":"status_capacity"}`
  without partial results. A target is not evidence of availability. Price edits
  preserve the publication ID; withdrawal and republication replace it.
- `attest_model_status(origin, publication_id, slot_at, state)` accepts
  `operational`, `degraded` or `unavailable` for a complete UTC half-hour.
  `recorded` also acknowledges an identical retained result for the current
  publication. `conflict` means the slot already has a different result;
  `inactive` means the installation/scope/publication is no longer current;
  `invalid` includes pre-publication, incomplete, expired or unobserved slots
  submitted an hour or more after their end. Skip slots without evidence.

#### Native text streaming

For an existing JSON-verified inventory binding, run `qualify-text --profile`
with `{"id":"<fresh operation UUID>","scope":"<active scope UUID>","stream_inventory":"<JSON profile id>"}`.
Use the same qualifier login and vault options. The separate check requires
nonempty text, a clean protocol-specific terminal and complete final usage.
An identical successful check does not send again. A changed credential, proxy,
endpoint or inventory binding does not inherit SSE evidence.

Set `"stream": true` for Responses or Claude. For Gemini use
`:streamGenerateContent?alt=sse`. Without a verified compatible SSE supplier the
worker returns `403` without a hold or provider send. Relay validates Responses
terminal events and Claude's `message_stop`. For Gemini it waits for a finish
reason or prompt block and clean EOF, retaining usage even if a later read fails.
Claude overload arrives as `event: error` with `error.type: overloaded_error`.
On an error or a broken body, read the same request's status.

The worker allows 30 seconds for upstream HTTP headers (and the full JSON response
on non-streaming calls). Active streams run until two seconds before the saved
reservation deadline, with a 10-second upstream read-idle limit. Events are capped at
1 MiB and streams at 4 MiB. The queue holds one event, with up to five seconds per
downstream send. A disconnect stops local reading without replay. An already
observed JSON or SSE terminal is recorded independently of response delivery.
Nonterminal usage can settle only as partial evidence at the saved deadline;
absent priceable usage, the hold is waived. Unresolved supplier cost stays counted separately.

#### Gemini text continuation

After `CONTINUATION`, send the terminal candidate's `continuationToken` with the
same original request and key. Keep partial output out of `contents`. Keep the
total `maxOutputTokens` across hops; raise it only when resuming `MAX_TOKENS`
with a token. For SSE, read to clean EOF before using the token. With the Google
Gen AI SDK, use `automatic_continuation=False` and a distinct `Idempotency-Key`
for each hop. See [Gemini long decode](https://ai.google.dev/gemini-api/docs/generate-content/long-decode).

The binding lasts up to five minutes across workers sharing the installation
database. PostgreSQL stores a keyed fingerprint and the reference to the
original qualified route, not the token or request body. If the binding expires
or that route is no longer eligible, Relay does not switch suppliers.
Reusing the original operation key and
body recovers an accepted hop's `X-Request-Id`, not its text or token. Each hop
has its own receipt based on provider usage; retained context counts against
the input limit.

#### Gemini cached contents

For a model with `cached_contents` in `GET /v1/models`, use the same Relay key
in `x-goog-api-key` for each step. This is the
[Gemini Cache API](https://ai.google.dev/api/caching) for `generateContent`.
[Gemini 4 and the Interactions API](https://ai.google.dev/gemini-api/docs/caching)
do not support explicit cache resources.

1. `POST /v1beta/cachedContents` with an `Idempotency-Key` and
   `{"model":"models/MODEL_ID","ttl":"300s","systemInstruction":{"parts":[{"text":"LONG_CONTEXT"}]}}`.
   Supply enough text for the model's cache minimum, within its byte limit and
   the 4 MiB JSON limit. `cached_contents` lists the rates and their `tariff_revision`.
   `ttl` accepts 15 seconds to `cached_contents.max_ttl_seconds` (currently one
   hour), without leading zeros and with up to six fractional digits. Relay
   allows at most 16 active or potentially created resources per workspace.
2. Send `POST /v1beta/models/MODEL_ID:generateContent` with
   `{"cachedContent":"NAME_FROM_CREATE","contents":[{"parts":[{"text":"Summarize the context."}]}],"generationConfig":{"maxOutputTokens":512}}`.
   Do not repeat `systemInstruction`. `:streamGenerateContent?alt=sse` works
   only if the cache's original source qualifies for cached SSE. The model's
   `cached_contents.sse` describes at least one source, not every resource.
3. List `GET /v1beta/cachedContents` (`pageSize`, `pageToken`) or read
   `/v1beta/cachedContents/{id}`. Omit `pageSize` or send `0` for 16 items;
   otherwise use `1`–`1000`. Pass `nextPageToken` unchanged as `pageToken`.
   `PATCH` accepts `ttl` or `expireTime`;
   omit `updateMask` or match it to the field sent. `DELETE` removes the
   resource. Each mutation needs its own `Idempotency-Key`.

Relay stores metadata, not the prefix. The cache belongs to its key, model and
original inventory binding. It cannot move after a credential or proxy change.
Creation and storage appear separately from generation in `cache_storage`.
Extension bills only time beyond the prepaid expiry; shortening and deletion
do not refund it. Repeating an accepted mutation with the same key, path and
body returns `409` with the original `X-Request-Id`, without a second send.
A conflicting operation returns `409` without that ID. Read status using the
same API key in `Authorization: Bearer`, not `x-goog-api-key`. For a completed
create, recover the name from `data.cache_storage.name`.

The database operator sets `gemini_cache_sale_rates` for the published offer and
`gemini_cache_purchase_rates` for the exact supplier item and rate revision.
Record a fresh `gemini_cache_checks` entry for the workspace only after observing
the cache lifecycle and cache-backed generation on that binding. Mark `sse`
only after a successful cache-backed stream; ordinary JSON or SSE qualification
does not verify explicit caching.

#### Responses WebSocket

With the [local HTTPS switches](#local-https-qualification) enabled, connect to
`wss://localhost:1440/v1/responses` with `Authorization: Bearer …`. Send
`response.create` as JSON without `stream`. Wait for a terminal before the
next turn. Each turn has its own authorization, reservation and send claim.
Wait up to 30 minutes with a live native parent or 30 seconds otherwise.
Idle native connections get control pings on both hops without extending the
idle or one-hour connection limits. The provider may close its socket earlier.

Use the starting budget in [config.example.toml](config.example.toml) for one
4-vCPU, 8 GB VPS. To change it, edit `server.text_websocket_limits` in the
text worker's configuration and restart `serve-text`. Without this setting,
the worker allows 32 open connections total and 20 per workspace.

Set `per_worker` to 1–2048 and `per_workspace` to 1–`per_worker`. All keys
in a workspace share its worker-local limit. Idle sockets hold no inference
slot; active text admissions remain limited to 32 per worker and 20 per
workspace per worker, before shared dispatch limits. Upgrades have a separate
bounded authentication queue. On upgrade `429`, honor `Retry-After` and
reconnect with jittered backoff. Upgrading reserves no turn.

Size file descriptor and memory limits for both hops: a retained native
session uses a downstream and a provider socket on the worker, plus both
sides of the Caddy connection at the edge. Check [private metrics](#private-worker-alerts)
under the expected traffic before increasing the cap. An open socket stays
on its original worker; a reconnect cannot restore its native parent.

| Upgrade | Continuation |
| --- | --- |
| No transport header | Client sends new input; Relay sends full text history over SSE to the same supplier. Up to eight lanes sharing 4 MiB per socket and 128 MiB per worker. The oldest local lanes are evicted first. If the worker budget is full, new history may be unavailable; a missing parent returns `previous_response_not_found`. |
| `X-Relay-Responses-Transport: upstream` | New input reaches the provider over the same WebSocket. Latest completed parent, with the same `stream_id` if supplied. Qualified client function tools, encrypted reasoning items, cache writes and warmup. No SSE fallback. |

Relay negotiates [`permessage-deflate`](https://www.rfc-editor.org/rfc/rfc7692)
separately on each WebSocket hop, without keeping a compression dictionary between
messages. Relay compresses its outgoing messages from 4 KiB on an agreed hop.
The connection closes if a message exceeds 4 MiB after decompression. If only
the prepared request exceeds 4 MiB, Relay sends `relay_request_too_large` with
status 413 before a hold. Compression changes transfer size, not provider usage.

Send the new input and `previous_response_id` with the same model, cache mode,
TTL and key. Use one `websocket` profile from `GET /v1/models` covering all
requested features and TTLs. Return `function_call_output` with the original
`call_id` and a string or ordered `input_text` array in `output`.

For a client that still uploads full input arrays, add
`X-Relay-Responses-History: append-only` with `upstream` and a continuation
profile. Omit `previous_response_id`: Relay sends only the suffix when the
input exactly replays the latest input and completed output on that lane,
with unchanged settings. Relay keeps only an in-memory fingerprint. A mismatch
sends the full input as a new turn; explicit `null` also starts a new chain.
For minimal traffic on both hops, send the parent ID and new input directly.

`generate: false` prepares connection state;
`prompt_cache_options.prewarm: true` writes the prompt cache. Omit the output
budget for either. For cache prewarm, omit `generate` or set it to `false`.
Prewarm needs a matching `cache_write_ttls` combination and a writable
breakpoint in explicit mode.
WebSocket qualification is separate from JSON and SSE: the operator records
the observed feature and TTL combination in `text_websocket_checks`, keyed by
exact inventory item, purchase revision and workspace. A fresh check is
required at admission and at each send, even on an open socket.

To recover accounting, repeat the same `relay_idempotency_key` and event.
Use the returned `relay_request_id` for status. Reconnect does not replay
output or restore history; for a new operation without a saved parent, use
`previous_response_id: null` and send the full supported input.
When the parent cannot be resolved, Relay sends `previous_response_not_found`
with `error.param: previous_response_id`. If dispatch already happened, the
event includes `relay_request_id`; check status before starting a new turn. See
[Responses WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode)
and the [WebSocket events reference](https://developers.openai.com/api/reference/resources/responses/websocket-events).

### Funded image generation

The `serve-text` worker and `relay_text` edge serve `GET /v1/images/models`,
`POST /v1/images/generations` and `POST /v1/images/edits` in the active tester
scope. Apply the matching [inference grants](inference-grants.sql) to the worker.
Create a separate `CONNECT`-only login and apply [image operator grants](image-operator-grants.sql)
with `psql -v ON_ERROR_STOP=1 -v image_operator_role=relay_image_operator -f hosted/server/image-operator-grants.sql`.

With a saved source credential in the vault, an explicit source purchase limit
and the [outbound policy](#direct-https-outbound-approval), prepare the private
profile below. Use the currently approved tester scope, a fresh operation UUID,
the exact source revisions and reviewed amounts in microUSD. For direct HTTPS,
set `uses_proxy` to `false`. The loopback address and prices here are examples.

```json
{
  "operation": "<new UUID>",
  "scope": "<active scope UUID>",
  "source": "<vault source UUID>",
  "model": "gpt-image-2.6-sunburst",
  "endpoint": "http://127.0.0.1:9100/v1",
  "provider_revision": 1,
  "proxy_revision": 0,
  "uses_proxy": false,
  "price_micro_usd": 50000,
  "purchase_bound_micro_usd": 20000,
  "valid_for_s": 3600
}
```

Use the image operator database login and the existing vault configuration:

```sh
zenith-relay-hosted publish-image --profile PATH --vault-dir PRIVATE_DIR
zenith-relay-hosted withdraw-image --offer UUID
zenith-relay-hosted record-image-cost --attempt UUID --micro-usd AMOUNT
```

Publication requires a successful probe for each source, model, operation and
`preset`, with a fresh operation UUID, sale price and purchase bound for that
profile. Omit `action` for generation or use `"action": "edit"`; the edit probe
uses a synthetic 2048 × 2048 PNG, so the bound must cover input and output.
The probe decodes the result, checks its dimensions and binds the measured size
to the offer. An incompatible result does not qualify the preset.

| `preset` | GPT Image size | Gemini imageSize / aspectRatio | xAI resolution / aspect_ratio |
| --- | --- | --- | --- |
| `square` (default) | `1024x1024` | `1K` / `1:1` | `1k` / `1:1` |
| `landscape` | `1536x1024` | `1K` / `3:2` | `1k` / `3:2` |
| `portrait` | `1024x1536` | `1K` / `2:3` | `1k` / `2:3` |
| `square_2k` | `2048x2048` | `2K` / `1:1` | `2k` / `1:1` |

These are probe settings, not a support list. The [OpenAI guide](https://developers.openai.com/api/docs/guides/image-generation)
describes custom sizes for Sunburst, but the [generation](https://developers.openai.com/api/reference/resources/images/methods/generate)
and [edit](https://developers.openai.com/api/reference/resources/images/methods/edit) references
do not explicitly list 2.6 Sunburst under custom sizes. Qualify its 2K separately
for each operation. See the [Gemini size table](https://aistudio.google.com/docs/image-generation#aspect-ratios-and-image-size)
and [xAI Images REST reference](https://docs.x.ai/developers/rest-api-reference/inference/images.md)
for their provider settings.

Relay sends the reference inline to [OpenAI Images edits](https://developers.openai.com/api/reference/resources/images/methods/edit),
[Gemini `generateContent`](https://ai.google.dev/api/generate-content) or
[xAI Images edits](https://docs.x.ai/developers/model-capabilities/images/editing).
OpenAI and xAI sources end in `/v1`; Gemini ends in `/v1beta`.
The offer lasts 60–86,400 seconds, bounded by scope expiry.
Withdrawal stops new requests without restoring an older offer. Repeating the
probe's operation ID cannot send again.

The catalog defaults to generation and `square`. Filter by operation and
size, for example `?operation=edit&preset=landscape`. It lists the price and
measured `width` and `height` in pixels (omitted for pre-0135 square offers).
Send `model`, `prompt` and optional `preset` as JSON to `/v1/images/generations`,
or as multipart fields with one `image` file to `/v1/images/edits`. Both use
the Relay bearer key and `Idempotency-Key`. A completed image at the qualified
size settles the hold at the listed price; size mismatches are uncertain
outcomes with no automatic retry or substitution. Relay stores the receipt,
not the upload or output. After a lost response, reuse the operation key and
request inputs, including the preset, and check request status.
Purchase reserves are separate. Use `record-image-cost` with the probe operation
UUID or the customer request UUID only after confirming the supplier charge.
Exceeding the reviewed bound fences the offer.

### Direct HTTPS outbound approval

For an approved external source, add one `[[network.outbound_policy.text_sources]]`
entry to the private server config used by `qualify-text`, `publish-image` and `serve-text`.
Set `source` to the stored source UUID, `endpoint` to its exact HTTPS URL
ending in `/v1`, `/v1/messages`, or `/v1beta`, and `ipv4` to a reviewed public
address for that host.
Use the same endpoint in the profile and set `uses_proxy` to `false`.
The route uses port 443, validates TLS for the hostname and connects only to
that address; it does not resolve from DNS, follow redirects, or use environment
proxies. Private, special-use and known metadata addresses are rejected.
The deployment's egress firewall must also block locally routed and platform-only destinations.

External proxied sources can be stored but cannot qualify on this path. Local
fixture proxies are unchanged. The observer saves the pin in PostgreSQL.
Before changing or removing a pin, suspend the affected listings and stop the
text workers. Restart them on the same updated config, then run a fresh
qualification with a new operation UUID before republishing on a new pin.
A mismatched route cannot dispatch. The worker can use a compatible approved
alternative or release the unspent hold.
The loopback installation and named tester restrictions still apply. Use only
synthetic fixtures until the provider, accounting and deployment gates in
the [Hosted design](../../docs/hosted/HOSTED_RELAY_ARCHITECTURE.md#design-decisions-that-must-not-be-guessed)
are satisfied for the intended route.

## Configuration and HTTP

Configuration is read at process start; unknown TOML keys are errors. `server.bind`
requires loopback and a nonzero port. `server.public_origin` is a fixed HTTPS
origin (HTTP only for loopback development). Optional `auth.admin_rp_id` must equal
its exact domain; first-owner setup requires it. Forwarded headers cannot change
either value. Do not use the development origin for a real service or expose
the development listener directly. See [name and logo](#name-and-logo) for
`[branding]`. Connection limits are required: pool 1–64,
acquisition 100–30,000 ms, statement 100–60,000 ms, lock 100 ms up to the
statement limit. For example a zero pool or `mode = "live"` is rejected.

Set `[policies]` entries `terms`, `privacy`, `refunds` and `support` to reviewed
HTTPS pages for this operator. Omit any unpublished entry. Credentials, query
parameters and fragments are rejected. Relay displays links without fetching
those sites or supplying another operator's policies.

### Public model prices

Set `[public_pricing].enabled = true` to expose up to four active owner-published
text offers at `GET /api/hosted/v1/public/models`. The default is off. This does
not open registration or add customer grants. A draft, expired binding or
withdrawn publication does not appear.

Ranking counts successful logical requests within the latest 8,192 requests
from the last 30 days, only for models with completions from at least three
workspaces. No counts or workspace data leave the server. When usage does not
rank a model, sort by the exact sum of its published input and output rates,
highest first. The model ID breaks ties.

To show a comparison, configure `[public_pricing.official."<exact-model-id>"]`
as in [config.example.toml](config.example.toml), after verifying the equivalent
official text rates in USD per million input/output tokens. Set the source URL
and an expiry (Unix seconds). The site hides expired comparisons, never uses
purchase rates, and never changes billing from this configuration. Savings
are calculated server-side for each component, rounded down to a tenth.

In **Pool → Models**, **Calculate prices** applies one discount to each model's
own verified rates in the company. It uses these references even when public
pricing is disabled. **Save drafts** keeps published and scheduled prices intact.

### Landing activity

The landing animation is illustrative by default. To publish approximate
activity, set `landing_activity = true` under `[server]` in the
[configuration](config.example.toml), and restart `serve`.

The level reflects accepted model requests in a rolling minute. Counts below
5 stay quiet; 5–19, 20–59, and 60+ show 3, 6, and 9 moving strokes. The server
shares one result for 15 seconds; an unavailable sample leaves the lines still.
No exact counts or breakdowns are published.

[openapi.yaml](openapi.yaml) defines the public read, routine owner calls and
separate local setup exchanges. Public config contains no installation ID, RP configuration,
wallet, source, role, or customer data. The control API never returns the SPA for
unknown endpoints. The production web build rejects incompatible responses;
development [preview fixtures](../web/README.md) are independent of the server.

## Verify

From the repository root:

```sh
cargo test --locked --manifest-path hosted/server/Cargo.toml
cargo test --locked --manifest-path crates/relay-core/Cargo.toml --test hosted_execution_boundary
```

Run `bun test scripts/build/hosted-{bundle,installer}.test.mjs` to check packaged
service files and checksums. On Linux with systemd tools, this also validates
the bundled systemd units offline.

Set `RELAY_TEST_PG_BIN` to a PostgreSQL **bin** directory containing `initdb`
and `pg_ctl`, then run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test schema_baseline --test bootstrap --test payments_postgres -- --ignored`.
`schema_baseline` applies version 1 twice and checks that it seeds exactly one
closed installation and no customer data. Run it with PostgreSQL 16.
Each test creates and stops its own temporary SCRAM-protected cluster on loopback;
no test accepts an external database URL. On Unix run as a non-root user.
For the installer’s first sign-in, also set `RELAY_TEST_CADDY` to the absolute
Caddy executable path and `RELAY_HOSTED_TEST_WEB=1` with the production web build
and Playwright Chromium installed. Run
`cargo test --locked --manifest-path hosted/server/Cargo.toml --test installer_owner -- --ignored`.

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
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test first_funded_request -- --ignored`
for atomic source/proxy provisioning, idempotent replay, qualification through a counting proxy, owner
publication in the browser, a verified USD 10 credit, a USD 2 hold, a USD 1.20
charge for 50,000 tokens across price changes, a separate USD 0.31 purchase
expense pinned at dispatch, linked customer receipts, monthly cap enforcement,
emergency suspension and its customer inbox notice, duplicate delivery and recovery
across worker restarts. Model and
limit writes check revision conflicts, owner attribution and receipt
recovery without re-signing in. Two-source pricing checks exact values, stale
inputs at immediate and scheduled confirmation, and customer visibility. The
scheduled-change journey checks announcement and cancellation in Models and the
inbox, receipt recovery after a dropped acknowledgement, and activation of the
announced tariff after supplier costs change.
The cap scenario checks a
one-microUSD shortfall, exact fit and outstanding cost after the customer hold
has closed. The browser pauses and resumes an API source, checks a lost response
without a second change, and verifies that a revoked source offers no controls.
Both tests pair a native device, check inventory before/after restart, and revoke
the grant. They use synthetic identities and credentials; neither contacts a real provider or merchant.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored model_monitor`
for scoped grants, rolling retention, and collector runs against a counting
loopback Prometheus fixture. It covers recovery and outage readings, neutral
gaps, conflicts, republication and status reads with no provider calls.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test desktop_source_copy -- --ignored`
for one-use approval in the owner browser, exact-plan and device fences, a
lost-approval reply, atomic native commit, and qualification through the copied proxy.

With PostgreSQL, run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test request_selection -- --ignored`.
Scenarios are grouped by topic under [`tests/request_selection/`](tests/request_selection/);
shared fixtures and loopback suppliers live in [`tests/support/`](tests/support/).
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
For the installed Codex retry probe, set `ZENITH_CODEX_BIN` to the absolute
executable path alongside `RELAY_TEST_PG_BIN`:

```powershell
bun scripts/build/cargo.mjs test --locked --manifest-path hosted/server/Cargo.toml --features codex-tests --test request_selection installed_codex_hosted_retry_accounting -- --ignored --nocapture
```

The first case sends the client's original HTTP request. The other cases use a
test-only text adapter without adding operation IDs, and count provider sends,
holds and debits across refusals, broken streams and lost final replies. The
no-retry SSE case checks the client setting, not server-side deduplication.

The `device_observation_cases::metrics` scenario exercises the Desktop pool
snapshot and speed from paced SSE, including scope, retention and unchanged receipts.
The partial/waiver case waits for the original deadlines (about 65 seconds).
The `usage_report_cases` filter isolates UTC boundaries, tenant scoping, report
limits and a late credit between pages. The funded browser journey checks
chart-to-receipt navigation, filters and the exact CSV before and after a posted correction.
The `owner_overview_cases` filter checks rolling and All time bounds, cross-workspace
aggregation, unknown token totals and late counts before a charge correction posts.
The `owner_usage_cases` filter checks exact boundaries, tied-date pagination,
error membership and expired/customer session denial. The funded browser verifies
chart-to-Usage navigation, owner-only detail, request lookup and the updated
timeline and charge after a correction posts.
The `request_diagnostic_cases` filter covers binding, deduplication, retention,
capacity and separate owner/customer views. The SSE tests verify observations and
the unchanged terminal evidence, journal and send count when the diagnostic write
fails. The funded browser also checks owner diagnostic filters, customer support
copy and the same receipt correction independent of diagnostic history.
Run `cargo test --locked --manifest-path hosted/server/Cargo.toml --test operations_recovery -- --ignored`
for operation writer isolation, missing and stale observations, sink failure,
grouping and expiry. The funded browser journey also checks worker failure and
recovery in Operations without another send or wallet change.
Use the `diagnostic_capture_cases` filter on `--test request_selection` for
capture authority/fences, mutation-free preparation, completed-request rejection,
duplicate and concurrent limits, expiry, audit recovery, web-session reset and
a stream completing with the collector denied. The funded browser confirms one
exact capture, recovers a lost acknowledgement without another sign-in, shows
actual milestones and stops without another send or charge.
The `restore_cases` filter on `--test request_selection` also requires
`pg_basebackup` and `pg_verifybackup` from the PostgreSQL bin directory. It
starts a verified physical backup on a second loopback port after stopping the
original, and checks the restored vault against the separately held key. The
source commits a dispatch, credit, refund, key revocation and customer closure
after the backup. The drill replays the closure from external evidence, checks
idempotency, denied resubmission, preserved holds and receipts, and the fence
across restart. It uses synthetic effects only; it does not measure off-host
WAL delivery, recovery time or recoverable data loss.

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
