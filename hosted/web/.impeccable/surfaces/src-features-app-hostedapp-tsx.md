# Hosted workspaces

Target: `src/features/app/HostedApp.tsx`
Mode: Operate. Customer `/app/*`, owner `/admin/*`, dialogs, onboarding, empty and
unavailable states. Hosted frontend surfaces share the landing's design system;
this contract covers their presentation and interactions.

## Direction contract

THESIS: The landing's woven identity becomes a quiet, usable workspace. Keep
the familiar navigation, table/chart structure and existing operations.

OWN-WORLD: Locally served Golos Text; pine navigation with cream
selection, warm-neutral work canvas, charcoal dark surfaces; the same geometric Relay mark. Soft controls replace
hard keycaps. Information panels use thin seams, not stacked decorative shadows.
Functional icons share the authored 20-unit grid in `Icons.tsx`, a 1.5px
non-scaling outline and 14/16/18/20px role-based sizes. Models use one semantic
symbol in navigation and statistics. Logo, flags and chart artwork stay separate.

STORY: Move between models, keys, requests and balance without losing
information or existing state. The owner workspace uses the same vocabulary.
Preserve all actual customer/owner capabilities, accounting warnings and detailed
request information. Omit demo/fictional-data scaffold captions throughout the UI;
keep dev-only fixture isolation and actual unavailable states. No new backend or
account behavior.

FORM: Inherit the woven graphic system from the landing. The operating
surface uses fixed readable type sizes, compact hierarchy, responsive navigation
and normal controls rather than a marketing hero or decorative moving traffic.

Page bodies use a wide primary chart with related chart pairs, readable
key/resource rows, brand-field account balance beside history,
consistent data tables and fully integrated overlay bodies. Preserve content,
operations and semantic states, not the old Desktop composition.

On phones, center the title text on API Keys, Usage and Models; API Keys adds
8px below its title without realigning the actions.
Customer Models follows the heading with filters and a framed table with exact,
slash-aligned price pairs and inline model-ID copy.
Hover, keyboard focus or tap on a price reveals its unit and components,
including any published cache write durations, protocol and context. The price
panel does not shift the table. Models and Status use the same company menu; the
landing keeps its own pricing composition.

Navigation uses pine with cream selection in both themes. The logo links to
the landing page. A right-edge grip resizes the wide sidebar; narrow windows
use the rail and phones use a separate menu. API keys follow Overview; Profile
sits at the bottom. The header places Balance before notifications, language and
theme. Account & security stays in Profile. The owner also opens Profile from
the sidebar footer; sign-out is inside that page. Below the divider, Help
links to the public docs using the same row style. No workspace Settings tab
or footer preview label.
Owner connections stay separate from customer pages.
Both overviews use the same compact title, model and period controls followed
by the charts. Wrap controls below the title when the content narrows; on
phones the model sits beside the title and periods use the next row. Keep
utilities separate and the exact UTC interval hint on the title. Usage retains
its joined summary surface with token, speed and settlement details. Preserve
exact amounts and existing filters. Request-token groups remain unboxed.

Request details follow a receipt-like reading order: model and status, key and
UTC in a compact icon/value row below, diagnostics as a trailing icon; exact
posted charge first, then quieter timing. The 760px receipt has one aligned token
ledger, input followed by output, with shared quantity/cost headings. Protocol,
transport, service tier and reasoning settings sit behind the existing technical
disclosure, not in a separate strip. Preserve unknown amounts, failed/pending
notices, download and copy. At phone widths, metadata wraps, metrics use two columns;
export and copy controls keep 44px touch targets. No changes to accounting data.

Only owner-published service notices appear in the anchored bell popover.
Unread notices fill the bell in amber and briefly nudge it unless reduced
motion is enabled. Keep the count, read action, dismissal and focus return.
An empty feed shows one line. Request accounting stays in Usage.

Overview charts have their own Hosted renderer: a taller token plot and paired
supporting figures, restrained data colours, quiet dashed guides and readable
display-scale ceilings. Label the horizontal axis from the actual UTC bounds.
Show no duplicate right axis; percentage keeps its own
0–100% scale. Legend buttons toggle series, while one shared interval tooltip
supports pointer, touch and keyboard navigation. Keep raw counters, posted charges,
UTC boundaries, missing-data gaps and the accessible table unchanged. Known zero
is not missing. Preserve isolated points and complete snapshot-relative rolling
intervals; the Overview does not invent a partial calendar-day bucket.
Do not smooth across gaps or add decorative fills, outer focus rings or animation.

Shared dropdowns use the same pine field and cream selection as the launcher.
The open trigger matches its list; active pointer/keyboard feedback stays distinct
from the selected value. Apply across customer and owner filters,
without changing the sidebar or the landing's attached language picker.

Usage preview exposes period, status, model, key and search. Protocol, transport
and accounting live in an anchored popover with an active count and reset. Keep
the same controls and selections when the sidebar or viewport changes. Request
rows show exact model IDs, two-decimal timings and a details arrow. Real reports
only offer filters supported by the server.

The preview payment history shows eight rows per page. On wide cards, the
period/type/status filters sit to the right of the heading. Requests and
model/key groups use 8/16/32 rows.
Totals cover the whole filter, never just the page. Keep payment operations
separate from request charges.
The Balance & profile heading leads into top-up and payment history, then
Referrals and Account & security in the same scroll pane. The account panel
uses quiet rows for name, password, email linking and sign-out, each with
its own dialog. In Referrals, the heading holds the code-entry action. Start
with the totals and a stable, neutral transfer/payout switch; explain disabled
payouts inline and use green for confirmation and success. Put the friend’s
offer, copyable link and tier progress below a divider, followed by payouts.
If copying fails, select the full link in its existing field.
Referrals and Account & security align at the top and keep their own heights, side by side
or stacked. A green checked shield marks an active authenticator without a separate
visible status label. Browser sessions follow. The header
amount jumps to Balance, not to a separate spending page.
USD amounts use a dollar prefix and exact localized decimals. Spending and
rolling periods remain in Usage, with unknown charges and pending
counts explicit. On phones, use compact two-column rows with reachable details and
single-row pager controls, not squeezed desktop columns or tall repeated labels.

FIRST VIEWPORT: Pine sidebar with a clear cream selected row; utility controls separate
from page actions. A thin rule separates other customer page headers from the content.
When utilities stack above the heading, only the utility bar has a rule. On phones,
the sidebar becomes the existing accessible drawer.

FINISH: Inspect representative pages and all reachable controls in light/dark,
wide/narrow viewports; retain safe empty states and desktop separation. Run
functional regression checks, the detector, fresh finish review, then merge the
approved extension into DESIGN.md and its sidecar. No commit, push or deployment.
