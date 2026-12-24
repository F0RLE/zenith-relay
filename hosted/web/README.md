# Relay Hosted web

[На русском](README.ru.md) · [Server installation](../server/README.md) ·
[Code map](../../docs/architecture/README.md#interfaces-and-client-profiles) ·
[Target screens](../../docs/architecture/HOSTED_WEB_TARGET.md#screen-inventory)

The web app uses the Hosted server for sign-in, saved connections, requests and
receipts. If the server is unavailable, the app reports the error.

| Goal | Start here |
| --- | --- |
| Work against a local server | [Local development](#local-development) · [Server setup](../server/README.md#install-locally) |
| Check what a user can do | [Public pages](#public-pages) · [Customer workspace](#customer-workspace) · [Owner workspace](#owner-workspace) |
| Trace a request | [Live updates and charges](#live-usage-and-charges) · [Owner filters and costs](#requests-and-costs) |
| Change the web app | [Project structure](#structure) · [Design and localization](#design-and-localization) · [Checks](#checks) |

## Public pages

Set the site's [name and logo](../server/README.md#name-and-logo) once in the
server configuration. Pages, dashboards, docs and tab icons use those settings.
Responses examples use the site's origin plus `/v1`.
`/?client=relay` explains how to connect Relay Desktop with a customer key. `/?client=claude` opens the Claude Code CLI guide;
`/?client=claude-desktop` shows the app’s [gateway settings](https://claude.com/docs/third-party/claude-desktop/gateway).
Both Claude guides use the URL and key of an Anthropic Messages gateway, not the Hosted Responses endpoint.

- `/docs` covers Responses, Chat Completions, Messages, Gemini, image requests
  and status checks. It includes examples, retry rules and the downloadable
  [client API schema](../server/inference.openapi.yaml). Search across text
  and image topics by title, API path, field or error code.
- `/legal` answers common questions and shows the operator's published
  [documents and support links](../server/EXECUTION.md#configuration-and-http).
  Documents with local text open in a reader with a shareable URL.
- `/status` shows [current conditions](../server/EXECUTION.md#public-model-status) and
  monitored availability over 24 hours or 7 days without sign-in. Paused or
  unavailable models remain visible until withdrawn. Gray intervals lack
  complete measurements. The page refreshes every minute while visible.

## Customer workspace

With [customer sign-in configured](../server/OPERATIONS.md#restricted-customer-sign-in),
open `/login`. The customer workspace and the owner panel are separate.

Visible model and status pages and landing page prices refresh every minute
and on reconnect. Scheduled price changes trigger a read in the customer
workspace at their deadline. Background model and status reads do not keep
a customer signed in.

- **API keys** (`/app/keys`): issue, replace or revoke personal keys. Copy a
  new key before closing the result.
- **Models** (`/app/models`): check the current offer, exact prices and
  copyable IDs. The table does not infer capabilities or prices from a name.
- **Status** (`/app/status`): check your [own requests and completions](../server/EXECUTION.md#model-status)
  over 24 hours or 7 days. Select a model name for its current condition.
  Opening this page does not probe providers.
- **Usage** (`/app/usage`): search by request ID or filter by execution, model
  and API key. Open the filters menu for protocol, transport and accounting. Download
  CSV or JSON for all matches in the selected [report](../server/EXECUTION.md#customer-reports),
  not just the visible page. Select a chart interval in **Overview** to inspect
  [requests in that interval](#live-usage-and-charges).
- **Profile** (`/app/profile`): copy the invitation link and check rewards
  under **Referrals**. The header avatar opens **Account & security** for
  linked methods, display name, 2FA and sign-out. Confirm a new method after
  returning from the provider. Password recovery requires an email session
  with a [configured provider page](../server/OPERATIONS.md#enable-email-sign-in).
  Without a display name, the part of the verified address before `@` is used.

## Owner workspace

After [owner enrollment](../server/README.md#choose-an-installation), open
`/admin` and sign in. An existing owner session opens Overview.
The [owner profile](../server/OPERATIONS.md#owner-profile) uses the same account
controls and also lists active sessions for both cabinets.

**Overview → Servers** (`/admin/overview?tab=workers`) shows the read-only
primary first. [Add or manage an auxiliary worker](../server/README.md#add-a-remote-worker)
here, not in **Pool → Members**. A worker does not add a provider account.

### Connections and Desktop

The default tab at `/admin/connections` depends on the installation:

| Configuration | Default tab | Account actions |
| --- | --- | --- |
| No account controller | **API sources** | No account inventory. Proxies and Trash remain available. |
| [Server account supply](../server/SUPPLY.md#server-account-supply) | **Accounts** | Sign in using the methods the server and web app both support. No account import, export or move to Desktop. |
| [Local development workspace](../server/SUPPLY.md#local-account-workspace) | **Accounts** | Also supports account import, eligible exports and moves in the Windows launcher. |

Both account modes add **Automations**. For a local move, open the trusted
HTTPS localhost workspace in the Windows launcher's
embedded owner panel. Select accounts and choose **Move to Desktop**. This
removes them from the server. Add them to the Desktop pool separately. If
interrupted, reconnect to the same server and select **Resume account move**.

**Add source** offers OpenAI, Anthropic, Google Gemini, and a custom endpoint.
**Proxies → Import proxies** saves a list of HTTP(S) proxy addresses in the
server vault. Search, rename, export addresses without credentials, or remove
unused proxies there. Choose **Saved proxy** when adding an API source.
Import does not probe the proxy or change existing routes. Hosted outbound
policy still applies. The pencil opens **Settings** with the saved endpoint,
protocol, and proxy status. **Generation** shows the route's
[automatically refreshed catalog](../server/SUPPLY.md#refresh-the-api-source-catalog).
After signing in, open `/admin/connections?tab=api#desktop-access` for
[API source copy review](../server/SUPPLY.md#copy-desktop-api-sources) or
to [review or revoke device access](../server/SUPPLY.md#desktop-sign-in-and-paired-devices).
Desktop owner sign-in uses the server address, not a pairing invitation.
Overview, request history and pool review are optional pairing permissions.
With pool review enabled, the owner [confirms a single membership change](../server/SUPPLY.md#change-pool-membership-from-desktop) with a passkey in the same panel.

### Pool and publication

In `/admin/pools` the owner [manages admitted connections](../server/SUPPLY.md#pool-members-and-activity)
and sees which ones have a request in progress. **Pool → Add** uses the Desktop
picker. Search, plan and status filters preserve hidden selections. **Select shown**
affects only eligible rows in view. Hosted admits accounts and API sources
separately; changed accounts and API rules must be selected again. A new API source saved from
**Pool → Add** stays outside the pool until a verified model is admitted separately.
**Pool → Model rules** (`/admin/pools?tab=models`) lists each model, its
input, output, cache read and available cache write prices, and its publication
switch. Writes with different retention times have separate rates. Select a model for tariffs
and sources, or the **Model** heading for search and group controls.
While visible, the pool refreshes accounts, model rules, publications and
open account quotes every ten seconds. Discovery never enables a new model
or replaces a published price.
In `/admin/notifications`, the owner saves and confirms
[in-app notices](../server/OPERATIONS.md#in-app-service-notices) for qualified customers,
who see them in the header bell.

### Requests and costs

Both overviews show tokens, cache share, generation speed and request counts.
Customers see posted charges. Owners see [Profit](../server/EXECUTION.md#owner-economics)
with revenue, expenses and margin, and can select **All time** over retained history.

In `/admin/usage`, filter by execution, model or pool source, or select
**Only requests with issues**. Enter an exact request ID to open the receipt.
It shows the customer's charge or hold, available timings and tokens, and the
main issue if known. The [owner API](../server/OPERATIONS.md#owner-usage)
provides additional error filters, the dispatch timeline and supplier costs.
JSON export uses the selected filters and time range.

Use **+** beside Profit with all models selected to record a subscription.
Wallet deposits are not usage revenue.
Where **Payment methods** is available, the owner can save the minimum, suggested top-ups and
invoice limit without a merchant. Saving these settings does not enable checkout.
**Refunds** is in the same section.

<a name="history-keys-and-navigation"></a>

## Live Usage and charges

In both workspaces, the first page of **Usage** follows new requests while
visible and online. Updates pause on older pages, in request details and in
a hidden tab. Return to the live list to catch up. A chart interval keeps its
UTC bounds; select a rolling period to follow new requests again. **Today**
starts at midnight UTC. Charts update separately. None of these reads runs a model.

One request stays in one row. The icon shows execution, not payment.

| Cost | What it means |
| --- | --- |
| **Held** | Funds are reserved, not spent. Hover, focus the cell or open details to see the amount. |
| **Calculating…** | The final amount is pending, even if the response has arrived. |
| Amount | The posted charge after credits. A confirmed release without a charge shows zero. |

A fast request can appear already priced. Missing usage is not zero. Cached
tokens count toward input; reasoning tokens count toward output.

Customer report links preserve the original receipts until the report expires.
In **Profile → Balance**, a wallet entry with a request ID can open the current
receipt instead. It may offer a status refresh or a support reference.

## Local development

Use a local Hosted server with its own PostgreSQL, vault and workers for feature
development. Serve the regular build from the directory passed to `serve --web-dist`.
To rebuild those files after edits, run from the repository root:

```powershell
bun install --cwd hosted/web --frozen-lockfile
bun run web:dev
```

The watcher writes `hosted/web/dist` by default. Pass
`--outDir ABSOLUTE_DIST` when the server serves another directory, or use the
local launcher if it already runs the watcher. Reload a browser tab after a web
rebuild; restart the relevant local service after a Rust or config change.
Local and remote Hosted use the same server entry and APIs. Before deployment,
install the [release package](../server/README.md) on a separate test instance and check
sign-in, migrations and the features being shipped. Verify the intended
[account mode](#connections-and-desktop); a local import test does not
exercise the standard server's private account link.

Optionally pass `--mode local-hosted-PORT`. An open owner tab at that exact
`https://localhost:PORT` renews its idle window. The eight-hour limit and recent
verification window stay unchanged. In this mode the embedded Desktop owner
panel checks for new web builds every five seconds while visible. It reloads
the current URL once the new files are available and editors and writes are
finished. This does not update the Desktop executable.

In that mode, `VITE_RELAY_LOCAL_TEST_OWNER=1` lets the embedded Desktop sign-in
use an enrolled test owner instead of a Windows Hello prompt. The local launcher
can also set `VITE_RELAY_LOCAL_DESKTOP_APPROVAL=1` to accept the public request
from a verified local Desktop process. Both flags are public build settings,
not credentials. Without the launcher and a valid proof, access stays closed.
Browser sign-in, server verification and any second factor are unchanged.

The regular build reads `/api/hosted/v1/public/config` on its own origin.
The server determines which sign-in methods and registrations are available.
Customer `/login` and owner `/admin/login` use separate sessions. Only the
local setup command serves `/setup/owner`. A missing or incompatible API shows
a connection error. Do not rewrite API routes to `index.html` on a static host.
The landing reads `/api/hosted/v1/public/models` without cookies for
[public prices](../server/EXECUTION.md#public-model-prices).

Signing in does not enable generation. A paid request needs a route to the
API worker, a customer key, sufficient funds and a published model.

## Catalog and pricing

- Account economics are API-equivalent estimates, not customer charges or
  provider costs. Shared quota counts once per ledger; cost recovery requires
  paired usage and purchase-price evidence. Partial totals stay approximate.
- Unknown quota, price, balance and usage stay unknown, not zero. Expired quota
  does not become a fresh full allowance. A catalog entry is not availability
  evidence; service-status history stays neutral without monitoring data.
- `src/features/models/model.ts` defines the displayed offers. Catalog and editor
  rates are decimal USD per million tokens with up to 12 fractional digits;
  wallet amounts are integer microUSD. Published tiers, context bands and comparisons
  belong to the server contract; the UI does not infer them from model names,
  maximum context or request history. Missing rates are not borrowed from another
  tier, and cache-write durations remain separate.

## Design and localization

See [product scope](PRODUCT.md), [visual patterns and components](DESIGN.md#overview)
and [target interactions](../../docs/architecture/HOSTED_WEB_TARGET.md#screen-inventory).
Local Golos Text fonts and their SIL OFL license are in `public/fonts`.

English is the default and fallback; browser language does not override it.
Russian and Simplified Chinese dictionaries load on selection or restoration of
a saved preference. Theme and language can use localStorage; storage failure does
not block the UI. Language changes retain drafts and filters and synchronize
between tabs. Late dictionary responses cannot override a newer selection.

To add a language:

1. Match the combined English keys and placeholders in `src/i18n/messages/<locale>.json`,
   omitting sections supplied by `shared/frontend/i18n/<locale>.json`.
   All three languages share `poolHealth`; English and Russian also share
   automation and transfer errors. Translate semantic keys such as `t("common.save")` at render time.
2. Add its code, native name, direction and week start to `src/i18n/registry.json`.
   Set `shared` to `true` for a non-English locale with a shared dictionary.
3. Run dictionary/unit checks and inspect long labels, dates, mobile layout,
   keyboard controls and text direction before enabling it.

Edit email copy under `customer.mail.*` in the same dictionaries. The Hosted
server embeds these messages at build time; a web-only update does not change
sent emails.

Numbers and dates follow the selected locale; stored dates remain ISO and money
arithmetic remains integer microUSD. Identifiers and provider data are not
translated. Keep primary documentation in English and translations in separate
locale-specific files. URL-based language selection is not implemented.

## Structure

This React/TypeScript/Vite package has its own entry point, dependencies and build.
Both frontends import presentation helpers and base styles from
[`shared/frontend`](../../shared/frontend). Hosted web builds without Desktop.

- `src/main.tsx`: the application entry.
- `src/features/`: pages and view models. `owner/OwnerEntry.tsx` composes
  domain folders such as `owner/accounts/`, `owner/pool/` and `owner/pricing/`.
- `src/api/`: Hosted API clients by domain. `src/pricing/` owns Hosted sale calculations.
- `src/components/`: Hosted-wide UI and copying with a manual fallback.
- `src/i18n/`: locale registry, loading and dictionaries.
- `tests/fixtures/`: synthetic examples shared by unit and browser tests.
- `tests/unit/`: presentation, arithmetic, unknown values and data boundaries by domain.
- `tests/e2e/application/`: server-backed renderer with mocked API responses.
- `tests/e2e/support/`: Playwright helpers and API responses.
- `tests/integration/`: browser scripts used by server and installation checks.

## Checks

From `hosted/web/`, run `bun run test`, `bun run build`, `bun run test:built`
and `bun run test:e2e`. `test:built` checks the compiled customer catalog and
installation branding and the local embedded rebuild flow with synthetic responses.
Chromium setup, prerequisites and targeted commands are in the
[Hosted web checks](../../docs/CONTRIBUTING.md#hosted-web). CI checks this
package separately. `bun run preview` serves the compiled site on port 4174;
Playwright starts Vite on port 1442.

Future service contracts are in the [Hosted target architecture](../../docs/architecture/HOSTED_TARGET.md)
and [web design plan](../../docs/architecture/HOSTED_WEB_TARGET.md). Passing UI
checks does not complete backend, authentication, billing or installed-WebView
acceptance.
