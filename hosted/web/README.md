# Relay Hosted web

[Russian translation](README.ru.md)

Set the site's [name and logo](../server/README.md#name-and-logo) once in the
server configuration. Pages, dashboards, docs and tab icons use those settings.
Responses examples use the site's origin plus `/v1`; the development preview
uses `https://relay.example/v1`.
`/?client=relay` connects Relay Desktop with a customer key. `/?client=claude` opens the Claude Code CLI guide;
`/?client=claude-desktop` shows the app’s [gateway settings](https://claude.com/docs/third-party/claude-desktop/gateway).
Both Claude guides use the URL and key of an Anthropic Messages gateway, not the Hosted Responses endpoint.
`/docs` covers Responses, Claude Messages and Gemini Generate Content text requests,
with JSON/SSE examples, request status, retry rules and an OpenAPI download.
The footer links to `/legal` for the operator's policies and support. Both pages are public.
Use the local setup command to register the first owner's passkey in this web app.
After setup, open `/admin` to sign in with the passkey. If you're already signed in, you'll see Overview.
Both overviews show token breakdown, cache share, generation speed,
posted API charges and request counts. The owner can also
select All time over retained history.
Select a chart interval to open the same UTC bounds in owner `/admin/usage`.
Requests and Errors share filters; an exact request ID opens its retained
timeline and separates the posted customer charge from the supplier valuation.
Errors shows the observed stage and explanation when retained, with filters for
stage, origin, category, severity and code.
With [customer sign-in configured](../server/README.md#restricted-customer-sign-in),
the owner can confirm a set of testers or pause access. `/login` verifies their
identities. The signed-in cabinet uses the same sidebar and mobile drawer as
the preview. Overview shows rolling usage. The header avatar jumps to
Profile → Account & security. Open a dialog there to edit the name, link email,
change the password or sign out of this browser. Password recovery opens the
[configured provider page](../server/README.md#enable-email-sign-in) from an email session.
Under API keys, customers can issue, replace and revoke personal keys. Copy a new key
before closing the result. Copy the invite link and check rewards in Profile → Referrals.
Account & security also holds 2FA and configured Google/Telegram links.
Manage browser sessions below it.
`/admin/connections` has **Accounts**, **API sources**, **Proxies**,
**Automations** and **Trash**. **API sources** (`?tab=api`) lists saved sources;
**Proxies** lists sources with saved proxy bindings, without showing credentials.
Assign a proxy when adding or copying an API source. Provider account sign-in
and quota automations aren't available in the server panel yet. Use the pencil to open **Models**
with the saved route's
[automatically refreshed catalog](../server/README.md#check-a-model-in-the-admin-panel).
On local HTTPS with the qualifier running, use **Settings → Check model**.
The Desktop panel in API sources lets the owner [grant or revoke scoped access](../server/README.md#pair-a-desktop).
Overview, request history and pool review are optional pairing permissions.
With pool review enabled, the owner [confirms a single membership change](../server/README.md#change-pool-membership-from-desktop) with a passkey in the same panel.
In `/admin/pools` the owner [manages admitted connections](../server/README.md#pool-members-and-activity)
and sees which ones have a request in progress. **Pool → Models** (`/admin/pools?tab=models`)
holds catalog order, tariffs, templates, source policy and publication. `/app/models`
renders the effective customer catalog with exact rates and copyable IDs.
The table does not infer publishers, context or comparisons from a model ID.
In `/admin/notifications`, the owner saves and confirms
[in-app notices](../server/README.md#in-app-service-notices) for qualified customers,
who see them in the header bell.
From the customer Overview, open a chart interval to see the same report in `/app/usage`. `/app/profile`
shows the current wallet and links each charge or correction to its request.
The current receipt can explain a failure and offer status refresh or support
copy. Saved reports and CSV retain only the receipt and its accounting data.
The [report limits](../server/README.md#customer-reports)
apply to server data, not development fixtures. Checkout remains on the
[Hosted roadmap](../../docs/hosted/HOSTED_RELAY_ROADMAP.md).

This React/TypeScript/Vite package has its own entry point, dependencies and build.
Both frontends import presentation helpers and base styles from
[`shared/frontend`](../../shared/frontend). Hosted web builds without Desktop.

## Local development

From `hosted/web/`:

```powershell
bun install --frozen-lockfile
bun run dev
```

Open `http://127.0.0.1:1441/`. After installing dependencies, `bun run web:dev`
from the repository root starts the same server. Development uses synthetic
fixtures; the production build excludes them and simulated authenticated sessions.

## Dashboards and synthetic data

| Entry | Sections |
| --- | --- |
| `/` | One scrolling page: intro, public model prices, API connection and contact |
| `/app/overview` | Overview, Usage, Models, Status, Keys, Profile |
| `/admin/overview` | Overview, Connections, Pool (including Models), Usage, Notifications, Profile |

`src/features/app/routes.ts` owns dashboard routes. Unknown sections show Page
not found. Customer and owner surfaces are separate; the customer has no role
switch. `/preview.html?page=…` is a development-only entry to the customer UI.
Owner Overview, Usage and request details use the same screens in development
and on the server. Development reads the usage fixture; the server reads the
authenticated owner API.

Development operations change an in-memory snapshot, not a server. Under
**Connections → Accounts**, drop a Zenith Desktop export (`zenith.json`, v1/v2)
onto the page or choose the file in **Import**. Preview shows masked email labels
and sign-in methods. A page-local identity fingerprint detects repeats; matching
names alone do not. Sessions, notes and proxy credentials are not imported. Automations
can be edited in the preview; they do not start a countdown or reset a quota.
Connections, pool membership and account economics use synthetic data. Adding a connection
does not admit it to the pool; admission requires confirmation. Restoring a
trashed connection does not rejoin the pool or resume a paused connection.
On cards with direct 5-hour or weekly quota data, drag the quota bar to set
the corresponding usage cap. Drag it back to 100% to remove the cap.
Reloading resets window-local changes. Catalog edits can also reach other open
preview tabs, as described below.

The production entry fetches `/api/hosted/v1/public/config` on its own origin.
A closed installation shows its name and closed state; with an incompatible or
unavailable API it shows a connection error, not a dashboard. `/login` and
`/admin/login` use only the running server's customer and owner sessions. Only
the separate local setup command serves `/setup/owner`. Use `serve --web-dist` for the ordinary built site; an
external static host must not rewrite API routes to `index.html`.
The pricing section uses `/api/hosted/v1/public/models` without cookies; see the
[server settings](../server/README.md#public-model-prices) for opting in.

## Catalog and connections

- Owner catalog edits synchronize between live preview tabs through
  `BroadcastChannel`. Without it, edits stay in the current tab. Closing all tabs
  loses them. This is not persistence, authorization or tariff publication.
- A fresh `/app/models` preview shows the landing's illustrative price sheet.
  Owner edits replace it with the shared catalog projection; `/preview.html?page=models`
  opens that projection directly. Display order does not change rotation,
  route availability or charges.
- API connection editing affects demo data only. It does not accept provider
  keys or make provider requests. Quota and source refresh remain unavailable
  until API integration. Local accounts are never imported into this preview.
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

Fixture changes and local arithmetic test presentation consistency. They do not
implement server-side pricing, settlement, access checks or live provider support.

## Design and localization

[DESIGN.md](DESIGN.md) owns current visual patterns and interactions.
[PRODUCT.md](PRODUCT.md) describes the product scope. Local Golos Text fonts and
their SIL OFL license are in `public/fonts`.

English is the default and fallback; browser language does not override it.
Russian and Simplified Chinese dictionaries load on selection or restoration of
a saved preference. Theme and language can use localStorage; storage failure does
not block the UI. Language changes retain drafts and filters and synchronize
between tabs. Late dictionary responses cannot override a newer selection.

To add a language:

1. Add `src/i18n/messages/<locale>.json` with the English dictionary's keys and
   matching placeholders. Components use semantic `t("common.save")` keys.
2. Register its code, name, short label, direction, week start and dynamic import
   in `src/i18n/registry.ts`. A flag in `LanguageFlag.tsx` is optional; the short
   label is the fallback.
3. Run dictionary/unit checks and inspect long labels, dates, mobile layout,
   keyboard controls and text direction before enabling it.

Numbers and dates follow the selected locale; stored dates remain ISO and money
arithmetic remains integer microUSD. Identifiers and provider data are not
translated. Keep primary documentation in English and translations in separate
locale-specific files. URL-based language selection is not implemented.

## History, keys and navigation

Request history and payment history are separate. Filters and pagination operate
on the loaded snapshot, not server pages. Overview uses rolling periods ending
at `snapshot.asOf`; Usage's Today starts at midnight UTC. Empty chart intervals
and unknown charges are not fabricated observations or free usage.

Cached tokens are part of input; reasoning tokens are part of output. Execution
and accounting states are independent. Hosted usage presents customer charges,
not Desktop API-equivalent estimates. Final live charges must come from the
authorized Hosted API, not browser calculations.

Demo keys can be copied before closing the result and are not stored or put in URLs. Creation,
reissue and revocation affect preview state only; reissue does not automatically
revoke the old key. Demo top-ups change window-local state without calling a
payment provider. Confirmed sign-out ends the local preview, not a server session.

Diagnostics downloads an allowlisted summary without prompts, responses,
credentials or Desktop state. Error, disconnected-backend and settlement warnings
remain visible even where the preview does not repeat a demo label.

## Separate launcher window

1. Run `bun run web:dev` at the repository root.
2. In another terminal, run `bun run app:dev`.
3. Select Hosted, then Open Hosted demo.

The development-only `hosted-preview` window uses a fixed loopback address and
InPrivate/incognito mode, with no Desktop capabilities. Arbitrary navigation and
new windows are blocked. Reopening focuses the existing window; closing it leaves
the local API running. Release builds hide the button and reject the command.
Browser tests with mocks do not establish real WebView2 acceptance.

## Structure

- `src/features/`: pages, view models and presentation logic.
- `src/components/`: shared UI and copying with a manual fallback.
- `src/i18n/`: locale registry, loading and dictionaries.
- `src/preview/`: development entry, fixtures and in-memory operations.
- `tests/unit/`: presentation, arithmetic, unknown values and data boundaries.
- `tests/e2e/`: routes, interactions, themes, localization and responsive layout.

## Checks

From `hosted/web/`, run `bun run test`, `bun run build` and `bun run test:e2e`.
Chromium setup, prerequisites and targeted commands are in the
[web preview checks](../../docs/CONTRIBUTING.md#web-preview). CI checks this
package separately. The production preview command uses port 4174; browser tests
use port 1442 rather than the development server's 1441.

Future service contracts are in the [Hosted architecture](../../docs/hosted/HOSTED_RELAY_ARCHITECTURE.md)
and [web design plan](../../docs/hosted/HOSTED_RELAY_WEB_DESIGN.md). Passing UI
checks does not complete backend, authentication, billing or installed-WebView
acceptance.
