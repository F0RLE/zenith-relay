# Hosted web: target screens and interactions

This is the target interface, not a list of features available in every
installation. For current behavior see the [web app](../../hosted/web/README.md);
to locate a component or its backend, use the [architecture map](README.md).

Start with a task in the [screen inventory](#screen-inventory). Follow its
WS identifier to the detailed interaction, then use the [evidence matrix](#screen-to-package-and-evidence-matrix)
to find the owning [roadmap package](../roadmaps/HOSTED.md#hosted-implementation-work-packages).
[Hosted architecture](HOSTED_TARGET.md#navigation-and-screen-responsibilities) owns
routes and permissions. Use its [report definitions](HOSTED_TARGET.md#metric-and-money-semantics)
and the [accounting contract](HOSTED_ACCOUNTING_TARGET.md) for numbers and charges.
For a change to an existing screen, [start with one action](#sequence-before-implementation).

Navigation: [principles](#design-principles) · [visual system](#visual-system) ·
[layout](#layout-and-responsive-behavior) · [components](#shared-components) ·
[screen inventory](#screen-inventory) · [public entry](#public-entry-and-sign-in) ·
[customer cabinet](#customer-cabinet) · [owner panel](#owner-panel) ·
[shared states](#shared-states-and-interaction-rules) ·
[handoff](#design-handoff-and-acceptance).

## Design principles

1. **One website, separate roles.** Start with the [product brief](../../hosted/web/PRODUCT.md).
   The [landing page](#ws-01--landing-page) explains the service and leads
   into the customer cabinet, not the owner panel. Never present illustrative
   activity as live traffic or use test data to fill an unavailable screen.
2. **Clarity before decoration.** The customer can answer: what is available, how
   to connect, what was used, what was charged and what action is safe now.
3. **Money and uncertainty are explicit.** Available, held, charged and pending
   are different labels, not interchangeable numbers. An error is not proof that
   a request was free. Missing data never looks like a successful zero.
4. **Shared presentation, separate authority.** Keep customer and owner
   sessions separate. A shared theme preference does not transfer a role,
   credentials, Desktop profiles, IPC or local controls.
5. **One obvious next action.** Each screen has a clear primary task. Secondary
   navigation is quiet; destructive and chargeable actions are never defaults.
6. **Original Relay design.** Reuse suitable licensed primitives, charts
   and Relay utilities with their notices. External references can inform
   tasks and failure cases, not supply screens, CSS, branded assets or copy.
   Keep Desktop's own layout outside this scope.

## Visual system

### Color tokens

Use the [color roles](../../hosted/web/DESIGN.md#colors) and
[focus states](../../hosted/web/DESIGN.md#workspace-navigation-and-focus).
Verify hover and keyboard focus separately, including forced colors.
Disabled controls retain a readable label; explain a non-obvious restriction nearby.
Do not reuse the error color merely because a tariff or balance is expensive.
Project acceptance requires at least 4.5:1 for ordinary text and 3:1 for necessary
control boundaries/indicators against their adjacent background. Check rendered
combinations, not just the tokens in isolation.

### Typography, spacing and surfaces

Follow the design system for [typography](../../hosted/web/DESIGN.md#typography),
[icons](../../hosted/web/DESIGN.md#iconography), [layout](../../hosted/web/DESIGN.md#layout),
[control sizes](../../hosted/web/DESIGN.md#buttons) and [overlays](../../hosted/web/DESIGN.md#hosted-overlays-and-supporting-states).
Use sentence case. Align comparable amounts, counts and durations on the
right with tabular numerals and explicit units. Label unfamiliar icons;
they do not replace status text or provider names. Use only permitted assets.
Keep authenticated data out of theme and language preferences.

### Language, numbers and time

Use concise descriptions of the current function, state and next action.
Keep necessary warnings visible; supporting detail belongs with the relevant action.
Follow the [web localization guide](../../hosted/web/README.md#design-and-localization). Changing locale
does not restart a payment/login operation or translate machine model IDs/codes.
Keep source documentation and its example copy in English. Additional languages
belong in separate locale files or explicitly localized documents.
Allow longer Russian labels to wrap; never solve overflow by shrinking everything.

Follow architecture's exact money and UTC report definitions. Wallet headlines
may be compact, but an adjacent accessible disclosure exposes the exact value;
small nonzero request charges display six decimals. Never
recalculate a debit in the browser. Display USD explicitly at first occurrence
and in every export/confirmation; label token counts with their own units.

Reporting controls and chart axes say UTC. Row/detail timestamps are explicit UTC
in the first release. Local-time equivalents may be supplementary in detail and
announcements, always with timezone/UTC available. Use an em dash with explanation
for unavailable values, not `0`, `NaN` or a blank cell. A timestamp says whether it
is request start, journal posting, observation or scheduled effective time.

## Layout and responsive behavior

Use the [workspace shell](../../hosted/web/DESIGN.md#hosted-workspaces-and-entry)
and [page compositions](../../hosted/web/DESIGN.md#hosted-page-compositions).
Keep the logo linked to `/`, API documentation linked to `/docs` and sign-out
inside Profile. Show setup and security actions only where supported. Let
content grow for zoom and localization without changing reading order.

### Public shell

Align the hero, pricing, connection and footer with the existing landing column in
[the web design system](../../hosted/web/DESIGN.md). Keep the mark on the left,
language, theme and cabinet entry on the right; no extra section-navigation menu.
The sticky header must not cover anchor headings or focused fields.
The footer keeps API guide and policies/support links centered between the
wordmark and Back to top.
No fixed deployment domain or unverifiable trust logo.

Use the installation name and logo together without a product suffix. The
default sword-Z stands alone on the page and sits on a mint tile in the tab.
Render custom artwork at its own aspect ratio and use it for the favicon too.

### Customer shell

Keep the existing rail, responsive drawer and six [primary destinations](../../hosted/web/src/features/app/routes.ts)
in order: Overview, API keys, Usage, Models, Status, Profile. The header holds page
context, notifications, language and theme; account security is a contextual task,
not a role switch or another sidebar item. Show a service-condition banner only
when relevant. The mobile drawer traps focus, closes on explicit action/Escape
and returns focus to its trigger.

### Owner shell

The Overview header uses the customer layout with owner period controls.
Overview, Connections, Pool, Usage and Notifications are shared.
The server adds Payment methods outside the runtime workspace. Referrals
follows the main sections. Published model configuration stays in Pool.
Sign-in stays outside the workspace. Link guarded setup, security, refund
and audit tasks from their owning context without adding sidebar entries.
No CSS class or selected role grants permissions.
The customer cabinet is a separate authenticated destination, not an admin preview
that can display another customer's session. Do not show an impersonation button.

### Reflow rules

- Summary cards: four columns when they fit, two on medium widths, one on narrow
  widths; current wallet groups remain visually separate from period summaries.
- Two-column detail: main area 2/3 and supporting facts 1/3; stack in reading order
  on narrow screens. Forms do not become multi-column below 768 pixels.
- Filter rows wrap without losing labels. On mobile show period and active-filter
  count, with remaining filters in a full-width sheet and Apply/Reset actions.
- Tables keep keyboard-accessible headers/actions. Mobile shows priority fields
  and expandable detail; optional horizontal scrolling is only inside a labelled
  table region, never the whole page. No required action is hidden offscreen.
- Request detail: one shared [receipt dialog](../../hosted/web/DESIGN.md#request-receipt) with one inline technical
  disclosure. On mobile fit the viewport with a visible heading and close control.
- Dialog: maximum 480 pixels for confirmation, 640 for a short form. Complex tasks
  use a page. On small screens dialogs fit the visual viewport and software keyboard.
  Never stack modal dialogs; complete step-up and return to the pending action.
- [Charts](../../hosted/web/DESIGN.md#hosted-charts) retain an accessible
  table; pinching, dragging and hover are not required to read data.

## Shared components

| Component | Content and behavior contract |
| --- | --- |
| Page header | One H1 and the controls needed for this task. A read-only page need not have a primary button or a subtitle. |
| Action button | Verb plus object; default, focus, hover, submitting, disabled-reason and result. Submission locks the same operation, not the entire page indefinitely. |
| Field group | Persistent label, optional hint, input, inline error; required marker explained once. Never use a placeholder as the only label. |
| Amount display | Exact server value/currency/basis; distinguish current, held, posted and pending. Copy exposes the safe exact value. |
| Status badge | Icon, text and semantic tone. Execution and accounting get separate badges; unknown is not success or automatic error. |
| Summary card | Metric name, value/unit, population/period, freshness/coverage and optional drill-down. No zero or percentage until evidence exists. |
| Filter bar | Labelled UTC period, supported dimensions, active filters, Reset and bounded refresh. Unsupported combinations are explained, not silently ignored. |
| Data table | Fixed meaning/order, server sort/filter/cursor, pending/empty/error states and explicit row actions. Sorting never changes the query's authorization scope. |
| Chart panel | Title/unit, population, legend, coverage/as-of, tooltip by pointer/focus and Show table. Gaps remain gaps; legend choices cannot change financial totals. |
| Detail sheet | Stable title/ID, state, facts, relevant actions and Close; preserve parent filters/scroll on return. Authorized fresh read required for deep links. |
| Notice/banner | Severity, concise fact, next action and timestamp when relevant. Persistent service/financial warnings are not dismissible toasts. |
| Toast | Short nonessential confirmation, not the only proof of a financial operation. Never auto-copy a secret or read sensitive detail aloud. |
| Confirm/step-up flow | Action, target, consequences, current revision and Confirm/Cancel. Require fresh proof only per server policy; no action is executed by completing proof alone. |
| Code/copy block | Protocol-specific safe example with placeholder secret; explicit Copy, success/failure feedback, no token in the URL, telemetry or saved preferences. |
| Pagination/export | Bounded cursor navigation and authorized asynchronous export. Preserve filters/snapshot; show expiry, partial coverage or bound instead of silently truncating. |

## Screen inventory

The two sidebars follow the [route registry](../../hosted/web/src/features/app/routes.ts)
in the order below. WS IDs describe tasks, not additional navigation. Follow the
[customer walkthrough](HOSTED_TARGET.md#first-customer-request-walkthrough)
or the [owner import walkthrough](HOSTED_TARGET.md#from-connection-import-to-first-offer)
to see how the tabs connect.

| Customer tab | What the person can do | What they get |
| --- | --- | --- |
| Overview `/app/overview` (WS-03) | Choose period/model; open a chart interval in Usage. | Requests, tokens, spend and recorded speeds in that window. One contextual next step for a new or blocked account. |
| API keys `/app/keys` (WS-06) | Create, copy once, edit limits, reissue or delete with inline confirmation; retrieve nonsecret client setup. | Masked list and effective policy. Reissue rotates the secret in the same row. |
| Usage `/app/usage` (WS-04) | Filter the request list by model, key or outcome, search by ID, open a receipt or export the selection. | Own execution result and charge status separately, with coverage and exact historical charge. No resend. |
| Models `/app/models` (WS-05) | Inspect granted offers, compare published context bands, copy a model ID. | Model, protocol and applicable prices. Changing the displayed band does not configure the client. |
| Status `/app/status` (WS-05) | Choose 24h/7d, find a model and inspect an interval by pointer, keyboard or touch. | Observed availability and scoped request/latency samples, or no evidence. No check/probe button. |
| Profile `/app/profile` (WS-07/08) | Top up and inspect receipts, copy an invite link, or set up an authenticator. | API funds and holds stay in Balance. Referrals shows aggregate rewards separately. |

| Owner tab | What the owner can do | What changes |
| --- | --- | --- |
| Overview `/admin/overview` (WS-13) | Choose 24h/7d/30d/All time; open a chart interval in Usage, record a subscription or inspect [Servers](#servers-and-execution-roles). | Platform charts including [profit, revenue, expenses and margin](../../hosted/server/EXECUTION.md#owner-economics). Reading never restarts, tests or opens the service. |
| Connections `/admin/connections` (WS-14) | Add/reauthenticate Accounts; edit an API's purchase rates, default markup and per-model selling prices; import/bind Proxies; park, trash or restore. Open the membership action when needed. | Protected inventory and pricing drafts. Saving an API does not admit it to the pool or publish an offer. |
| Pool `/admin/pools` (WS-15) | Members: add from inventory, edit member rules, pause/resume, remove, configure rotation and per-model routing, see active model/member. | Acknowledged membership or policy revision. A live highlight is observed work, never the predicted next member. |
| Pool → Model rules `/admin/pools?tab=models` (WS-16) | Find and reorder models; manage tariffs, discounts and model access. | Keep the published tariff visible and separate from drafts and purchase costs. |
| Usage `/admin/usage` (WS-20) | Filter platform history/errors, inspect a request, or follow an exact workspace filter to a guarded case. | What executed, what was charged, what remains unresolved. No replay, prompt viewer or editable charge. |
| Notifications `/admin/notifications` (WS-10) | Create/edit/discard a draft; review audience, confirm publication, then check delivery. | One in-app notice per eligible recipient/revision. Saving a draft or reopening the tab sends nothing. |
| Payment methods `/admin/payment-methods` (WS-19) | Review payment options and refunds where available. | Saved preferences do not enable checkout. |
| Referrals `/admin/referrals` | Review payout requests and record completed transfers. | Keep referral balances distinct from API funds. |
| Profile `/admin/profile` (WS-22) | Manage owner security or sign out. | Sign-out ends the session in the current browser. |

**Outside the sidebars:** WS-01/02 handle public entry and customer sign-in;
WS-10 is the customer's bell. WS-09 remains
removed. Owner sign-in (WS-11) and setup (WS-12) lead to the same owner workspace.
Reach pairing, support/refunds, operations and audit
from the [owning context](HOSTED_TARGET.md#owner-browser-navigation).
WS-24 applies everywhere, not as a destination.

**What stays out of the cabinet:** no onboarding dashboard, playground or paid “test” button;
no provider accounts, proxy/rotation settings or customer directory in the
cabinet; no permanent admin menus for exceptional cases; no duplicate price,
wallet or notification editor. Do not add a control just because an API exists:
omit unsupported actions; explain a temporary blocker beside a real action.
Keep a way to recover a payment, key issue or import after the original tab closes.

## Public entry and sign-in

### WS-01 — Landing page

**Entry:** public `/`. With sign-in configured, guests see Start and signed-in
customers see Open cabinet. Wait for the session check before showing either. Never
render personalized balances into public/cacheable HTML.

**Composition:** hero, centered prices (`/#pricing`), then a compact API guide
strip (`/#connection` → `/docs`) and the footer. Short wheel or swipe gestures
can center the hero or prices below the sticky header; the guide and footer
remain in ordinary flow. Fast bursts, reversals, tall content and reduced
motion keep native scrolling.
New input interrupts centering.
If the session expires before a cabinet link on the landing page is followed,
open sign-in there. Theme and language require no account.

**Before paying:** visitors can browse all published text models without signing
in, one company at a time, starting with the first in catalog order. Share the
Models toolbar: company on the left, published input ranges in the center when
available and the 1M/1K token unit on the right. Show exact input/output rates and
sourced official comparisons where available. Keep the
unit and any base-rate limitation in the table's accessible description.
On price hover, focus or tap, show the selected range's published rates,
including cache reads and priced writes. Do not repeat the token unit or add a visible footnote.
Preserve server order and server-calculated savings. Link to `/app/models`
for tariff details when a visible row shows only base rates.

**States/actions:** public configuration failure shows neutral branding and an
unavailable message, not another installation's defaults. If prices cannot load,
retain the explanation but replace the table with an explicit unavailable block.
When the server confirms no publications, omit the pricing section and its link.
If the hero has no entry action, link to the connection guide instead.
Visible login methods and whether registration is open come from policy.
A maintenance/closed banner is above the hero; do not hide outage/support links.

**Mobile:** hero keeps text above its labelled diagram. Pricing rows reflow
into a two-column grid with labelled rates; there is no horizontal page overflow.

**Linked site pages:** put **API guide** (`/docs`) and **Policies and support**
(`/legal`) in the footer. Link to the same guide from the key setup example and
to the operator's terms/refund policy before checkout. Neither page needs sign-in.
The proposed **Image Studio** (`/studio`, not enabled in this build) follows the
[sign-in and key selection flow](HOSTED_TARGET.md#entering-studio-with-a-relay-key).
After sign-in, show the key picker before the model controls. When there are no
keys, put **Create key** in the picker's place; it opens **Keys** in the cabinet,
not an inline form. Once a key is selected, show its eligible models and rates.
If the selected key or offer becomes unavailable, do not switch it silently.
Keep these entries out of both sidebars. Use the content and branding of the
[current installation](HOSTED_TARGET.md#public-source-and-operator-installations).

### WS-02 — Customer sign-in and return

**Entry:** the landing sign-in panel, the dialog on public reading pages,
`/login`, or a protected customer route without a valid customer session.
Store only a validated same-origin destination, not arbitrary redirects.
Returning to a protected detail still requires a fresh authorized lookup.

**Composition:** the landing keeps the heading in the green field and groups
the enabled methods on the right, with Back above them. On phones the green
field fills the screen behind a single column. Use one **Sign in** flow and
carry invitations from the link without a code field. The separate entry page
keeps a centered column with brand/back-to-site, vertical provider buttons,
required policy disclosure, and support and theme/language controls. Do not render empty
email/password fields, unsupported password reset or a duplicate registration
form. Customer Google/Telegram/OIDC sign-in is not owner sign-in.

**Flow:** choose an enabled method and return through its configured callback.
After verification, resolve the existing account or create it if registration
is open, complete 2FA if enabled, and open Overview or the validated destination.
First registration shows only required policy acceptance; no preselected optional
marketing consent. Same-email identities are not silently merged. Identity
linking starts in the signed-in account context instead.

**States:** user cancelled, provider temporarily unavailable, attempt expired,
identity needs explicit linking, registration closed and session confirmation
unavailable each get a safe explanation/action. A failed callback does not dump
provider content, authorization codes or tokens. A duplicate return cannot create
another account. Once session verification is unknown, offer a safe session check,
not repeated side-effectful account creation. No automatic switch to a different
provider that might sign the user into a different account.

**Mobile:** one-column form, no scrolling background illustration. Browser-native
provider controls remain usable with the software keyboard, zoom and back gesture.

## Customer cabinet

Each customer page uses the customer API only. The displayed customer is the
authenticated personal workspace, never a chosen owner-panel filter. Each passport
inherits WS-24's loading, denied, unavailable and session-expiry behavior.
After session verification, use the shared sidebar and mobile drawer. Place API
keys after Overview and Profile at the bottom. Place the Balance shortcut
before the notification bell, language code and theme.

### WS-03 — Overview

Use the same layout as the owner overview with customer-scoped data. Start
with the model and period controls, then tokens and cache hits, performance,
posted API charges and requests. Show both speed lines by default: generation and
including wait time. Settlement details stay in Usage.
Use the [server's report windows](HOSTED_TARGET.md#overview-and-chart-layout).
Selecting a bucket opens
Usage with the same model, exact UTC bounds and report revision. Missing samples
stay missing. Keep wallet and key shortcuts in the rail, notices in the bell and
request lists/breakdowns in Usage; do not repeat them above or below the charts.

**First visit:** show at most one relevant next action in the empty state, from
confirmed account data: no eligible offer → Models or support; unresolved top-up
→ its payment status rather than another checkout; no funds → Balance; funded
but no usable key → Keys; key and funds but no history → the client setup in
Keys. The user can navigate freely and create a key before funding. With history,
remove the hint. A failed read is not a new account; a filter with no matches
offers Reset, not onboarding. On phones keep the same order, stacking the charts.

### WS-04 — Usage and safe request detail

The [current live list](../../hosted/server/EXECUTION.md#customer-reports)
shares its cost cell across both roles. See the [funded browser checks](../roadmaps/HOSTED.md#funded-request-regression-checks)
and [pre-release load checks](../roadmaps/HOSTED.md#adaptive-reservation-and-live-usage).

**Header:** `Usage`; one history list with filters for model, API key and outcome.
Filter, reset, refresh or export the selection; none sends inference.
Below: query summary/as-of, compact totals, request table and cursor navigation.

**Request table:** one logical request, one row keyed by `request_id`. Keep the
existing columns and the accessible execution icon next to UTC time. Use one
right-aligned **Cost** cell for the financial state; do not add a second row,
status column or success message. Keep its width stable as the value changes.

| Committed state | Cost cell | Detail |
| --- | --- | --- |
| Active hold | Held | Show the reserved amount on hover or focus and in the dialog, also available by touch. It is not spend. |
| Awaiting settlement, even after a successful response | Calculating… | Explain what is pending and any amount still held. Do not show zero. |
| Posted charge | Formatted net amount | Show the basis and any correction. Distinguish estimates from confirmed charges. |
| Confirmed release without charge | Formatted zero | Explain the release. It does not prove the request succeeded. |

Show an unknown state when evidence is unavailable. Display only states actually
observed; a fast request may appear already priced. Keep the 8/16/32 row choices
within server bounds. Do not invent a total-page count for cursor pagination.
Revoked keys retain safe historical labels.

**Live view:** on entry read the current selection. Subscribe to scoped Usage
events only while the rolling first page is open, visible and online. Show a
matching request on admission, not just at settlement. Treat events as change
signals, not receipts. Batch changes and refresh affected rows and totals from
the same committed revision, without reloading the screen or scanning the
archive per event. Preserve row identity, focus and scroll. Apply the current
filters when a row changes state.
Ignore stale responses and duplicate events. On return or reconnect catch up
once, even if events were missed. Stop the subscription when leaving or hiding
the tab; do not poll in the background.

Keep pinned reports, selected chart buckets, cursor pages and exports tied to
their snapshot. Do not replace an open receipt underneath the reader. Reconcile
deferred changes on return to the live list, not by mixing report revisions.

**Request dialog:** show model, outcome, key and UTC time alongside the net charge
or active hold. Explain pending charges and errors before the usage breakdown.
Do not double-count cache or reasoning tokens. Technical details contain the
copyable request ID and known request parameters, plus the public error code
and any posted correction when applicable. Keep tariff versions, supplier data,
internal IDs, prompts, answers and links to wallet activity out of this dialog.
Offer safe guidance and Copy support summary for a current request with an issue.

**Export flow:** [Download CSV or JSON](../../hosted/server/EXECUTION.md#customer-reports)
exports the filtered snapshot, including rows beyond the current page.
JSON adds retained customer-safe diagnostics; CSV does not. If the selection
is too large, ask the customer to narrow it. Never return a partial file.
For a future queued aggregate export, show filters, coverage and bounds
before creation. Refresh recovers the same job; check access again at download.

**States/mobile:** missing usage is Unknown, estimated charge has its basis, and
expired detail links to retained aggregate information only where available.
Unknown execution offers status/support, never blind resend. Mobile rows keep
model/time, both states and charge visible; the remaining fields move to detail.
Closing the dialog restores filters/scroll. A direct `id` query opens only the
current customer's permitted record and does not disclose an unauthorized ID.
Opening a report row uses that snapshot, without a link to the current record
or a separate read that could mix a newer charge with the old chart total.

### WS-05 — Models and prices

**Composition:** the landing's centered `Pricing` block inside the customer
workspace. Browse one publisher at a time, up to ten models per page (four on
narrow or short screens), in the authorized
[catalog order](HOSTED_TARGET.md#pool-model-controls-and-catalog-order).
Show a single known publisher as a label. For multiple groups, offer only
those groups in the menu.

**Rows:** copyable model ID, aligned input/output prices and, when available,
catalog or verified official comparisons and savings for the selected range.
The unit menu switches both columns and their details between USD per million
and per thousand tokens without changing the input range or discount.
Protocol, cache pricing and context belong in
the row details. Phones stack prices with labels; the workspace keeps native
scrolling. No key action or internal inventory.

**Detail:** the server chooses the displayed pricing variant. Show published
context bands once: a single band is static, two switch inline, more use the
existing compact selector. Leave missing bounds blank. Units remain unambiguous
in column labels/accessible descriptions; exact component rates and effective
revision are inspectable. This is a comparison, not a runtime tier selector.
Keep model-ID copy separate from key creation. Show unavailable or not-granted information
only where the server deliberately exposes that public descriptor; no hidden-catalog
discovery via client guesses. Scheduled revisions show effective time and scope;
historical request prices stay in Usage.

The restricted catalog supplies the exact model ID, native protocol, published
input/output/cache-read rates and nullable publisher in the saved display order.
Group unknown publishers under **Other** when there are known groups. Omit
unpublished context and cache details; keep explicit zero rates.

**States:** no authorized models points to support/account policy; temporary
capacity is different from absent grant, disabled route or missing tariff. A model
without a complete qualified price cannot look ready for paid use. Do not present
roadmap connectors as available options.

**Status (`/app/status`):** keep 24h/7d in the heading. Place the company menu
at the start of the table toolbar, before the legend and search.
Start at the first catalog company, as on the public status page.
The selected company scopes the totals and
model history; search only narrows the model rows. Show cache
hits per model and in the server's overall total, not as an average of model
percentages. Read only the
[authorized history](HOSTED_TARGET.md#model-status-history).
Missing samples stay neutral with accessible text; fewer observations are not
an outage, 100% uptime or a measured zero latency. Latency uses measured
time to completion, with sample coverage in the detail.

### WS-06 — API keys

**Header:** `API keys`, primary Create key. Use the existing inline editor and
row actions, not a key-settings screen.
Group name and masked prefix in one cell. Show status, limits or expiry, and
the latest recorded request start for that key (dash if absent).
Show inherited limits/expiry once, not as unlimited. Put supported actions
behind the row menu; confirm reissue and deletion inline, with Cancel focused.
Never fetch a stored full secret for this list.

**Create form:** name, optional monthly spend limit and expiry; inherit the
workspace's server policy. Do not ask a user to reselect every allowed model.
Display narrower effective scope/limits when relevant; offer a restriction only
where supported. Units, reset time, inheritance and upper bounds are explicit;
empty is not Unlimited. Server field errors stay beside their fields.

**One-time result:** show Key created, Copy and Done, with a short reminder that
the key can only be copied here. Done closes the result in place; arriving from
Studio adds no return button. Provide the configured
inference base URL, exact model/protocol and a copyable placeholder configuration
here and from the masked key row later; the secret never returns with them. Never render
the secret, copy it automatically, put it in a URL or announce it through a live region.
Closing the result removes the option to copy, not the key. If issuance committed
but the response was lost, show the resulting masked key/status and the replacement
path; never silently issue another key or claim the key is absent.

**Edit/reissue/delete:** edit only server-supported mutable fields with revision
checks. Warn that reissue invalidates the old secret immediately. Keep the
key's pause, settings, usage and position; offer one-time copy in that row or detail.
The first Reissue or Delete click arms only that key's row. Show the target and
Confirm/Cancel inline; Escape, another row or navigation disarms it. A deliberate
second activation, not a double click or key repeat, submits once. Delete blocks
new use without cancelling dispatched work. Remove the row on acknowledgement,
preserve other loaded rows and keep past requests and charges in Usage.

**States/mobile:** empty list has Create key; expired entries remain readable.
Policy changes/conflicts require reload and review.
The mobile key row keeps the masked identity, status, policy, latest request and
accessible action menu.

### WS-07 — Billing, payments and refunds

**Profile → Balance:** available amount and inline Top up beside payment history,
stacked on phones. Show actual holds when they explain unavailable funds; avoid
a permanent reserve tutorial. Open individual receipts from their linked payments,
refunds or requests. Pending payments are history rows, not spendable funds.
Paginate payments and keep request charges in Usage.

**Top-up steps:**

1. Show the selected method's quick amounts as USD wallet credits in the order
   returned by the server. Show **Custom amount** and its limits only when allowed;
   fixed-only checkout has buttons and no amount field. Respect the server's
   method order: show one method by name, several in one selector. Switching
   methods clears an ineligible selection rather than changing the amount.
   With no eligible method, show `Top-ups unavailable` and leave balance and
   history visible. Each top-up is a one-time payment, not an automatic refill.
2. Review inline: amount paid, wallet credit in USD, fees/conversion if applicable,
   quote expiry, method and applicable policy. Change means requote, not local math.
   If the customer chooses another method while an invoice is open, keep that
   invoice available; only confirming the new quote creates a second invoice.
3. Create payment: one durable operation; redirect to the approved checkout.
   If the open-invoice limit is reached, show the count beside **Top up** and
   link to the customer's open payments in the existing history. Do not cancel
   the oldest invoice or submit the form automatically when a slot opens.
   Relay does not collect raw card details in its own generic form.
4. Return/status: stable payment reference, status and What happens next. Query the
   same payment; provider redirect text is never proof of credited money.
5. Confirmed credit: server acknowledgement, receipt where available, fresh wallet
   snapshot and Return to overview. Never show a success animation while pending.

**Payments table:** one row per invoice, even when the amounts match. Show creation
time (UTC), reference, method, amount/currency, wallet credit, status and Details/receipt.
Detail includes current state/history, quote facts, confirmed credit/refund and
permitted next action; no merchant secrets
or raw webhook. Show **Continue payment** on the history row only when the server
offers it; `Pending` alone is not enough. On click, open the same invoice. If it
was paid or expired in the meantime, refresh the row instead. When the outcome is
unknown, offer **Check status**, not a second checkout. Expired, cancelled and
failed payments remain distinct in history.

**Individual receipt:** posting time, operation and signed posted amount.
A request receipt links back to the request in Usage. Holds are shown separately
and cannot be counted twice.

**Refund flow:** permitted payment -> Request refund -> eligible amount and policy
from server -> reason when required -> review -> Submit request -> pending/approved/
rejected/paid outcome from the server. It is a request, not an instant credit button.
Show protected refund funds separately; no promise that account closure or a failed
generation guarantees a refund. Chargeback/review states give safe next actions.

**Mobile/error:** funds precede payment history; payment review is a readable full-width step,
not compressed modal columns. Critical confirmations do not auto-dismiss. If any
money mutation acknowledgement is lost, preserve the operation reference and offer
Check status; never display guessed balances or invite an unqualified duplicate.

### WS-08 — Settings and account security

**Layout:** Profile lists Balance, Referrals and Account & security.
The header amount jumps to Balance. Open Account & security from Profile.
Keep appearance controls in the shell. Referrals shows the calculated reward
separately from the API balance. The header shows the rate, its help and the
copy action. Show and select the URL only when copying fails. Help contains the
invite count, remaining turnover to the next rate and terms. In authenticator setup, show
the confirmation field below the manual key or on a separate step after the QR.

- Account & security shows configured sign-in methods and which are linked
  directly in the card. Use dialogs for edits and confirmations. Show password
  recovery only for an email session with a configured provider page.
- Linking a configured sign-in method requires fresh sign-in and confirmation.
  Email address equality does not link or merge accounts.
- The saved name takes precedence over the verified email name. **Sign out**
  ends the current session and returns to sign-in.
- Show the balance and payment history without top-up controls when no payment
  methods are available. Show invitation availability in the header. Omit the
  rewards block when empty; preserve earned rewards and the active payout when sharing is disabled.
- Notifications show supported event preferences and threshold semantics. External
  delivery appears only for a qualified channel with verified recipient/consent;
  in-app read status is not acceptance of a tariff or resolution of an incident.
- Only non-sensitive presentation preferences may persist in the browser.
- With a configured support link, **Close account** shows the workspace
  reference and how to save receipts and request a refund before closure.
  Contacting support does not change account state.

Each editable section has its own Save/Cancel state, revision conflict and result.
Navigating away warns about ordinary unsaved edits; credentials/proof are not saved
in a browser draft. Failed save never marks unrelated sections as successfully saved.

### WS-09 — Help

The sidebar and key page link directly to public `/docs`. The legacy `/app/help`
route returns the normal not-found state.

### WS-10 — Notices

**Entry:** header bell indicates unread state without a second badge; include
the state in its accessible label and respect reduced motion. Desktop
uses a right sheet; mobile uses a full-screen sheet. Header has Notifications and
Close, then a bounded newest-first list, pagination and Notification settings.

Each notice has type/icon, concise headline, absolute timestamp, read state and
one domain-approved action. Read/unread is independent of payment, incident or
price acceptance. Open rechecks target permission/current state; a deleted/expired
target gives a safe explanation. Notices are not HTML supplied by a provider.

Low funds opens Billing; payment opens its status; security change opens account
controls; scheduled change opens the published safe detail. Pending settlement
stays in Usage and the request receipt, without ringing the bell. Persistent
service restrictions remain in the page banner even after the notice is read.
Empty means no retained notices; failed load is not an empty list.

**Owner (`/admin/notifications`):** keep Draft, Publish and delivery progress
distinct. Confirm content and audience before the first send. Refresh or a lost
acknowledgement looks up the same publication; draft saving never rings a
customer bell. The customer's view contains no editor or delivery administration.

## Owner panel

Owner pages preserve local-pool capabilities and shared validation, not its exact
visual layout. They never infer owner authority from a customer login, client-side
role flag or direct URL. Browser routes and their API calls are separate namespaces.
Use the architecture's [owner navigation](HOSTED_TARGET.md#owner-browser-navigation)
and [permission boundaries](HOSTED_TARGET.md#owner-and-customer-permissions).

**Target launch journey:** provision the owner on the host → sign in with a passkey
→ open Access and diagnostics (`/admin/operations/setup`) → review customer entry, funding and recovery
→ add a connection → admit the member → review and publish a qualified offer
→ inspect the effective catalog. Return to readiness for the separately authorized
funded qualification and explicit opening. Saving an offer does not open the
service. On later visits Overview opens normally; show unresolved tasks only.
The [restricted modes](HOSTED_DEPLOYMENT_TARGET.md#service-modes-and-public-condition)
do not expose public activation. Do not render an enabled launch action
based on a successful login, registration or health check.

### WS-11 — Owner sign-in

**Entry:** `/admin/login`; `/admin` redirects here without a valid owner session.
Keep the compact **Owner sign-in** card. Lead with **Sign in with passkey**;
offer Google, Telegram or email only when configured for owner sign-in.
An identity linked only in the customer cabinet grants no owner access.
Keep recovery and the link back to the public site. There is
no public owner registration.

After the passkey ceremony or provider return, show an authenticator code field
in the same card only if the server requires 2FA. Allow paste and focus the field
when the step opens. An expired attempt offers a fresh sign-in, not a way around
the code. Use safe messages for cancellation, an unavailable method and refused
access; never disclose whether a submitted identity is linked. Open the validated
owner destination only after the [server verifies all required proofs](HOSTED_TARGET.md#administrator-sign-in-and-recovery).
Keep server-local recovery guidance available on desktop and mobile.

### WS-12 — Setup and launch readiness

**Layout:** title, current service mode and blocking-summary banner; left nine-step
checklist, right selected step; bottom Back/Next navigation plus a separate named
action for the current step. On mobile use a vertical step list and selected detail.
The checklist remains accessible after initial launch.

Use the canonical steps: Installation; Ownership/recovery; Public entry/sign-in;
Capacity; Money; Protection; Recovery/signals; Qualification; Public opening.
Every step shows requirement, current status, why it matters, observed time,
configuration/artifact revision, evidence expiry and allowed next action. Mark
not configured, pending, passed, failed, expired and not applicable distinctly.
Do not let an owner manually tick required technical/commercial proof as passed.

Opening a step reads stored status only. An active check has its own labelled
confirmation showing affected scope, external effect, duration/cost bound where
applicable and operation reference. Back/Next does not repeat a check. Refresh
recovers the same operation. Correcting configuration invalidates affected proof
and explains which steps must be repeated; it does not silently keep green badges.

Public opening shows the exact target mode, checked revisions, unresolved blockers,
customer impact and fresh-proof requirement. Enable only when the backend permits
the transition; refusal stays explicit. Separate qualification entry prerequisites
from successful qualification results, so the wizard cannot demand a test result
before authorizing its test. A written plan or synthetic fixture is not real launch
evidence. Do not display production-ready from a percentage-complete progress bar.

### WS-13 — Owner overview

**Header:** Overview title when the sidebar label is not visible, model and
period controls, and refresh. Show the exact UTC range for the selected
[report window](HOSTED_TARGET.md#overview-and-chart-layout), including All time.
Filter request errors in Usage. Background diagnostics use the owner API.

**Order:** show maintenance or an actionable incident only when applicable, then
the rolling-period charts, including **posted customer charges**. No permanent
top panel duplicating capacity data. Put current active members and their models
in Pool; queued work and physical attempts are not extra sales. Historical
filters never change current activity. Keep separately evidenced provider expense
in the relevant detail, not a guessed profit curve.

Click a model or source to open its permitted detail; request incidents open
filtered Usage. A card has no implicit Enable all, probe,
reauthenticate or retry action. On mobile show critical incidents before charts;
do not put essential warnings below a long analytics dashboard. Overview, Usage
and request details share the same rendering in development and on the server.

#### Servers and execution roles

Keep **Servers** inside the owner's [Overview](../../hosted/web/src/features/owner/workers/WorkerServers.tsx).
Show the primary host first, read-only. Use the [pool-style cards](../../hosted/web/src/features/owner/workers/WorkerCard.tsx)
for each machine. Identify its role, build, health and sample freshness. Show
active work against its effective limit, CPU and memory; expand in place for
queue or stream counts, network and link latency where reported. Missing is
not zero. Stale readings cannot establish readiness or new capacity.

**Available today:** [Add a remote worker](../../hosted/server/README.md#add-a-remote-worker)
enrolls a trusted [auxiliary worker](HOSTED_DEPLOYMENT_TARGET.md#remote-body-workers).
Explain that it processes request and response bodies. Network exit requires
separate approval. Task slots are not supplier slots. Pause stops new tasks
and shows draining until active work finishes; Resume keeps the same identity.
Confirm Disconnect separately: it revokes the link, not the remote service.

**Later:** [full execution on additional hosts](HOSTED_DEPLOYMENT_TARGET.md#execution-on-additional-hosts)
requires separate enrollment. Review the role, allowed routes and version
before enabling traffic. Show the server's readiness checks and any blocking
reason. Draining or revoking a host must not promise to move open streams or
repeat requests. Do not offer promotion of an auxiliary worker to primary.

### WS-14 — Connections and credential inventory

**Tabs:** API sources → add or edit; Proxies → import, rename and assign;
Trash → restore or guarded removal, no Add action. [Account-enabled installations](../../hosted/web/README.md#connections-and-desktop)
also show Accounts → add or reauthenticate, and Automations. Open the form for
the current tab without asking for the type twice. Search, filter or select
visible items without changing their state.

**Inventory cards:** safe label/family, credential/auth state, pool membership,
enabled models, observed quota with known renewal timing, last refresh/action and
menu. Show freshness and partial data; additional resets are separate and appear
only where supported. API source cards show safe endpoint/label and masked
credential metadata, never query credentials or full secrets. Endpoint display is
sanitized.

**Card detail:** show authentication, observed models/quota, relevant settings
and recent events for this source; no empty tabs for unsupported features.
Private owner metadata never appears in customer Usage or public APIs.
Refresh displayed status is a read; Check source/Refresh credentials is a separate
explicit domain action with scope and any external effect disclosed.

**API purchase control:** edit **Purchase** and **Sale** separately. Label the
sale multiplier explicitly: `100%` is cost, `125%` is a `+25%` markup.
Configure the optional monthly USD cap with the owner API. The **$** view
in **Pool → Members** shows the UTC month, accounted spend, open reservations and
remaining allowance when capped. Keep **Provider balance** separate, in the
units the connector reports, with its freshness. The seller tops up directly
with the provider; there is no second wallet or checkout here. If new sends are
blocked, identify whether provider credit or the Relay limit needs attention.

**Import:** follow [SC-09: choose source, preview, confirm, inspect each result](HOSTED_TARGET.md#from-connection-import-to-first-offer).
For a qualified provider login use its consent flow; for a supported file show
only safe selectable rows.

**API provider editor:** the pencil and model count open **Models**. Use the
Desktop layout: model IDs grouped by known publisher, a count, per-connection
switches, and search for longer lists. Keep refresh history, verified models
and declared-only IDs under **Settings**.
**Purchase** and **Sale** show rates for checked models before and after pool
admission. The [shared price editor](#ws-16--models-and-tariffs) saves the
connection default and per-model overrides without publishing a customer tariff.
For a Desktop transfer, the browser opens pairing/status only;
Desktop selects the local data. The result's next action is **Review in Pool**,
not an automatic admission. An interrupted operation can be reopened by reference.

On HTTPS installations with web intake enabled, **API sources → Add source**
uses the Desktop layout with Hosted-supported presets, a masked key and an
optional proxy. A lost reply offers **Check connection save** without resending
the key. **Refresh model list** reads model IDs using the saved key and route;
it does not send a generation request or qualify models for paid traffic.
A revoked key uses the regular card with an error-colored cloud and a status
tooltip, not a separate details dialog.

**Proxies:** preview valid/error rows without echoing authentication. Choose the
connection's effective binding (specific, inherit, explicitly direct) and save
with its revision. Before removing a used proxy, show affected connections;
require explicit reassignment or leave them blocked, never silently send direct.
An authorized connection check is distinct from refreshing the list. No passive
speed tests or promise that a proxy reachable from Desktop works on the server.

**Action semantics:**

| Action | Confirmation and result |
| --- | --- |
| Reauthenticate/update credential | Name source and affected owner; complete approved flow, show saved/active revision separately, preserve old safe state on failure. |
| Add to pool | Review target pool, eligible models and implications; only authoritative admission success changes membership. |
| Park | Remove membership but keep connection/credentials; explain dispatched work and drain policy. |
| Disable / drain | Distinguish immediate block on new work from bounded completion of existing work; display real transition state. |
| Move to trash / restore | Explain retention and membership consequences; restore cannot silently reactivate or resurrect obsolete credentials. |
| Permanently remove | Confirm the named target and irreversibility in the active owner session. Financial and audit records remain. |
| Export credentials | Separate deliberate secret-export action with fresh proof, scope and protected delivery; no generic export from a filtered table. |

In the API inventory, pause/resume belongs in the source's **Actions** menu.
Park and trash confirm inline; a trashed card
offers restore in place. Show membership separately from pause and draining.
Pool → Members reads those states without treating a retained publishing
anchor as a member.

Bulk operations begin with current-page selection. All-matching selection, if
supported, names the bounded snapshot/count and allowed action; never assume every
filtered source is eligible. Review individual outcomes, revision conflicts and
partial failure; do not mark the whole batch successful after one acknowledgement.
Mobile cards keep label/auth/membership/quota freshness and Actions, with remaining
settings in detail. No hover-only credential or destructive controls.

### WS-15 — Pool

**Layout:** title and explicit pool selector only when more than one supported
pool exists; active configuration revision and pending-activation banner; tabs
Members and Model rules. Rotation settings open from Members, not a
third tab. Highlight observed active work only, never a predicted next member.
**Add member** selects saved eligible inventory.

Member cards show order, source label, enabled/draining state, model eligibility,
observed quota and active work. Reorder with accessible Move up/down controls;
dragging may be additional, never required. Park/remove membership is not Delete
connection. Explain stale state and revision conflicts before changing a live pool.

**Members:** the pencil opens the member's supported model switches, pause
state, note and applicable source settings. The rotation control opens *on this
tab*: only show supported modes and their relevant inputs (e.g. member order
or shares); cancel discards the draft. Read current member/model and simultaneous
work from the server. No animation from a click or preview speed, and no “next”.
Advanced route/quota/tool options appear only on a member/policy that supports
them, not as a permanent control strip.

The restricted API pool's pencil opens **Models** in the member editor, with
switches for the current catalog and checked models on that source. One
**Save** applies the whole draft. A conflict reloads the current
flags for review. **Settings** holds whole-connection pause, resume and removal.
Neither tab becomes a second price or publication editor.

Keep participant rotation separate from model display order. The rotation editor
uses the same strategy list as Desktop. The restricted API pool enables
**Automatic**, **Round robin** and **Primary & reserve**. **Expiring first**
is visible but disabled because the worker has no subscription expiry evidence.
Show member order controls only for the ordered modes; **Save** applies the current draft.
After a conflict show the current policy and discard the stale draft. Show the
saved mode beside observed dispatches without marking a predicted member. Quota
uses shared terminology with provider-specific units and windows; unknown data
is not unlimited capacity. Additional reset controls appear only when supported,
independently of quota display. Authentication methods vary by provider. A
provider account, an authorization method and a model publisher are distinct.

**Model rules** owns catalog order and publication. Open a row to edit the tariff
using the shared price editor. Draft, publication and effective state are distinct.
See WS-16 below for the editor and the storefront readback.

On a subscription offer with a qualified API alternative, show one owner control:
**Use paid API when subscription quota runs out** (off by default). In the
existing change review, name the exact offer and let the seller confirm which
API connections may be used. Show their purchase rates and monthly limit, or
**No Relay limit**; link to Connections to edit the purchase rates. Saving the rule
does not send a request or publish a new price. Keep a saved rule visible and
revocable even if its backup becomes unavailable. No extra rotation mode,
customer prompt or storefront badge.

Review shows changed fields, affected models/sources, validation and impact on new
versus in-flight requests. Save with expected revision, then display durable saved
revision and runtime activation independently. An activation failure is not success;
rollback is offered only through a qualified server action, not inverse browser
writes. Mobile uses stacked policy sections and full-width review.

### WS-16 — Models and tariffs

**Navigation:** `/admin/pools?tab=models` lists the model ID, publisher, publication
state, live rates and admitted source count. Search by name, ID or publisher.
Open a model directly on its prices and source cards without nested tabs.
One input-token range selector updates the comparison across all cards, not
the scope of the tariff. Preserve the search on return. Configure primary
supply and paid backup separately under **Members → Pool rotation settings →
Model routing**. Changing rotation order never grants backup permission.

**Editing a rule:** readable model name with exact ID available for copying/details,
supported operations/protocols, qualification/grant
evidence, effective availability, public-publication state, tariff completeness
and Actions. Qualification, publication and paid enablement are separate decisions.
No switch creates capability or upstream permission. Explain why a route is blocked
and which permitted setup action can resolve it without exposing data to customers.

**Pool ordering:** use the existing compact publisher-group pattern, such as
OpenAI with its model rows, under the [canonical model-order contract](HOSTED_TARGET.md#pool-model-controls-and-catalog-order).
Group headers collapse/expand and expose accessible reorder controls; model rows
move only within their publisher group. Dragging has keyboard/button equivalents.
Collapse changes presentation only, not enablement. Keep disabled rows editable
for the owner and retain their saved positions.

Align model name, configured state and price components in one table. On
narrow screens use labelled rows. Distinguish input, cache and output without
guessed zeroes. Customer views project the authorized order and published
tariffs, not private routes, draft prices or management switches.

**Shared price editor:** in Pool, show the live and proposed selling rates
side by side in USD per million tokens. Keep **Purchase prices** collapsed
until needed. In Connections the source is already selected; in Pool show a
source choice only when there is more than one. Switching the source changes
the purchase rates, not the model's selling rule. For subscription-only supply,
show fixed selling prices without inventing a token purchase cost.

For each model, show the inherited multiplier, a model override and the
resulting rates. Let the seller override individual components and clear an
override to inherit again. Mark missing fields and reject a supplier price
below cost, including at context-band boundaries. For a proposed public
tariff show which suppliers would no longer qualify. A cheaper eligible
supplier can still serve; a warning cannot make an excluded route eligible.
Review compares the proposed prices with the published ones and shows effective
time and reason. The [pricing rules](HOSTED_ACCOUNTING_TARGET.md#api-source-rates-and-the-public-tariff)
stay on the server. Customers see no purchase costs, markups or source picker.

**Publish flow:** distinguish a preview from a save that changes active prices.
Review the exact models and variants in the owner session. For increases show
the [immediate or scheduled choice](HOSTED_DEPLOYMENT_TARGET.md#price-and-model-change-walkthrough)
and optional inbox notice. Display pending/failed activation separately from
the effective price. Planned removal still requires notice.
Emergency restriction has a separate reasoned action and
does not reprice existing holds. Historical tariffs remain readable, never editable.
On mobile stack component/band rows, keep units visible and use a full-page review.

### WS-17 — Access and paired devices

Open **Paired devices** at `/admin/connections?tab=api#desktop-access` when authorizing or revoking a Desktop.
For key abuse, open only the affected customer's masked key from its authorized
case; show scope, expiry and last use, with guarded restriction/emergency revoke.
No browse-all key inventory, owner-issued customer keys or Applications launcher.
Customer instructions for connecting a client belong in Keys, not here.

Paired devices show label, granted scope, proof/expiry, last use and revocation.
Pairing has explicit begin/review/confirm/expiry steps with narrowly scoped authority;
it is not a persistent full-access token displayed on page load. Revocation explains
which future management actions stop and which ongoing domain operations remain
accountable. Show concurrent revision conflicts without silently recreating pairing.
Mobile keeps authority/scope/status visible before expandable technical details.

The pairing review grants only a subset of the
[Desktop Hosted scope](HOSTED_TARGET.md#desktop-hosted-scope): Overview,
Usage, and Connections and pool. Do not offer an all-admin scope. Customer
administration, balances/keys, payments, tariffs and installation/security settings
remain in the web owner panel; pairing must not grant these operations merely
because they are hidden in Desktop navigation. Display denied, expired and revoked
authority without silently upgrading or recreating the device grant.

**Explicit Desktop transfer:** show this as a separate paired-device operation,
not automatic synchronization or a website credential scrape. Desktop initiates
local inspection/selection; the owner sees scoped source/destination, sanitized
snapshot, differences, authority and the proposed credential/proxy bindings before confirming.
Show stage/drain/activation/verification and recovery states from the canonical
[transfer contract](HOSTED_TARGET.md#local-and-hosted-pool-transfer).
Saving a connection is not proof of safe ownership transfer. Failed acknowledgement
queries the existing operation; do not overwrite newer logins with an old snapshot
or silently retain two dispatch owners. No transfer is implied by opening Access.

### WS-18 — Customers

**Entry:** from a refund case or an exact workspace filter in
owner Usage. Open one authorized workspace, not a customer directory, Add user form
or empty global dashboard. Standard shared access follows the approved offer
policy; no one adds each new customer as a participant in the physical pool.

**Detail:** show the verified workspace reference and restrictions; expose only
the keys/limits, payment, request or audit evidence needed for the case. Link to
its authoritative record. No impersonation, raw session view or provider secrets.

Show the current access state and latest receipt. Suspend, reinstate and close
use inline review and [owner confirmation](HOSTED_CONTRACTS_TARGET.md#owner-confirmation-by-action).
**Check result** recovers the same
receipt after a lost acknowledgement. Limit/grant changes show affected keys,
not a silent policy overwrite. Money adjustments link
to WS-19's audited journal flow; no editable Balance input on the customer profile.
Deletion/closure follows reviewed retained-record policy, not hard-delete shortcuts.
On mobile keep customer context visible above case actions so an action cannot appear
to target the previous customer after a delayed response.

### WS-19 — Owner payments and money actions

**Entry:** Payment methods → Refunds opens the bounded list of refunds/payments needing action,
including when no inference request exists. An exact payment reference or a
customer case opens its detail directly. No permanent Payments sidebar or
all-customer banking dashboard. The case shows normalized
reference, customer, provider/method label, paid amount/currency, USD credit/hold,
current state and observed/posted time. Never add mixed currencies into one total.

**Detail:** authoritative intent/quote, external-event verification state, journal
links, refund encumbrance and retained reconciliation history. Display safe provider
correlation metadata, not raw webhooks, merchant secrets or customer card details.
Read refresh cannot trigger another provider payment or post a credit.

**Guarded actions:** approve/reject an eligible refund, perform a supported status
reconciliation, or propose an authorized journal adjustment. Each review shows
target, exact amount/currency, reason/reference, current policy/state, operation ID
and required fresh proof. A status recheck is not labelled Retry payment. Approval
does not claim money was returned before the domain records provider/journal proof.
Unknown external outcome remains pending review, not a green manual-success toggle.

Corrections append authorized compensating entries; no UI edits/deletes existing
postings or enters arbitrary SQL. Insufficient eligible funds/concurrent holds and
duplicate actions have specific outcomes. Use full-width mobile review; keep exact
amount and target visible above confirmation rather than only in a tooltip.

### WS-20 — Usage, errors and request details

**List:** `/admin/usage` with a seven-day UTC default. The toolbar offers period,
issues, execution status, model, pool source and exact request-ID lookup. Workspace,
key, accounting and diagnostic filters still work through links and the API.
Reset clears all applied filters except the selected period.
Use the [same live row and Cost cell](#ws-04--usage-and-safe-request-detail)
with owner-scoped events and reads; retain the owner source column and access rules.
For owner paging, chart intervals and JSON export keep the filtered UTC bounds,
not a fixed customer report. A new [owner read](../../hosted/server/OPERATIONS.md#owner-usage)
can reflect later settlement or a change in which requests have issues.

The Issues filter shows logical requests needing attention. Completed
execution with unresolved accounting remains visible with both states. Recovered
attempt failures and confirmed cancellation are optional filters, not automatically
red incidents. Keep logical, attempt, rejection, cancellation and accounting counts
distinct; an empty known-outcome denominator is unavailable, not 100% success.

**Request dialog:** `/admin/usage/requests/{request_id}` opens the same receipt
as a row in the filtered list, including in the embedded Desktop pane. Show the
primary observed problem once. Its code and known HTTP status belong in technical
details, not a second event log. Never infer delivery or an unknown cause.
Opening or refreshing the dialog cannot replay a request or probe a provider.

### WS-21 — Readiness and service lifecycle

Show intended mode, observed public condition and evidence freshness as separate
facts, with a guarded mode change. Background incidents, alert state and
temporary diagnostics are available through the owner operations API.

- Incidents show domain, safe code, first/last observed, current state, affected
  scope and permitted runbook action. Acknowledged is not Resolved. Empty retained
  events do not prove health; last successful observation is explicit.
- Backup shows completion/delivery/retention evidence; Restore qualification shows
  its separate tested revision/date/result. A scheduled or uploaded backup is not
  a proven successful restore. No restore-to-production shortcut is introduced.
- Mode change review shows source/target, reason, new admission/payment impact,
  drain behavior, late obligations and required evidence/proof. Closing/Closed is
  not a pause toggle; no one-click Reopen. Database outage cannot produce a claimed
  committed mode change. Failed acknowledgement recovers the same transition.
- Temporary diagnostics requires an allowlisted scope, reason, expiry,
  event/size budgets and fresh verification. The API returns remaining
  lifetime and budget; expiry and revocation are enforced server-side.
- A scheduled tariff/model/service change links to its authoritative revision
  and required notice. Use Notifications for a general broadcast.

Mobile stacks mode and readiness. Public status links must be reachable
independently of this backend.

### WS-22 — Owner settings

Enter a named configuration task from its setup/readiness step. Open
**Profile** (`/admin/profile`) from the bottom of the owner's sidebar. Reuse the
customer account and security panel, with active sessions alongside it on wide
screens and below it on mobile. Provide a form only for an operator change that
belongs to the service; quote host-managed settings read-only with a runbook link.
No general settings hub or web controls to rewrite deployment files/certificates.

General covers configured product name, own logo/theme, language defaults and
reviewed legal/support/status links. A labelled local preview is not published
configuration. No arbitrary HTML/JavaScript field or remote theme installer.
Customer sign-in shows configured providers and safe callback requirements; secrets
are write-only replacement fields with configured-state indicators, never reveal
buttons. Testing an integration is explicit and distinct from reading its status.

**Owner security** groups passkeys, linked Google, Telegram or email identities and optional
authenticator app 2FA in Profile. Show
link/unlink actions and confirmation. For 2FA setup, show a QR code and manual
setup key only during enrollment; enable it after verifying a code. After a
committed change to links or 2FA, explain why a new sign-in is required. Keep
recovery guidance and authorized pairing context here. Runtime policy values
show units, bounds and effects; unknown mandatory launch values remain blockers.

**Payment methods** opens the [checkout builder](HOSTED_ACCOUNTING_TARGET.md#payment-method-builder)
at `/admin/payment-methods` where available. A setup shortcut should lead to
the same editor, not another configuration page or the refund queue.
An empty installation shows one action:
**Add connection**. Pick an installed provider, fill only its fields, then choose
the methods to offer. For each method with a fee, show **Who pays the fee?**
with **Merchant** and **Customer** as the choices. If the channel allows only
one, show the fixed value instead of a switch. Show the callback address with
Copy when needed; a saved secret shows `Configured`, not its value. A compact
preview shows customer labels in order without starting payment.
**Save draft**, **Check** and **Enable** have
distinct effects. Show a failed check beside the field or method that needs work.
Existing connections are editable rows with their enabled methods and status;
support reordering without drag and disabling a method without deleting its history.

Under **Top-up amounts**, set **Minimum (USD)** and **Quick amounts (USD)**.
**Allow custom amount** starts on. Turning it off previews just the quick buttons;
if no valid quick amount is configured, show the error beside the list before publishing.
Keep **Open invoices per customer** in the same form; a lower limit affects new
payments only.

Each section has reviewable changes, expected revision, Save/Cancel and invalidation
impact on readiness. Sensitive updates require fresh proof. Lost acknowledgement
checks the saved revision, not repeated secret updates. A disconnect cannot expose
submitted secrets through recovery drafts. Mobile preserves labels and save/result
context. A restart/update requirement points to the documented operations flow;
it is not an automatic deployment triggered by saving branding.

### WS-23 — Audit

**Composition:** open History on a changed object, operation or incident, already
scoped to that target. Use bounded filters and a detail view, not a permanent
Audit sidebar or log console. Columns: time, actor/device, action, target safe ID,
result, change/operation reference and reason where authorized.

Detail shows allowlisted changed fields, before/after revisions, reason and links
to domain outcome. Secret fields show that a protected value changed, never its
old/new contents. Raw request bodies, credentials and unrestricted personal data
are excluded. Audit of an attempted action is not proof that money/access changed.
Rows are not editable or deletable through the panel; retention follows policy.
Export exists only if a bounded authorized contract is specified, not because the
table component happens to have an Export button. Mobile prioritizes actor/action/
target/result, with exact time/revision in detail.

## Shared states and interaction rules

### WS-24 — Loading, missing data and recovery

These states apply to every screen and each independently loaded panel. A working
header must not conceal a failed wallet panel, and one failed chart need not erase
safe unrelated content. The server's status/code, authority and evidence decide
the state; a loading timer never proves failure or success.
Within the open customer cabinet, keep the current tab visible while the next
tab prepares, then show its data, confirmed empty state or failure in one step.

| State | Appearance and explanation | Allowed next action |
| --- | --- | --- |
| Initial load | Stable page headings and structural skeleton; no fake numbers or shimmering financial amounts | Cancel navigation or wait; do not expose previous-user content |
| Background refresh | Existing safe current-scope data remains readable with refreshing/as-of label | One bounded refresh; no duplicate in-flight fetch or focus jump |
| Confirmed empty | Specific message: no keys, no retained requests or no configured sources; show the appropriate first action | Create/setup only where authorized |
| No filter match | Preserve filters and say no records match; do not imply there has never been usage | Reset/change filters |
| Partial coverage | Mark missing period/components and what can/cannot be concluded; chart gaps and unavailable totals remain explicit | Narrow range or inspect supported detail |
| Stale snapshot | Last observed time and explicit stale label; unknown current capacity/funds is not a current guaranteed value | Refresh/status lookup; guarded actions still revalidate server-side |
| Backend/network unavailable | Safe explanation and reference when available; retain only policy-permitted current-scope stale data | Read retry and independent support/status; no automatic money/inference resend |
| Session expired | Clear protected page/cache/secret display and return to the correct customer/owner sign-in with a safe destination | Reauthenticate; never use the other session type as fallback |
| Forbidden or absent object | Safe unavailable/not-found explanation without confirming another tenant's object | Back to authorized list or support |
| Revision conflict | Explain that the object changed; show safe changed fields/current revision where permitted | Reload and review; no silent overwrite or replay |
| Outcome unknown after mutation | Visible operation/reference and statement that the effect may have committed | Check the same operation's status; no new effect until domain policy permits |
| API/client incompatible | Stable shell with actionable version message and support/build context | Supported update/reload path; disable incompatible mutations, never coerce data |
| Maintenance/closure | Persistent server-projected condition, time and restrictions; keep permitted history/status/support | Follow the actual domain policy, not a blanket hide-everything screen |
| Deliberate navigation cancellation | No alarming global failure toast for an intentionally aborted obsolete read | New page/filter owns its current request |

Successful confirmations must say what is confirmed: key issued, payment created,
credit posted, refund requested, configuration saved or runtime activated. Avoid
one generic Done message for every intermediate state. Use `role=status`-style
polite feedback for ordinary updates; reserve urgent alerts for actionable errors.
Do not read secrets or every chart polling update into assistive technology.

**Unknown route and system page:** use the current safe shell, a concise not-found/
unavailable title, Back to overview/site and support. A boundary fallback contains
safe route/build/reference data only. No stack trace, automatic refresh loop or
blank screen that looks like a deleted account. An unauthorized object and absent
object do not disclose different cross-tenant existence information.

**Legal/support destinations:** the default site links to reviewed operator-configured
destinations; this specification supplies no invented legal text or ticket system.
If those documents are hosted within the chosen site, use a readable maximum-760-pixel
text column, H1, document version/effective date, section headings, accessible links
and print-friendly content; do not hide material terms in a modal. Link language
and availability are explicit. The public footer remains reachable without login
or a healthy customer API. New local legal routes require an explicit route entry,
not a catch-all page serving whichever external URL a visitor supplies.

### Navigation, filters and browser history

Canonical customer and owner route tables live in architecture. The browser query
allowlist below specifies presentation state, not a new API or authorization input:

| Scope | Allowed browser state | Boundary |
| --- | --- | --- |
| Public landing | Named section anchors; configured locale/theme preferences | No personalized IDs, key or identity callback material in landing links |
| Customer reports | `from`, `to`, `model`, `key`, `outcome`; `request` for own detail | UTC bounded range, public model ID and opaque own key/request IDs only; `key` is never a bearer secret |
| Customer profile | `#balance`, `#referrals`, `#security`; `#account` also jumps to Account & security. Legacy `tab` values still work. `id` opens a wallet entry. | Use only an opaque own wallet-entry ID. URL amounts or success flags are not evidence. |
| Owner reports | Supported time/model/source/customer/key/origin/category/stage/severity/state selectors | Bounded opaque authorized IDs/enums; no freeform provider body or unbounded query |
| Owner connection/pool detail | Supported tab and opaque object reference | Fresh authority/revision lookup; URL does not grant mutation scope |

Unknown/invalid parameters are rejected or safely reset with explanation, not
passed as executable filters. URL changes preserve only nonsensitive allowlisted
state. Owner request detail uses its canonical path. Restoring browser history
revalidates session/object access; back/forward never repeats a submitted mutation.
Use one history entry for a detail open and restore parent filters/scroll on close.
Do not trap the Back button in a cycle of modal and query-state updates.

Selecting filters cancels obsolete reads. Only the newest current-session/scope
response may render. Changing a filter resets its cursor; chart/table/export use
matching normalized filters and compatible snapshot evidence. Do not combine
wallet values from one account with graph data from another pending request.
Private page titles, query values and action payloads never go to public analytics.

Sign out targets the current customer or owner authority explicitly. Do not promise
that it revokes the other session class or all inference keys. Switching surfaces
clears protected client state from the previous scope and verifies the appropriate
session; retaining a cookie cannot justify displaying cached data from another role.
Back/forward cache restoration must undergo the same session/scope safety check.

### Forms, confirmations and copy behavior

Use immediate local format feedback for convenience and server validation for
authority. Field errors appear inline plus an accessible summary for multiple
errors. Preserve nonsecret current-form values during recoverable failures; never
persist credentials, authentication proof or payment-sensitive details as drafts.
Decimal money input stays an exact typed value, not a floating-point recalculation.

Submission displays progress and prevents another submission of the same effect.
Server payments, credential updates and inference continue after page navigation.
A slow operation stays pending with a safe reference/status action.
Use server deadlines/retry guidance; no frontend timeout converts pending to failed.
Ordinary unsaved edits get Leave/Stay; loss of one-time key copying gets a
different warning. Escape/back closes the view; committed operations stay active.

Fresh-proof prompts show action context before the platform ceremony. After proof,
revalidate target/revision and explicitly confirm the pending action; a successful
passkey gesture alone must not execute an outdated destructive request. Do not
stack a new confirmation on top of another modal; preserve the review in one flow.

Copy buttons name their target, copy only on explicit action and report success
only after the clipboard action succeeds. If blocked, permit manual selection
with guidance. No automatic clipboard reads or clipboard clearing promises.
Support copy is an allowlisted typed summary, not Copy entire page/console.
Money/secret/error explanations are visible in text, not only in hover tooltips.

### Dialog and detail inventory

| Surface | Opened from | Required review/result | Failure or dismissal behavior |
| --- | --- | --- | --- |
| Mobile filters | WS-03/04/20 | Supported fields, active-count, Apply/Reset | Cancel preserves applied query; no fetched data from an unsubmitted filter |
| Model detail | WS-01/05/16 | Appropriate public/customer/owner projection, exact bands and scope | Unauthorized/private fields never fall back into a public sheet |
| Customer request detail | WS-03/04 | Execution, usage, charge or hold, safe support | Expired/foreign detail has no raw fallback |
| Key creation / one-time copy | WS-06 | Own workspace, effective policy, confirmed issue, explicit copy warning | Lost response checks issuance; leaving cannot restore key copying |
| Key/session revoke | WS-06/08/17 | Exact target and future-use effect | Unknown result checks same action; no promise of refund/cancelled upstream work |
| Top-up review / payment status | WS-07 | Quote, fees/currency, stable reference and server state | Return/cancelled tab does not invent paid/failed state |
| Refund request / approval | WS-07/19 | Eligible amount, policy, reason and affected holds | Request/approval/returned money remain different states |
| Identity unlink / protected change | WS-08/22 | Remaining access, target and fresh-proof context | No last-login loss, silent account merge or secret draft |
| Server enrollment / disconnect | WS-13 | Machine, role, allowed work and one-time setup or revocation | Recheck server state after a lost reply. Never re-display an expired command or create a second link automatically. |
| Connection park/drain/trash/remove | WS-14/15 | Distinct action, active work, revision and retained obligations | Partial/stale result stays visible per source |
| Pool revision / tariff publication | WS-15/16 | Exact diff, affected scope, effective time and notices | Saved, scheduled and activated are separate results |
| Customer suspension / journal correction | WS-18/19 | Target, permitted consequences, reason and reference | No hidden balance edit or impersonation |
| Service mode / closure | WS-12/21 | Current/target mode, readiness, drain and late obligations | No fake committed transition on DB outage or one-click reopening |
| Temporary diagnostics | WS-21 | Scope, safe data, budgets, expiry, reason and proof | Stop/expiry enforced server-side; no indefinite capture after tab loss |
| Unsaved changes / secret-display exit | Applicable forms | Explain exactly what will be discarded versus already committed | Default safe action is Stay/Cancel; no accidental resubmission |

### Chart and table grammar

Follow the [shared chart presentation](../../hosted/web/DESIGN.md#hosted-charts).
Use line charts for observed continuous measures, bars for counts/posted charges
and stacking only for mutually exclusive normalized components. Do not use a pie
chart as the main billing display or combine counts/currency on an unlabelled axis.
Use stable model/series color assignments within a view; cap the visual series
count with an explicit aggregate remainder, while the accessible table retains
all authorized rows and reconciles. Distinguish series with labels/markers/dashes,
not color alone. Use theme-aware contrast checks for final chart palettes.

Axes show UTC interval and units; partial buckets are marked. Missing evidence
creates a visible gap, not zero, smoothed interpolation or an implied good state.
Tooltips and keyboard detail expose exact interval/value/completeness. Latency
shows population/sample count; no percentile averaging. For an unsupported
[period comparison](HOSTED_TARGET.md#overview-and-chart-layout), show Not available.
Do not animate counts from zero or use chart motion to imply incoming live work.

Tables show server-supported sorts only, distinguish selected row from active
operation and preserve selection scope on refresh. Bulk-selection messages name
the bounded set. Avoid row-wide click targets that make Copy/menu buttons open
detail unexpectedly. Numeric columns align; wrapped labels never overlap actions.
Export and Show table use the same metric/filter definitions as the chart.

### Accessibility, motion and privacy

Use semantic headings, landmarks, labelled controls, skip navigation and a logical
keyboard order. Visible focus is never covered by sticky headers or bottom actions.
Tab/menu/dialog behavior follows the chosen accessible primitives; verify it in
the rendered app rather than declaring compliance from a component's name.
After route changes focus the page heading appropriately; background refresh must
not steal focus. Close returns focus to a surviving trigger or a sensible fallback.

Support 320-pixel reflow, text enlargement and 200%/400% zoom without page-wide
horizontal scrolling or unreachable actions. Test actual Russian labels, long
model IDs and six-decimal amounts, not only short English fixture data. Clipboard,
charts, code blocks, tables and native passkey handoff must work without a mouse.
Do not rely on hover, red/green color or animation as the sole explanation.

Keep ordinary transitions subtle, roughly 120–180 ms, and respect reduced motion.
Essential warnings and financial results do not disappear on a timer. Optional
toasts are supplementary; modal deadlines come from the server and remain readable.
No third-party session replay, unsolicited support uploads or page-content tracking.
Private routes are not included in public sitemaps/previews and carry appropriate
no-index intent, which is not a substitute for server authorization/no-store.
Public social metadata contains only reviewed generic product text and own artwork.

### Core English wording

#### Outcome badges

Map the [canonical states](HOSTED_CONTRACTS_TARGET.md#canonical-execution-and-accounting-states)
to presentation without changing their transitions. Pre-admission activity remains
separate from admitted request rows; show a phase only when the API exposes it.
Customer `active` is a grouping, not another persisted state. Owner detail may show
finer phases, but it uses the same underlying execution/accounting evidence.

| State dimension | Canonical value | English caption | Visual meaning |
| --- | --- | --- | --- |
| Execution | `received`, `admitted`, `reserved` | Preparing | Neutral; no claim of provider execution or completion |
| Execution | `queued` | Queued | Informational; bounded wait, not a failed request |
| Execution | `dispatched`, `streaming` | In progress | Informational; output/terminal evidence is still independent |
| Execution | `completed` | Completed | Success for execution only, not a settlement result |
| Execution | `incomplete` | Incomplete | Warning with evidenced reason; not automatic refund eligibility |
| Execution | `failed` | Failed | Failure; safe cause explanation, not automatic blame on Relay or an account |
| Execution | `cancelled` | Cancelled | Neutral confirmed cancellation; disconnect alone does not select this badge |
| Execution | `uncertain` | Outcome unknown | Warning; Check status/support, not an inferred retry |
| Accounting | `none` | No accounting record | Neutral; no claim that usage was free |
| Accounting | `held` | Held | Informational hold, not a posted additional charge |
| Accounting | `held_for_reconciliation` | Reconciling | Pending accounting; retain its actual deadline/basis |
| Accounting | `settled` | Settled | Show posted amount and basis; execution may still have failed |
| Accounting | `released` | Hold released | Hold release, not a fabricated payment refund or second credit |

Estimated settlement and partial/missing usage are separate explanatory badges,
not new execution states. Refund/payment statuses use their own domain contracts;
never map a provider callback string directly to these request badges.

#### Shared labels

These are semantic wording baselines, not the final complete translation catalog.
Every screen/action/state still needs reviewed English copy and translations in
the corresponding locale files before implementation.

| Meaning | English |
| --- | --- |
| Overview | Overview |
| Usage | Usage |
| Models/prices | Models and prices |
| Inference keys | API keys |
| Billing | Balance and payments |
| Account settings | Account and security |
| Available money | Available |
| Request hold | Held for requests |
| Refund hold | Held for refunds |
| Posted customer usage charge | Posted usage charges |
| Execution completed | Request completed |
| Execution unknown | Execution outcome unknown |
| Pending accounting | Settlement pending |
| Estimated accounting | Estimated settlement |
| Payment awaiting confirmation | Awaiting payment confirmation |
| Confirmed wallet credit | Funds credited |
| Refund requested | Refund requested |
| Read failed | Unable to load data |
| Status check, not repeat | Check status |
| Data freshness | Data as of |
| Stale snapshot | Data is stale |
| Unknown evidence | No confirmed data |
| Safe support copy | Copy safe support details |
| Saved inventory only | Saved, not in pool |
| Stop new work and finish existing | Draining current requests |
| Privileged context | Owner panel |

Error sentence order: what is known -> what it means -> safe next action -> safe
reference. Example: `The request status is still unknown. Sending it again may
create a new billable request. Check the status or share the request ID with
support.` Translations must carry the same uncertainty, not promise failure or a refund.
No accusatory customer wording, raw stack traces, unexplained HTTP-only errors or
generic Retry labels for actions with different financial consequences.

## Design handoff and acceptance

### Sequence before implementation

1. Pick one action and actor from the [screen inventory](#screen-inventory).
   Check the actual [routes](../../hosted/web/src/features/app/routes.ts) and
   [server contract](../../hosted/server/openapi.yaml). If the operation is
   absent, resolve the owning H/HD decision first. Do not simulate a saved result.
2. Follow the [existing component and API client](README.md#interfaces-and-client-profiles).
   Reuse shared presentation with synthetic data. Review loading, empty,
   denied, success and lost-response states before adding another control.
3. Specify an observable test before connecting the action. For example,
   for **Pool → Members**, cancel once, confirm once, lose the reply, then
   refresh. Expect one committed change, unchanged prices and no generation.
   Include a stale revision and an unauthorized caller.
4. Verify the affected viewports and keyboard flow, then use the
   [built-site journey](../roadmaps/HOSTED.md#journey-test-gates) to compare
   the page, HTTP result and durable state. A fixture cannot close this step.
   Keep accepted choices here, not in separate screen reports.

### Screen-to-package and evidence matrix

All evidence below is required future work, not tests executed by writing this
document. Use existing roadmap test locations where applicable; add a focused
case when needed.

| Design coverage | Owning work | Required evidence |
| --- | --- | --- |
| WS-01/02: public entry, prices, identity | H06, H07, H13 | Anonymous publication has no private fields; empty/unavailable/configured-provider states and safe return/closed registration |
| WS-03/04: overview, reports, request detail | H10, H12, H14 | Current versus historical separation, chart/table/export reconciliation, coverage/retention, both outcomes and no raw content |
| WS-05/06: models, status and keys | H07, H09, H12, H14 | Exact bands/scopes, grant removal, neutral history without observations, bounded limits, one-time key, lost acknowledgement and revoke semantics |
| WS-07: money | H04, H08, H14 | Quote/intent/credit/refund distinctions, duplicate/lost return, holds and exact monetary display |
| WS-08/10: account, notices | H06, H09, H12, H14, H15 | Last-login/session safety, confirmed owner publication, per-recipient read state and permission |
| WS-11/12: owner auth/setup | H03, H05, H15, H16 | Linked owner methods, no panel before required 2FA, safe return and recovery, no public ownership claim, guarded opening |
| WS-13/14/15/16: servers/pool/prices | H01, H04, H07, H15, H16 | Server roles, stale samples, drain versus disconnect, saved versus admitted, current counts, partial mutations and revisioned publication |
| WS-17/18/19: access/customers/payments | H04, H05, H08, H09, H15 | Separate authorities, no impersonation, audited restrictions/adjustments and money outcome recovery |
| WS-20/21/22/23: diagnosis/operations/config/audit | H03, H05, H12, H15, H16 | Safe request details, bounded diagnostics, service lifecycle, protected settings and attributable noneditable audit |
| WS-24 and shared presentation | H00, H13, H14, H15, H17 | Responsive/state/copy/focus checks across roles, locales and themes; no guessed outcomes or stale-account leakage |

### Required design review set

- End-to-end customer and owner flows, including uncertain money, one-time secrets,
  service closure, stale revisions and partial actions; preserve role boundaries.
- Widths 1440, 1024, 768, 390 and 320 CSS pixels, zoom and keyboard/software keyboard.
- English, Russian and Simplified Chinese; light/dark, long labels/IDs, fractional/large amounts and every shared state.
- Clear actions, units, errors, confirmations and recovery; no unexplained icons or
  invented backend behavior. Use labelled synthetic fixtures, not assumed prices.
- Retain asset/license provenance with the assets and distinguish proposals from
  accepted choices. Review rendered layout/focus/accessibility; prose and contrast
  checks alone do not satisfy the implementation gates.
