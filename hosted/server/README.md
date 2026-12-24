# Relay Hosted server

Hosted runs independently of Desktop. Use this guide for a **restricted
installation**, not a public paid launch. For a pool on your own computer,
use [Desktop](../../docs/help/en/README.md#quick-start) instead.

## Choose an installation

| Goal | Start here |
| --- | --- |
| Install a packaged server and site | [Compare VPS installers](#install-on-a-vps) · [Docker Compose](#docker-compose) · [Ubuntu without Docker](#without-docker-ubuntu) |
| Prepare your own release artifact | [Build a deployment bundle](#build-a-deployment-bundle) |
| Run a development server with PostgreSQL | [Install locally](#install-locally) · [Build the web app](../web/README.md#local-development) |
| Maintain an existing installation | [Check an upgrade](OPERATIONS.md#check-an-upgrade) · [Back up](OPERATIONS.md#back-up-the-installation) · [Update or roll back](#update-or-roll-back) |

The home page, `/docs` and `/legal` are public. Restrict access to the
cabinet and API at the HTTPS edge before admitting users. Keep setup links
private. Normal operation uses one persistent pool and customer scope.

## After installation

1. Complete owner enrollment and sign in at `/admin` on the installation's
   origin. [Add a backup passkey](OPERATIONS.md#manage-owner-passkeys) and check
   [worker readiness](OPERATIONS.md#runtime-probes). Readiness does not test a provider.
2. [Add an API source](SUPPLY.md#add-an-api-source-in-the-admin-panel), check its
   [catalog](SUPPLY.md#refresh-the-api-source-catalog) and [admit a verified model](SUPPLY.md#pool-members-and-activity).
   Saving a source alone does not publish it.
3. For restricted tests, configure [customer sign-in](OPERATIONS.md#restricted-customer-sign-in),
   [keys](OPERATIONS.md#customer-api-keys) and [wallet credits](EXECUTION.md#wallet-credits).
   Follow [the first funded request](EXECUTION.md#first-funded-text-request) for the
   worker, tariff and access requirements. Check the [receipt](EXECUTION.md#customer-reports).

### Operator shortcuts

| Task | Procedure |
| --- | --- |
| Manage access | [Owner profile](OPERATIONS.md#owner-profile) · [Lost passkey](OPERATIONS.md#recover-owner-access) · [Customer cases](OPERATIONS.md#customer-access-cases) · [Maintenance](OPERATIONS.md#service-readiness-and-maintenance) |
| Add supply | [API source lifecycle](SUPPLY.md#api-source-lifecycle) · [Generation protocol](SUPPLY.md#choose-a-generation-protocol) · [Server accounts](SUPPLY.md#server-account-supply) · [Partner OAuth](SUPPLY.md#partner-oauth-switches) |
| Connect Desktop | [Sign in or check a saved pairing](SUPPLY.md#desktop-sign-in-and-paired-devices) · [Review pool changes](SUPPLY.md#change-pool-membership-from-desktop) · [Copy API sources](SUPPLY.md#copy-desktop-api-sources) |
| Configure workers | [Native text setup](#enable-text-on-a-native-installation) · [systemd](#run-with-systemd-on-linux) · [Remote worker](#add-a-remote-worker) · [Outbound approval](EXECUTION.md#direct-https-outbound-approval) |
| Check execution | [Listener and build matrix](../../docs/architecture/HOSTED_INGRESS.md) · [Streaming](EXECUTION.md#native-text-streaming) · [Responses WebSocket](EXECUTION.md#responses-websocket) · [Gemini](EXECUTION.md#gemini-text-continuation) · [Images](EXECUTION.md#funded-image-generation) |
| Explain a charge | [Output limits](EXECUTION.md#http-output-limits) · [Reservations and balance errors](EXECUTION.md#text-reservations-and-balance-errors) · [Customer reports](EXECUTION.md#customer-reports) · [Owner Usage](OPERATIONS.md#owner-usage) |
| Review money | [Refunds](EXECUTION.md#voluntary-refunds) · [Owner economics](EXECUTION.md#owner-economics) · [Public prices](EXECUTION.md#public-model-prices) |
| Monitor and recover | [External alerts](OPERATIONS.md#off-host-outage-alerts) · [Worker alerts](OPERATIONS.md#private-worker-alerts) · [Isolated restore](OPERATIONS.md#fence-an-isolated-restore) |
| Trace a request | [Control API](openapi.yaml) · [Inference API](inference.openapi.yaml) · [Handlers, storage and tests](../../docs/architecture/README.md#hosted-text-request) |
| Validate a build | [Local HTTPS](#local-https-qualification) · [Test commands](VERIFICATION.md#verify) · [Funded request](VERIFICATION.md#funded-request-and-live-usage) · [Public release criteria](../../docs/roadmaps/HOSTED.md#remaining-release-work) |
| Measure performance or simulate failure | [Request measurements](VERIFICATION.md#measuring-hosted-requests) · [Dispatch and fairness](VERIFICATION.md#server-dispatch-and-fairness) · [Terminal evidence](VERIFICATION.md#terminal-evidence-and-recovery) · [Restore](VERIFICATION.md#isolated-restore) |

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
Configure customer sign-in and model supply separately. The installer does not
provision a merchant or an upstream account.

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

For a new installation that will serve text requests, add `--text-api`.
The installer creates separate inference and qualification logins and starts
both workers with the selected web slot. Without the flag, `/v1/models` stays
closed and no catalog worker runs. Restart and update retain the installed
mode; `--text-api` does not convert an existing control-only installation.

After owner setup, save an API source, [approve its direct HTTPS route](EXECUTION.md#direct-https-outbound-approval)
and restart the active text and qualification workers to load the pin.
For the blue slot, use:

```sh
docker compose --env-file .relay/compose.env --profile text-blue restart text-blue qualifier-blue
bash ./install.sh --status
```

[Qualify the model](EXECUTION.md#first-funded-text-request), admit it to the pool
and publish its rates. Requests require a scoped customer key and enough
balance for the hold. The edge serves text HTTP/SSE; the workers and their
health endpoints are private. Use matching text-capable releases for update
and rollback. Text metrics are available at `/text/metrics` on the private
edge probe listener.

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

The default is **Relay** with its built-in mark. Use 1–64 characters for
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
[upgrade procedure](OPERATIONS.md#check-an-upgrade) or [deployment-tool maintenance](#maintain-the-proxy-and-installation-tools)
instead. Keep production on a separate release path from `main`.

For web-only iteration on that native installation, use `bun run hosted:deploy:web`
to build the local working tree and compare the server contracts over SSH.
Add `--apply` to upload the production browser files directly and switch slots
with the existing binary. No GitHub upload, commit, dependency installation or
database migration is part of this command. The SSH alias and domain are read
from the same checkout-local settings above. Browser bundles are public: never
embed credentials in frontend code. Production `.env` files and `VITE_*`
variables are rejected. Do not run another manual update concurrently. Use the
normal native `manage.sh rollback` to revert. If the contracts differ, ship a
matching full release rather than mixing frontend and backend revisions.

For a **full private Hosted deployment** to that installation, use
`bun run hosted:deploy` to prepare and check, then `bun run hosted:deploy --apply`
to activate the candidate through the native rolling updater. The full bundle
includes the server (API, web and worker roles), public website and matching SQL
contracts. The updater checks the installed schema; it does not reset the
database, reprovision the owner, or replace host credentials or proxy settings.
The command transfers release files over SSH, without a GitHub upload.

On Ubuntu 24.04 amd64 the command builds the current checkout, including local
backend changes. On Windows or macOS, an operator can reuse a trusted native
installer from an unchanged backend revision and rebuild the complete website:
set `relay.nativeInstaller` (absolute `.run` path) and `relay.nativeInstallerSha256`
(independently verified digest) with `git config --local`. Its build commit must
exist locally. If native inputs differ, rebuild on Ubuntu instead. The digest
pins the installer; runtime configuration remains on the target. Roll back the
whole candidate with the installed `manage.sh rollback`.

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

Use the [schema upgrade procedure](OPERATIONS.md#check-an-upgrade) for database changes.
The installers do not adopt single-slot deployments. The native installer can
switch [text workers](#enable-text-on-a-native-installation) with the website.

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
and Ubuntu systemd (x86-64). Compose also checks the opt-in text and
qualification workers across slot changes. For PRs that change Hosted build
inputs, [Build](../../.github/workflows/build.yml) calls this workflow and
requires both packages in `Check`. The packaging workflow also runs on relevant
pushes to `main` or `release/**`, on `v*` tags, and manually. Download checked
packages from the run's Actions artifacts.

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
contains optional [edge](OPERATIONS.md#off-host-outage-alerts), [worker](OPERATIONS.md#private-worker-alerts)
and [backup](OPERATIONS.md#backup-delivery-alerts) monitoring templates.
`deploy/backup/` contains the [database backup templates](OPERATIONS.md#back-up-the-installation).
`deploy/systemd/` contains the [Linux service units](#run-with-systemd-on-linux).
`release.json` records the Git revision and whether the checkout had local
changes. Use a clean, tested revision for distribution. Before installation or
[upgrade](OPERATIONS.md#check-an-upgrade), put the bundle in a new directory. On Linux compare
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

## Enable text on a native installation

Finish owner sign-in first. At the public HTTPS proxy, restrict the customer
workspace, `/v1/*`, `/v1beta/*` and private Hosted endpoints to the intended
network. Keep the same installation origin, owner session checks and customer
key checks in restricted operation. Never route private listeners or metrics
directly to the network.

1. On an existing install, update the deployment tools with `--maintain` if
   they do not include the text and qualifier units. Use layout 2. Ports
   `1444` (blue text) and `1446` (green text) must be free.
2. Provision two distinct PostgreSQL logins with `CONNECT` only, then apply
   [inference-grants.sql](inference-grants.sql) and
   [qualification-grants.sql](qualification-grants.sql) as the migrator, using
   the matching `inference_role` and `qualification_role` psql variables.
   Install their URLs in `credentials/api/db-url` and
   `credentials/api/qualifier-db-url` under `/etc/relay-hosted`. Set mode `0400`
   and owner `relay-hosted-api`. Both workers use the existing vault key and
   vault login. Never substitute the migrator, web, or vault login for either URL.
3. Set `source_catalog_refresh = true` under `[server]` and roll a matching release
   with `--update`. The inactive slot must pass database, vault and listener
   checks before it receives traffic. `manage.sh status` reports the text API
   and qualifier. Keep `text_websocket_qualification` off for this HTTPS edge.
4. Save an API source in Connections, [approve its outbound route](EXECUTION.md#direct-https-outbound-approval),
   then [qualify the model](EXECUTION.md#first-funded-text-request). Admit a verified
   model to the pool and publish its rates. A customer needs a configured
   sign-in method, a scoped key and enough balance to place the request hold.

The native edge routes text HTTP (including SSE) and the three public Images
methods. A server without account supply returns 404 for Images. The only
WebSocket upgrade is the [worker tunnel](#add-a-remote-worker), not client
Responses. Private dispatch and probes stay off this edge. A compatible rollback
to a release without the text units also removes its `/v1` routes.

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
   | `/var/lib/relay-hosted/vault` | `relay-hosted-api`, `0700` | [Bound vault](SUPPLY.md#private-connection-storage), with private files readable by `relay-hosted-api` |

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
`relay-hosted-api@.service`. Schema changes follow the [upgrade procedure](OPERATIONS.md#check-an-upgrade).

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
| `RELAY_EDGE_TEXT_ROUTES=relay_text` | `RELAY_EDGE_TEXT_PORT` (default `1444`) | [Text generation and token counts](inference.openapi.yaml), [Gemini cache methods](EXECUTION.md#gemini-cached-contents), [image methods](EXECUTION.md#funded-image-generation), `GET /v1/models`, `GET /api/hosted/v1/requests/{id}/status`, [worker tunnel](#add-a-remote-worker) |
| `RELAY_EDGE_TEXT_WEBSOCKET_ROUTES=relay_text_websocket` | Same text listener | `GET /v1/responses` with a native WebSocket upgrade. Also set `server.text_websocket_qualification = true` for `serve-text`. |
| `RELAY_EDGE_TRANSFER_ROUTES=relay_transfers` | `RELAY_EDGE_TRANSFER_PORT` (default `1445`) | `GET /api/hosted/v1/transfer/status`, `POST /api/hosted/v1/transfer/commit`, `POST /api/hosted/v1/transfer/intake/{id}`, `POST /api/hosted/v1/transfer/proxies/{id}` |

Use the [worker-specific credentials and grants](EXECUTION.md#first-funded-text-request)
for text and the [vault role](SUPPLY.md#copy-desktop-api-sources) for transfers. Enabling
a route does not grant customer, model or transfer access. The text worker
receives the API bearer but not browser cookies or CSRF tokens, and cannot set
cookies through the edge. The edge preserves `Origin` and callback queries, discards client-supplied
forwarding metadata, rejects unlisted upgrades and keeps request details out of Caddy
logs. SSE uses Caddy's native flushing without `flush_interval -1`, so a
disconnected client stops the upstream read. Relay still accounts for the
request using its saved evidence; a disconnect is not permission to retry.

Public config, pricing, activity and owner sign-in method reads share a
separate limit: half the control pool (at least one), a waiting queue
twice the pool size and a three-second total deadline. A full queue
returns `503` with `Retry-After: 1`.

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

`database.max_connections` is a **per-pool** limit, not an installation limit.
If omitted, each process derives its `N` from available CPU parallelism (2–8).
Add the following allowances for every process that may run concurrently:

| Process | PostgreSQL connections | Includes |
| --- | ---: | --- |
| `serve` | `N + 2` | Main pool, detached control lease or lease attempt, live usage listener |
| `serve-text` | `2N + 1` | Inference and vault pools, capacity listener. Add one if diagnostic capture is configured. |
| `serve-transfers` | `N` | Vault pool |
| `qualify-text --watch`, `--check-watch` or `--profile`, `publish-image` | `2N` | Main and separate vault pools |
| `collect-model-status`, `reconcile-text` | `N` | One pool per command |
| `monitor-backups` | `1` | Dedicated monitor pool |

With `N = 4`, one `serve` and two `serve-text` processes need room for
`6 + 2 × 9 = 24` connections, or 26 with capture enabled on both workers.
These are capacity allowances, not expected idle counts. Include overlapping
processes during upgrades and leave headroom for migrations, backups,
administration and reconnects. The optional `local-account-workspace` build
also needs `N` more for `serve` if a local proxy vault is configured.
An additional executor contributes to automatic capacity, not to an explicit
shared workspace ceiling or a supplier quota.

On a planned API worker stop (`SIGTERM` on Unix, Ctrl+C in a console), the
listener closes and active HTTP work and WebSocket turns get up to
`server.text_drain_seconds` to finish (default 180; range 5–3600). Idle
WebSockets close with `1012`; their connection-local history is not portable
to the next worker. Set the supervisor's stop timeout above the drain budget.

### Add a remote worker

Use **Overview → Servers** on an HTTPS installation with text serving enabled.
The first card is always the primary host. It is read-only, not a pool member.
Existing native installations need the updated edge templates via
[deployment-tool maintenance](#maintain-the-proxy-and-installation-tools),
current migrations and the corresponding runtime, inference and qualification grants.
Keep a single active `serve-text` backend for this topology. The two-process
loopback qualification above is not the remote worker setup.

1. Choose **Add**, enter a name and choose **Get command**. Confirm the change
   and copy the one-time command. Run it in a private Bash session with
   history disabled, on a trusted Ubuntu 24.04 x86-64 host with `sudo`, curl
   and systemd. The command expires after five minutes. Do not log or share it.
2. Check that the node comes online and acquires capacity. It needs outbound
   HTTPS/WebSocket access to the existing public domain, not an inbound port,
   database URL, vault or provider credentials. The installer verifies both
   SHA-256 digests, then runs `relay-worker.service` as `relay-worker`.
   Keep `/var/lib/relay-worker` private. Do not clone its identity.
3. Select a card to expand it in place. **Tasks** shows the active count
   and the current limit when it applies. Under **Concurrency**, choose a
   lower ceiling or **Auto** (the default). Hover over the setting to see
   the reported server maximum. A dash means the host hasn't reported that metric.
4. Use the switch to pause before maintenance and wait for active tasks to
   finish. Resume to admit new work. Open **…** to rename, update or
   disconnect the worker. **Update** drains the node before attempting the current
   package once. If its hash fails, the old binary stays installed. Check
   `systemctl status relay-worker.service` before retrying. **Disconnect**
   revokes the key; stop the service separately on the remote host.

Without a packaged binary, preinstall `zenith-relay-worker` on the node
and run the generated command in a private, empty directory. Supervise
`zenith-relay-worker serve` from that directory and manage upgrades manually.
An expired unused ticket can be replaced with a new enrollment.

Nodes process **request and response content**. Use only machines you
control. They buffer slow, large uploads and handle eligible gzip work.
Public client sockets, account selection, supplier TLS, authorization and
settlement stay on the primary. Adding nodes does not provide primary
failover, increase provider quotas or remove the primary's network cost.

The primary polls each node every two seconds. Auto starts with at most two
jobs, grows within node, free-memory and operator limits, and backs off
under CPU, memory, network, I/O or link pressure. Missing CPU or memory
readings cap the window at two and rule out network exit. Six seconds without
a fresh sample stops new assignments. Active work still counts against a
lowered ceiling; a pause does not cancel it.

The scheduler weighs load, link latency, occupied slots and reserved bytes
alongside recent completion times. Upload buffering, gzip compression and
decompression have separate size bands. Upload timing excludes waits for
the next client chunk. Until four verified samples in a band, or after a
minute without one, the estimate uses the link round trip. Compression
counts one exchange per block. A processing fault stops new assignments
until the next poll and holds the affected operation and size for six
seconds. Invalid client input and cancellations do not penalize a node.
Equally ranked nodes take turns.

By default provider connections leave from the primary. For a static,
direct HTTPS text source that permits a different exit IP, set
`worker_egress = true` in its [approval](EXECUTION.md#direct-https-outbound-approval)
on both control and text services **before** enrolling nodes. The generated
command installs only those numeric destinations in `https-targets` (one
public IPv4 per line, port 443 only). On existing nodes, pause and drain
before updating this private file and restarting the worker. Removing the
file disables this capability on restart. Only the intersection of both
approvals is eligible. Idle traffic normally stays on the primary. A worker
can carry an encrypted stream when its measured load and link latency justify
the extra hop. Connection timing ends at tunnel setup, before supplier TLS
and generation. A failed tunnel suspends that destination on that node for
six seconds, not unrelated jobs. Assigned proxies remain on their configured
path. A dropped stream is not resent through a different machine.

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
4. With the migrator credential, choose the workspace **before first use**:

   - `zenith-relay-hosted migrate` creates a closed installation. Use this
     for [time-limited tester approval](OPERATIONS.md#restricted-customer-sign-in).
   - `zenith-relay-hosted migrate --workspace` enables the persistent
     operating workspace on a new or never-opened installation. It becomes
     active when the owner is enrolled. This is not a conversion of a used
     tester scope or a public release switch.

   Both paths lock migrations (up to 60 seconds to acquire the lock) and
   check their checksums. Plain `migrate` preserves an existing installation's
   identity, origin, owner and mode.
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

For a loopback HTTPS development site, `setup-owner` also accepts
`--local-browser-bind 127.0.0.1:PORT`. Keep the runtime listener up on a different
port and route only `/setup/owner` and the three `/api/hosted/v1/setup/{start,register,prove}`
endpoints to the temporary listener. The local launcher opens `/admin/login?setup=owner`
with the one-time code in the URL fragment, so there is no code to type. Create
and verify a passkey to enter `/admin`. Windows Hello can store the passkey on
the PC; a phone is not required.

**If setup is interrupted:** the code, registration and proof expire together
after three minutes and are not resumable. A stale code file from a killed
process cannot authorize a new one. Run the local command again: if an owner is
already bound it refuses without issuing a code. Do not drop the database or
delete a credential to retry. Keep the enrolled authenticator available.

## Server reference

### [Runtime probes](OPERATIONS.md#runtime-probes)

### [Off-host outage alerts](OPERATIONS.md#off-host-outage-alerts)

### [Private worker alerts](OPERATIONS.md#private-worker-alerts)

### [Owner sign-in and recovery](OPERATIONS.md#owner-sign-in-and-recovery)

<a name="manage-owner-passkeys"></a>[Manage owner passkeys](OPERATIONS.md#manage-owner-passkeys) ·
<a name="owner-profile"></a>[Owner profile](OPERATIONS.md#owner-profile) ·
<a name="trusted-desktop-for-provider-credentials"></a>[Trusted Desktop for provider credentials](OPERATIONS.md#trusted-desktop-for-provider-credentials) ·
<a name="existing-separate-owner-sign-in-registrations"></a>[Existing separate owner sign-in registrations](OPERATIONS.md#existing-separate-owner-sign-in-registrations) ·
<a name="require-an-authenticator-code"></a>[Require an authenticator code](OPERATIONS.md#require-an-authenticator-code) ·
<a name="recover-owner-access"></a>[Recover owner access](OPERATIONS.md#recover-owner-access)

### [Upgrade and disaster recovery](OPERATIONS.md#upgrade-and-disaster-recovery)

<a name="check-an-upgrade"></a>[Check an upgrade](OPERATIONS.md#check-an-upgrade) ·
<a name="back-up-the-installation"></a>[Back up the installation](OPERATIONS.md#back-up-the-installation) ·
<a name="pair-a-server-account-inventory-with-wal"></a>[Pair a server account inventory with WAL](OPERATIONS.md#pair-a-server-account-inventory-with-wal) ·
<a name="seed-an-existing-vault"></a>[Seed an existing vault](OPERATIONS.md#seed-an-existing-vault) ·
<a name="stage-a-paired-vault-snapshot"></a>[Stage a paired vault snapshot](OPERATIONS.md#stage-a-paired-vault-snapshot) ·
<a name="backup-delivery-alerts"></a>[Backup delivery alerts](OPERATIONS.md#backup-delivery-alerts) ·
<a name="fence-an-isolated-restore"></a>[Fence an isolated restore](OPERATIONS.md#fence-an-isolated-restore) ·
<a name="reapply-customer-access-decisions"></a>[Reapply customer access decisions](OPERATIONS.md#reapply-customer-access-decisions)

### [Owner controls](OPERATIONS.md#owner-controls)

<a name="owner-sessions"></a>[Owner sessions](OPERATIONS.md#owner-sessions) ·
<a name="owner-confirmation"></a>[Owner confirmation](OPERATIONS.md#owner-confirmation) ·
<a name="owner-operations"></a>[Owner operations](OPERATIONS.md#owner-operations) ·
<a name="temporary-diagnostics"></a>[Temporary diagnostics](OPERATIONS.md#temporary-diagnostics)

### [Customer access](OPERATIONS.md#customer-access)

<a name="restricted-customer-sign-in"></a>[Restricted customer sign-in](OPERATIONS.md#restricted-customer-sign-in) ·
<a name="enable-email-sign-in"></a>[Enable email sign-in](OPERATIONS.md#enable-email-sign-in) ·
<a name="external-oidc-sign-in"></a>[External OIDC sign-in](OPERATIONS.md#external-oidc-sign-in) ·
<a name="service-readiness-and-maintenance"></a>[Service readiness and maintenance](OPERATIONS.md#service-readiness-and-maintenance) ·
<a name="sign-in-limits"></a>[Sign-in limits](OPERATIONS.md#sign-in-limits) ·
<a name="customer-profile"></a>[Customer profile](OPERATIONS.md#customer-profile) ·
<a name="customer-access-cases"></a>[Customer access cases](OPERATIONS.md#customer-access-cases) ·
<a name="customer-api-keys"></a>[Customer API keys](OPERATIONS.md#customer-api-keys) ·
<a name="in-app-service-notices"></a>[In-app service notices](OPERATIONS.md#in-app-service-notices)

### [Sources, devices and pool](SUPPLY.md#sources-devices-and-pool)

<a name="private-connection-storage"></a>[Private connection storage](SUPPLY.md#private-connection-storage) ·
<a name="desktop-sign-in-and-paired-devices"></a>[Desktop sign-in and paired devices](SUPPLY.md#desktop-sign-in-and-paired-devices) ·
<a name="change-pool-membership-from-desktop"></a>[Change pool membership from Desktop](SUPPLY.md#change-pool-membership-from-desktop) ·
<a name="copy-desktop-api-sources"></a>[Copy Desktop API sources](SUPPLY.md#copy-desktop-api-sources) ·
<a name="add-an-api-source-in-the-admin-panel"></a>[Add an API source in the admin panel](SUPPLY.md#add-an-api-source-in-the-admin-panel) ·
<a name="refresh-the-api-source-catalog"></a>[Refresh the API source catalog](SUPPLY.md#refresh-the-api-source-catalog) ·
<a name="choose-a-generation-protocol"></a>[Choose a generation protocol](SUPPLY.md#choose-a-generation-protocol) ·
<a name="api-source-lifecycle"></a>[API source lifecycle](SUPPLY.md#api-source-lifecycle) ·
<a name="pool-members-and-activity"></a>[Pool members and activity](SUPPLY.md#pool-members-and-activity) ·
<a name="model-display-order"></a>[Model display order](SUPPLY.md#model-display-order)

### [Server account supply](SUPPLY.md#server-account-supply)

<a name="subscription-keys"></a>[Subscription keys](SUPPLY.md#subscription-keys) ·
<a name="partner-oauth-switches"></a>[Partner OAuth switches](SUPPLY.md#partner-oauth-switches) ·
<a name="copilot-origin-change"></a>[Copilot origin change](SUPPLY.md#copilot-origin-change) ·
<a name="account-bridge-setup"></a>[Account bridge setup](SUPPLY.md#account-bridge-setup)

### [Local account workspace](SUPPLY.md#local-account-workspace)

### [Funding and request execution](EXECUTION.md#funding-and-request-execution)

<a name="wallet-credits"></a>[Wallet credits](EXECUTION.md#wallet-credits) ·
<a name="voluntary-refunds"></a>[Voluntary refunds](EXECUTION.md#voluntary-refunds) ·
<a name="first-funded-text-request"></a>[First funded text request](EXECUTION.md#first-funded-text-request) ·
<a name="automatic-admission-and-manual-ceilings"></a>[Automatic admission and manual ceilings](EXECUTION.md#automatic-admission-and-manual-ceilings) ·
<a name="reporting-storage"></a>[Reporting storage](EXECUTION.md#reporting-storage) ·
<a name="closed-ledger-snapshots"></a>[Closed ledger snapshots](EXECUTION.md#closed-ledger-snapshots) ·
<a name="customer-reports"></a>[Customer reports](EXECUTION.md#customer-reports) ·
<a name="model-status"></a>[Model status](EXECUTION.md#model-status) ·
<a name="native-text-streaming"></a>[Native text streaming](EXECUTION.md#native-text-streaming) ·
<a name="native-ultra-interactions"></a>[Native Ultra Interactions](EXECUTION.md#native-ultra-interactions) ·
<a name="gemini-text-continuation"></a>[Gemini text continuation](EXECUTION.md#gemini-text-continuation) ·
<a name="gemini-cached-contents"></a>[Gemini cached contents](EXECUTION.md#gemini-cached-contents) ·
<a name="responses-websocket"></a>[Responses WebSocket](EXECUTION.md#responses-websocket) ·
<a name="funded-image-generation"></a>[Funded image generation](EXECUTION.md#funded-image-generation) ·
<a name="direct-https-outbound-approval"></a>[Direct HTTPS outbound approval](EXECUTION.md#direct-https-outbound-approval)

### [Configuration and HTTP](EXECUTION.md#configuration-and-http)

<a name="public-model-prices"></a>[Public model prices](EXECUTION.md#public-model-prices) ·
<a name="owner-economics"></a>[Owner economics](EXECUTION.md#owner-economics) ·
<a name="public-model-status"></a>[Public model status](EXECUTION.md#public-model-status) ·
<a name="landing-activity"></a>[Landing activity](EXECUTION.md#landing-activity)

### [Verify](VERIFICATION.md#verify)

<a name="simulating-disk-pressure"></a>[Simulating disk pressure](VERIFICATION.md#simulating-disk-pressure) ·
<a name="measuring-hosted-requests"></a>[Measuring Hosted requests](VERIFICATION.md#measuring-hosted-requests) ·
<a name="named-point-recovery-tests"></a>[Named-point recovery tests](VERIFICATION.md#named-point-recovery-tests) ·
<a name="web-and-outbound-fixtures"></a>[Web and outbound fixtures](VERIFICATION.md#web-and-outbound-fixtures)
