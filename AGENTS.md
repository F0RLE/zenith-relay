# Relay instructions

Relay Desktop is local-first. Hosted is a separate, restricted service.
Apply the workspace [AGENTS.md](../AGENTS.md) when present and Relay's own contracts.

## Communication

Use the user's language and write like a teammate. Lead with the answer;
explain recommendations. Check suspected causes against the affected path
and say when the evidence points elsewhere. Report changes, actual checks
and material gaps. Distinguish source and fixtures from the installed Desktop
app, a running Hosted instance and a live provider.

## Sources of truth

- Code and focused tests define behavior; plans and memory provide context.
- Start with the [architecture and code map](docs/architecture/README.md).
  [Core and Desktop](docs/architecture/CORE_AND_DESKTOP.md#contract-map) indexes the shared runtime contracts;
  [Basis Points](docs/architecture/BASIS_POINTS.md) owns BPS executor details.
- The [Desktop](docs/roadmaps/DESKTOP.md) and [Hosted](docs/roadmaps/HOSTED.md)
  roadmaps own open work and acceptance.
- Localized Help owns user steps; [CONTRIBUTING.md](docs/CONTRIBUTING.md) covers development and releases.

Update the [owning contract](docs/CONTRIBUTING.md#documentation-policy) with the change; do not duplicate it.
For implementation comparisons, identify the inspected revision, what Relay
adopts and where it deliberately differs. Load only the affected guidance:

- API/protocol work: [official references](docs/CONTRIBUTING.md#api-and-protocol-references)
  and [protocol skill](.agents/skills/relay-protocol-adapters/SKILL.md).
- BPS-specific research, transport, tools, or context handling:
  [BPS development](.agents/skills/relay-bps-development/SKILL.md).
- SIWC dynamic-client authentication, public Responses, or usage research:
  [SIWC development](.agents/skills/relay-siwc-development/SKILL.md).
- Provider sign-in, reauthentication and account bundles: [connectors](.agents/skills/relay-account-connectors/SKILL.md).
- Pool admission/renewal/quota/removal: [lifecycle](.agents/skills/relay-account-pool-lifecycle/SKILL.md).
- Design, layout, accessibility or UX writing: follow [UI guidance](docs/CONTRIBUTING.md#ui-development).
  Extend the existing section when it fits; avoid duplicate pages and controls.
  Skip design skills for literal text replacements and backend-only work.
- Visual regressions across layouts, themes or Desktop/Hosted modes:
  [UI verification](.agents/skills/relay-ui-verification/SKILL.md).
- Rust build diagnostics, editor discrepancies or package/feature check selection:
  [Rust development](.agents/skills/relay-rust-development/SKILL.md).
- Frontend-to-Rust commands: [Tauri commands](.agents/skills/tauri-calling-rust/SKILL.md).
- Rust-to-frontend events/progress: [Tauri events](.agents/skills/tauri-calling-frontend/SKILL.md).
- Agent instructions and skills: [agent guidance](docs/CONTRIBUTING.md#agent-guidance).
- Substantial changes with unresolved architectural choices:
  [design and independent review](docs/CONTRIBUTING.md#design-and-independent-review).

Reuse the workspace's shared provider-contract, browser, build and CLI guidance
when present. Do not apply production Zenith billing, route-evidence or
operations skills to Relay.

## Ownership

| Area | Owns |
| --- | --- |
| `desktop/frontend/src` | React rendering, i18n, UI state, typed Tauri wrappers |
| `desktop/src-tauri/src` | Desktop I/O, secret-store adapters, sign-in windows, profiles, process lifecycle |
| `hosted/server` | Hosted API, PostgreSQL, first-owner setup, access control and private storage; [checks](hosted/server/VERIFICATION.md#verify) |
| `hosted/worker` | Auxiliary worker binary and shared link protocol; no pool, vault or settlement authority |
| `hosted/web` | Public pages, owner and customer UI; no server authority or Tauri commands. The [embedded pane](docs/architecture/HOSTED_TARGET.md#desktop-hosted-scope) uses scoped WebView messages. |
| `shared/frontend` | Shared components, styles and presentation helpers; no app state, IPC or HTTP |
| `crates/relay-core` | Shared provider auth/lifecycle, account policies, discovery, scheduling, protocols, gateway, quota, usage |

For behavior present in both clients, extend `shared/frontend` first. Pass
typed capabilities, labels and callbacks; keep storage, authority and recovery
in the owning client. Run the same interaction scenario in both suites via
`shared/frontend/test-fixtures` and cover intentional differences separately.

Keep validation and side effects in Rust. Desktop and Hosted share execution
code, not account storage or authority. Database migrations are append-only.
Keep production Zenith credentials, customer data, inventory and business logic out of Relay.

Preserve account inventory. Accounts stay local by default. Use the credential
store or protected local storage for secrets. Transfers need explicit confirmation;
credential exports need explicit user action. Provider credentials and pool keys
are distinct. Redact shared snapshots, logs, screenshots, support bundles and diagnostics.

Respect native client behavior and model names while honoring the user's model order.
Relay's validated [catalog](docs/architecture/CONNECTION_LIFECYCLE.md#client-catalogs-and-route-limits),
not display labels or participant claims, defines model capabilities.
Keep price evidence, quota and route eligibility separate. Retry a provider request
only before client output, with proof it was not sent or was rejected before
execution. Preserve response ownership.

For [profile attachment](docs/architecture/APPLICATIONS.md#application-profiles), inspect,
take a protected snapshot, attach and verify. Both recovery paths preserve
chats and unrelated settings:

- Automatic rollback changes only fields that still match what Relay wrote.
  Preserve newer sign-ins and selections.
- A user-confirmed [restore](docs/architecture/APPLICATIONS.md#connection-and-recovery)
  reapplies the saved connection even if another app changed it.

## Verification and permissions

Inspect existing coverage. Run or extend the affected [checks](docs/CONTRIBUTING.md#verification)
within task and harness permissions; broaden only for a changed contract or
unresolved failure. If live verification is blocked, finish independent local
checks and identify the unverified step. A fixture cannot replace requested
live acceptance. Do not restart the installed app, change real accounts or
send live probes without explicit authorization.
Documentation edits use content/link and diff checks. Release gates remain separate.

Set the repository working directory explicitly for file probes. In PowerShell,
read `rg`'s `$LASTEXITCODE` immediately: `1` is an empty search result, not a
failure. Preserve other failures; for required reads, use
`Get-Content -LiteralPath ... -ErrorAction Stop`.

Workspace task/authorization rules apply when that file is present. For a
standalone checkout, preserve unrelated work, complete authorized local edits
and checks, and keep review-only requests read-only. Commit, push, PR, merge,
deploy, publish, external messages, and subagents require explicit current
authorization in either checkout layout.
