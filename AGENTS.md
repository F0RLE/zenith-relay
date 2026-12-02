# Relay instructions

Relay is an independent local-first desktop/personal-pool product. Apply the
workspace [AGENTS.md](../AGENTS.md) when present and Relay's own product contracts.

## Sources of truth

- Code and focused tests define behavior; plans and memory provide context.
- [PLANNING.md](docs/project/PLANNING.md) maps current contracts;
  [BASIS_POINTS.md](docs/project/BASIS_POINTS.md) owns BPS executor details.
- [ROADMAP.md](docs/project/ROADMAP.md) owns open Desktop work and acceptance;
  the [Hosted roadmap](docs/hosted/HOSTED_RELAY_ROADMAP.md) owns planned Hosted delivery.
- Localized Help owns user steps; `docs/CONTRIBUTING.md` owns development/releases.

Resolve conflicts at the owning code and document; do not duplicate contracts.
Load guidance for the affected task only:

- API/protocol work: [official references](docs/CONTRIBUTING.md#api-and-protocol-references)
  and [protocol skill](.agents/skills/relay-protocol-adapters/SKILL.md).
- BPS-specific research, transport, tools, or context handling:
  [BPS development](.agents/skills/relay-bps-development/SKILL.md).
- SIWC dynamic-client authentication, public Responses, or usage research:
  [SIWC development](.agents/skills/relay-siwc-development/SKILL.md).
- Provider sign-in, reauthentication and account bundles: [connectors](.agents/skills/relay-account-connectors/SKILL.md).
- Pool admission/renewal/quota/removal: [lifecycle](.agents/skills/relay-account-pool-lifecycle/SKILL.md).
- Relay interface design, layout, accessibility, or UX writing: follow
  [UI development guidance](docs/CONTRIBUTING.md#ui-development). Skip design
  skills for literal text replacements and backend-only work.
- Frontend-to-Rust commands: [Tauri commands](.agents/skills/tauri-calling-rust/SKILL.md).
- Rust-to-frontend events/progress: [Tauri events](.agents/skills/tauri-calling-frontend/SKILL.md).
- Agent instructions and skills: [agent guidance](docs/CONTRIBUTING.md#agent-guidance).
- Substantial changes with unresolved architectural choices:
  [design and independent review](docs/CONTRIBUTING.md#design-and-independent-review).

Read only the skills relevant to the affected boundary. Reuse the workspace's
shared provider-contract, browser, build, and CLI guidance when present; do not
apply production Zenith billing, route-evidence, or operations skills to Relay.

## Ownership

| Area | Owns |
| --- | --- |
| `desktop/frontend/src` | React rendering, i18n, UI state, typed Tauri wrappers |
| `desktop/src-tauri/src` | Desktop I/O, secret-store adapters, sign-in windows, profiles, process lifecycle |
| `hosted/server` | Closed installation, PostgreSQL and local first-owner provisioning; [server checks](hosted/server/README.md#verify) |
| `hosted/web` | Production public/setup UI and development dashboards; no Desktop IPC or server authority |
| `crates/relay-core` | Shared provider auth/lifecycle, account policies, discovery, scheduling, protocols, gateway, quota, usage |

Keep validation/side effects in Rust and Hosted/local pool boundaries distinct.
Keep production credentials, customer inventory and Gateway/Control business
logic in their owning production systems. Accounts stay local by default;
secrets use the credential store or protected local storage. Transfers need explicit confirmation;
credential exports need explicit user action. Provider credentials and pool keys
are distinct. Redact snapshots, logs, support bundles, and diagnostics.

Preserve account inventory. Model meaning comes from Relay's validated catalog,
not participant declarations. Price evidence, quota, and route eligibility are
separate; `PLANNING.md` owns their contracts. Retry only after proven
pre-execution rejection or not-sent, before client output, preserving ownership.
Database migrations are append-only. Profile recovery uses
inspect/snapshot/attach/verify/restore and
preserves newer user logins.

Use the affected [checks](docs/CONTRIBUTING.md#verification); broaden only for a
changed contract or unresolved failure. Documentation edits use content/link
and diff checks. Release gates remain separate.

Set the repository working directory explicitly for file probes. In PowerShell,
read `rg`'s `$LASTEXITCODE` immediately: `1` is an empty search result, not a
failure. Preserve other failures; for required reads, use
`Get-Content -LiteralPath ... -ErrorAction Stop`.

Workspace task/authorization rules apply when that file is present. For a
standalone checkout, preserve unrelated work, complete authorized local edits
and checks, and keep review-only requests read-only. Commit, push, PR, merge,
deploy, publish, external messages, and subagents require explicit current
authorization in either checkout layout.
