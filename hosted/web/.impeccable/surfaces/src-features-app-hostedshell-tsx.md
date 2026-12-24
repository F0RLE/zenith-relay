# Hosted workspaces

Target: [HostedShell.tsx](../../src/features/app/HostedShell.tsx)

Mode: Operate. Customer `/app/*`, owner `/admin/*` and embedded owner views.

## Direction contract

THESIS: Make it easy to follow a request from an overview to its outcome
without losing the selected period, model or place in the list.

OWN-WORLD: Carry the landing's pine navigation, cream selection, Golos Text
and flat seams into a quiet workspace. Leave the animated weave on the landing.

FIRST VIEWPORT: Separate utilities from page actions. Keep the selected page
obvious with the [sidebar, rail or drawer](../../DESIGN.md#workspace-navigation-and-focus).

STORY: Use the [shared charts](../../DESIGN.md#hosted-charts) to select an
interval, inspect [history](../../DESIGN.md#hosted-history-lists) and open
one [request receipt](../../DESIGN.md#request-receipt). Keep holds distinct
from charges, unknown values distinct from zero, and payments separate from
request costs. Never expose owner-only data on a customer screen.

FORM: Use the [page layouts](../../DESIGN.md#hosted-page-compositions) and
[entry states](../../DESIGN.md#hosted-workspaces-and-entry). Keep action
feedback in [workspace status](../../DESIGN.md#hosted-overlays-and-supporting-states);
reserve the bell for service notices.

## Constraints

Preserve filters, exact amounts, UTC boundaries and focus when the layout
changes. An unavailable operation must not look like an empty result.

FINISH: Check [accessibility](../../PRODUCT.md#accessibility--inclusion) and
[role-specific journeys](../../README.md#checks) in both themes, on narrow
and wide displays, including keyboard, touch and reduced motion.
