# Contributing to Zenith Relay

For installation and first use, see [Desktop Help](help/en/README.md#quick-start)
or the [Hosted server guide](../hosted/server/README.md#install-on-a-vps).

## Your first change

1. Find the [owning component and its tests](architecture/README.md#find-the-owning-code).
   Read the [safety rules](#safety-rules) and [contributor agreement](#license-and-contributor-agreement).
2. Prepare only the environment you need below. Keep the change focused.
3. Run the [checks for your change](#verification). If behavior changes,
   update the [owning guide](README.md#find-the-right-document) and
   [release notes](#changelog-and-release-notes).
4. Follow the [pull request and release process](#change-and-release-flow).

| Working on | Start here |
| --- | --- |
| Documentation | [Policy](#documentation-policy) · [Help and link checks](#focused-checks) · [README tour](#readme-tour) |
| Desktop | [Development setup](#development-setup) · [UI guidance](#ui-development) · [Build an executable](#build-the-desktop-executable) |
| Runtime or a connector | [Protocol references](#api-and-protocol-references) · [Account connectors](#account-connector-references) · [Compiler checks](#compiler-feedback) |
| Hosted | [Local server](../hosted/server/README.md#install-locally) · [Web development](../hosted/web/README.md#local-development) |
| Agent-assisted work | [Agent guidance](#agent-guidance) · [Design and review](#design-and-independent-review) |

For suspected vulnerabilities, follow the
[private security-reporting process](../.github/SECURITY.md), not a public issue.

## License and contributor agreement

Zenith Relay is **AGPL-3.0-only**. Keep the [LICENSE](../LICENSE) text intact.
The assignment terms are in the
[Contributor Agreement](CONTRIBUTOR_LICENSE_AGREEMENT.md). Read that file
before a pull request.

For each pull request, describe the change and the checks, then check the
single Contributor Agreement checkbox yourself. Keep its wording unchanged.
A release note may be in the contributor's own language and may include a
screenshot. If the change is entirely yours and names no other rights holder
or excluded material, no extra form is required.

When it applies, name co-authors, employer ownership, and included third-party
material with its source and license. Get consent from each relevant rights
holder. Do not put private identity or employer documents in the pull request.

The checkbox links to the agreement on `main`. Do not add a version or pin a
release branch. A pull request does not change the accepted agreement until
that text is on `main`. If the text on `main` changes, read it again and give
fresh consent before acceptance. To withdraw consent before acceptance, say so
in the pull request and clear the checkbox.

`Release context` checks the template and the checkbox. It does not verify
identity, employer authority, or co-author consent. The maintainer reviews
those records before acceptance.

Only `dependabot[bot]` pull requests that change manifests, lockfiles, or
Actions workflow files skip the human template. That exemption does not assign
dependency ownership or cover human work. Other bot pull requests are not
exempt.

## Repository boundaries

The [architecture map](architecture/README.md) links current contracts, entry
points and tests. Keep I/O, credentials, and routing out of the renderer.
Relay is separate from production Zenith Gateway and Control.

## Secret and logic boundary

Never copy production Zenith credentials, customer data, inventory, or internal
business logic into Relay. User secrets use the existing credential store or
protected local storage; transfer is explicit and confirmed. Hosted has its
own [connection vault](../hosted/server/SUPPLY.md#private-connection-storage).
Keep credentials, cookies, authorization headers, sessions, account identities and
raw prompt/response bodies out of source, fixtures, diagnostics, logs, telemetry,
screenshots and support bundles. Credential exports require explicit user action.

## Safety rules

- Use stable dependencies only.
- Provider credentials and pool request keys have separate owners and purposes.
  Use the intended request key for a `/v1` pool profile, not a provider login
  credential. The retired personal-server runtime is not an integration target.
- Preserve the distinction between quota monitoring and routing eligibility.
  Native Free accounts can join the pool. Do not reject Excel / Basis Points imports
  or requests by plan name; execution requires fresh provider access evidence.
  Do not hard-code quota windows.
- Retry another candidate only after a proven pre-execution rejection or
  not-sent result, and before any response bytes reach the client. Preserve
  response ownership; saved history proves portability, not execution safety.
- Database migrations are append-only. Add a new numbered migration; never
  edit a migration that can already have been applied.
- Follow the [profile lifecycle](architecture/APPLICATIONS.md#application-profiles).
  Automatic rollback must not overwrite newer sign-ins or selections. A confirmed
  [snapshot restore](architecture/APPLICATIONS.md#connection-and-recovery) returns the saved
  connection. Test both paths after external edits, including a change during restore.

Apply [AGENTS.md](../AGENTS.md). Consult the affected contract. Use the
[Desktop](roadmaps/DESKTOP.md) or [Hosted](roadmaps/HOSTED.md) roadmap when
changing planned scope or acceptance gates, not for every fix.

## Agent guidance

Keep shared rules in [AGENTS.md](../AGENTS.md), Relay-specific workflows in
`.agents/skills`, and product contracts in their owning documents. Skills should
name the operations they cover and load supporting references only as needed;
do not copy contributor guidance into relayed user requests.
Install general-purpose public skills in the contributor's agent environment
instead of committing copies to Relay.

For skill edits, check frontmatter, local links and the diff. In a workspace
checkout, use the parent's `CONTRIBUTING.md#agent-guidance` and
`.agents/skill-selection.cases.json` for selection checks. Validate the cases
separately from testing which skill a model actually selects. The parent
files are optional in a standalone checkout. Live probes, releases and
subagents require explicit authorization.

When comparing models or instruction changes, hold the task, tools, supported
reasoning effort and acceptance check constant. Change one variable at a time.
For example: “Fix the clipped sign-in dialog. Keep the button order from the
screenshot and verify that both buttons fit at 360 px and 1160 px. Ask before
changing the sign-in flow.” Judge the rendered result, not the proposed fix.

### UI development

Follow the existing design of the affected surface and the
[Hosted design system](../hosted/web/DESIGN.md) for Hosted web. Use
[Impeccable](https://impeccable.style/docs/) from the contributor's user-scoped
installation when available. Without it, use the same project design guidance
and check the rendered result. Build and tests do not require the skill.

Keep shared colors, spacing, radii, shadows and motion in
[Relay tokens](../shared/frontend/styles/tokens.css) and font families in
[shared fonts](../shared/frontend/styles/fonts.css). Leave native window
controls and density in Desktop, web branding in Hosted.

Put shared interaction scenarios in `shared/frontend/test-fixtures` and call
them in Desktop and `hosted/web/tests/e2e/application/`. Hosted tests use
Playwright's `test` with the normal web entry. Stub the relevant API responses
for each page or browser context, not the application modules.
`bun test ./scripts/check/shared-frontend.test.mjs`
checks runtime modules and stylesheets from both production entries, the
shared dependency boundary and fixture imports. It does not replace the browser tests.

### Design and independent review

Use this workflow for substantial changes with unresolved architectural choices,
especially across routing, protocol, account recovery, or local/Hosted boundaries.
Small, clear fixes keep the normal implementation and focused-check workflow.
No plugin or additional skill is required.

1. Inspect the owning code and affected contracts. Summarize scope, non-goals,
   alternatives, ownership, failure/recovery behavior, affected paths, and
   acceptance checks in chat. Resolve material design choices before coding;
   do not ask for approval at every routine step.
2. When the user explicitly authorizes independent review, use a fresh-context
   reviewer. Supply the proposal, applicable instructions, and relevant source
   and test paths, not the earlier design conversation. Check missing assumptions,
   contract violations, unnecessary complexity, failure cases, and testability
   against the actual code. Same-context self-review is not independent review;
   if isolation is unavailable, report that limitation instead of claiming a pass.
3. Return actionable findings and source references in chat. Validate findings
   before changing the proposal; the user decides material architectural
   trade-offs. Do not silently accept unresolved blockers or expand the scope.
4. Implement the agreed scope and run the owning focused checks. Review approval
   does not replace tests or establish installed-app or live-provider acceptance.
5. Update existing contract documents only when their maintained behavior changes.
   When checking documentation against code, distinguish current contracts from
   planned work in the roadmaps and Hosted designs. Do not report an explicitly
   future feature as a missing implementation of a current contract.

Keep this proportional to the task. Do not create design or review-report files
unless requested; use the existing document owners rather than parallel specs.

## API and protocol references

Use official documentation and SDK types for the exact endpoint/version:
[contract references](../.agents/skills/relay-protocol-adapters/references/contracts.md).
Compatible API names do not establish identical features. BPS/account transport
behavior is observed, not specified by the public OpenAI API.

For OpenAI model migrations, start with the current
[latest-model guide](https://developers.openai.com/api/docs/guides/latest-model)
and the maintained [OpenAI migration contract](../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations).
Check model-specific parameters, tool support, cache accounting and ordered
continuation together.

Follow the [protocol skill](../.agents/skills/relay-protocol-adapters/SKILL.md) and
the matrix for the affected protocol pair and contract. Third-party comparisons
need an inspected revision, file paths and retained license/attribution. Implement
against official contracts and qualify the complete tool-continuation cycle.

## Account connector references

Use [account connectors](../.agents/skills/relay-account-connectors/SKILL.md) for
OAuth, sign-in/import, and reauthentication; use
[pool lifecycle](../.agents/skills/relay-account-pool-lifecycle/SKILL.md) for renewal,
quota, admission, execution ownership, and removal. Reuse Relay's authority and
scheduler, and qualify sign-in and pool execution separately.

## Development setup

Run commands from the repository root unless a section says otherwise.
For Markdown-only edits, [install the frontend dependencies](#focused-checks)
instead of setting up the native app. For Desktop, clone the repository and
install these prerequisites:

- [Bun](https://bun.sh), at the exact version in `.bun-version`.
- [rustup](https://rustup.rs). Run `rustup toolchain install` in the checkout to
  install the pinned compiler, rustfmt and Clippy from `rust-toolchain.toml`.
- Native libraries for the desktop shell:
  - Windows: MSVC, Windows SDK, CMake, Ninja, and the WebView2 runtime.
    Relay supports a portable bundle and a regular Visual Studio Build Tools
    installation when no portable bundle is present.
    Building the Hosted server on Windows also needs Perl, NASM, and
    MSVC's `nmake` for the vendored OpenSSL build.
  - macOS: Xcode Command Line Tools.
  - Linux: GTK 3, WebKitGTK 4.1, librsvg, and a secret service such as
    gnome-keyring. The Build workflow lists the packages CI installs.

### Prepare or run Desktop

Debug builds use **Zenith Relay Dev** (`zenith-relay-dev` on Linux), a separate
instance ID and a separate OS keyring service. They do not import the release
profile. To keep all Relay-managed folders under one test directory, set
`ZENITH_RELAY_DEV_DATA_DIR` to a fresh absolute path outside the checkout and
[release folders](architecture/CORE_AND_DESKTOP.md#desktop-storage). This does not redirect
external applications' profiles or create a separate keyring per override.

| Goal | Command |
| --- | --- |
| Inspect tools without installing anything | `bun run doctor` (add `--verify` for Chromium and audits, `--json` for automation) |
| Install locked dependencies for both products and their Rust packages | `bun run setup` |
| Prepare only one product, including Core | `bun run setup --desktop` or `bun run setup --hosted` |
| Install optional browser test dependencies | `bun run setup:browsers` (also accepts a product selector) |
| Start Desktop, preparing missing dependencies on first use | `bun run start` |
| Start a prepared Desktop under the development supervisor | `bun run dev` |
| Pass options directly to Tauri without the supervisor | `bun run app:dev` |
| Build without installing or deploying | `bun run build:desktop` or `bun run build:hosted` |

Use `--desktop` or `--hosted` with `doctor` for a single product. An unmet
prerequisite returns 1; invalid options return 2. Run setup again after lockfile
changes. The setup, start and `app:*` commands also work from `desktop/frontend`
and target Desktop there. `app:build` and `hosted:build` remain available.
Frontend changes reload automatically. To apply backend changes, finish
active requests and restart the dev command. This avoids dropping requests
from an agent that uses this instance.

For automatic Rust restarts use `bun run app:dev:watch` or `bun run start --watch`.
Route any editing agent through a separate stable instance.

### Local toolchains and transport

The repository Cargo configuration enables reqwest's experimental HTTP/3 API
on stable Rust. Custom `RUSTFLAGS` override Cargo configuration, so retain
`--cfg reqwest_unstable` when supplying your own flags, as CI does. Routed direct
HTTPS requests try HTTP/3 only after a background transport probe succeeds;
configured proxies and WebSockets retain their existing transport. Set
`ZENITH_RELAY_HTTP3=0` before starting Relay to disable HTTP/3 for comparison.
Request diagnostics expose the actual upstream HTTP version.

Use the same repository commands in a terminal, an editor task or an agent.
Keep editor menus, MCP connections, accounts and machine-specific settings local;
CI does not read them. The repository owns shared commands, build configuration,
version pins, lockfiles and test fixtures.

On Windows, Relay's scripts prefer the portable toolchain in
`%USERPROFILE%\Development\visual-studio\build-tools` and initialize MSVC,
the Windows SDK, CMake, and MSBuild together. CMake and Ninja on `PATH`
take precedence over the copies bundled with Visual Studio. Keep the SDK in
`%USERPROFILE%\Development\windows-sdk` or set `ZENITH_WINDOWS_SDK_ROOT` to
its root (including a registered SDK). With portable MSVC, the scripts do
not fall back to a system Windows SDK. Set `ZENITH_MSVC_ROOT` when the MSVC
bundle is stored elsewhere. For bindgen, the wrapper uses `LIBCLANG_PATH`
or the installed `tools/llvm/bin/libclang.dll` under `DEVELOPMENT_HOME`
(default `%USERPROFILE%\Development`), without changing the compiler.
Rust checks should use the repository wrapper so
the same environment is applied:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked
~~~

When cloned inside the Zenith workspace, setup can call the sibling
`../scripts/setup/setup-development.ps1` to install missing portable Windows tools
under `Development`. This installer is not included in a standalone Relay
clone. Standalone contributors must prepare native tools first. The workspace
installer requires `winget` and an elevated PowerShell window;
`-InstallBuildTools` forces a repair. For a direct `cargo` invocation from the
workspace, load the same portable environment first:

~~~powershell
. ..\scripts\setup\use-development-env.ps1
~~~

### Local Hosted development

`bun run doctor --hosted` checks for PostgreSQL (`initdb`, `pg_ctl`, `postgres`,
`psql`) and Caddy. Use `PATH` or set `RELAY_TEST_PG_BIN` to an absolute bin
directory and `RELAY_TEST_CADDY` to an absolute executable. Setup prepares the
locked dependencies, not these services.

~~~sh
bun run dev:hosted --profile both --plan
bun run dev:hosted --profile real --setup-owner
bun run dev:hosted --profile both
~~~

The first command is a preview. For each new site, run the temporary
`--setup-owner` command separately, open the printed setup URL, and register
a passkey with the private code. This is not a sign-in shortcut. The normal
site does not expose setup. Use only test identities. Each site has its own
database, vault and local CA in `.dev-data/dev/<profile>-<port>`. The launcher
prints the CA path; it does not install trust. See the [Desktop loopback
instructions](#build-the-desktop-executable) before connecting Desktop.

`dev:hosted` defaults to `real`. `dev:all` adds Desktop and defaults to both
sites. The two sites serve `/admin` and `/app` on `https://localhost:1440`
and `https://localhost:1450`. `--port` changes the base; white always adds
10. Each site also needs offsets 3–6 for control, text execution, transfers
and PostgreSQL. A different port selects a separate installation. Both sites
use the same server build and static web build, not the release installation.

Keep the launch terminal open. Use these commands in another terminal:

| Command | Effect on the running session |
| --- | --- |
| `bun run dev:status` | Show the sites and active components |
| `bun run dev:restart web` | Rebuild only the shared Hosted site |
| `bun run dev:restart server` | Restart only the management server for each site |
| `bun run dev:restart workers` | Restart only text execution and transfers for each site |
| `bun run dev:restart` | Restart the whole session, rebuilding Hosted and applying migrations |
| `bun run dev:stop` | Stop the session, like Ctrl+C in the launch terminal |

Use a full restart after Rust or database changes. Component restarts reuse
the current binaries and are available only in a normal Hosted session.
The supervisor refuses a second session or occupied ports; it does not adopt
unknown processes. After an abrupt exit,
inspect the supervisor and its services before clearing a stale session marker.
Never remove the site directory to clear a lock.

### Build the desktop executable

From the repository root or `desktop/frontend`:

~~~sh
bun run app:build --no-bundle
~~~

The wrapper selects the repository's pinned Rust toolchain and native compiler
environment, then runs TypeScript, Vite, the frontend size gate and Cargo with
`--locked`. The result is the optimized executable and its SHA-256 stamp;
the running app stays untouched. Omit `--no-bundle` to build installers too.
Keep Tauri options before `--` and extra Cargo arguments after it.

Add `--compact` for concise progress, warnings, errors and elapsed time. Complete
build output is saved to `.build/desktop/desktop-build.log`, replacing the previous log.
The workspace desktop updater uses this mode and retains SHA-256 verification,
safe replacement and startup checks.
It reports `GatewayApiAvailable` separately from `GatewayOwnership`: unavailable
listener metadata does not make a responding API unavailable. The credential-free
API probe rejects redirects and foreign responses and has a total one-second
read deadline. `-RequireGateway` still requires both a responding Relay API and
a listener owned by the newly launched process; unknown or foreign ownership
fails strict startup verification.

Identical renderer filenames and bytes retain their previous timestamps, allowing
Cargo to reuse its release output. Changed assets still trigger native work.
Every build validates the frontend and uses the configured release optimizations
and ES2020 WebView target. Gzip is used for frontend size budgets.

For the Windows workspace's build-and-restart shortcut, use the parent
`CONTRIBUTING.md` section **Rebuild the local Relay desktop executable**.

For a loopback Hosted using a private development CA, place
`hosted-loopback-ca.json` in **Settings → Other Relay folders → Preferences**.
Set `origin` to the exact HTTPS loopback origin (for example,
`https://localhost:14742`) and `certificate` to the single CA certificate in
PEM format. Restart Desktop to load it. Native discovery, device requests and
API-source copies use that CA only for the configured origin. The owner panel
in the main Windows window uses WebView2's certificate validation and requires
Windows to trust the development CA. Relay does not change certificate trust.

## Documentation policy

Use one owner per subject. The [documentation index](README.md#find-the-right-document)
lists the owning guides; its [repository tree](README.md#repository-tree)
separates source directories from generated local artifacts.

When a change moves responsibility, alters persisted state, or changes who can
send, retry or charge for a request, update the owning contract and regression
case **in the same change**. Describe the current path, its failure behavior
and the test that distinguishes it. Keep proposed behavior in the target
design and outstanding verification in the relevant roadmap.

Only the [Desktop](roadmaps/DESKTOP.md#delivery-focus) and
[Hosted](roadmaps/HOSTED.md#engineering-priorities) roadmaps set project
priorities and acceptance criteria. Link both from the [roadmap index](roadmaps/README.md)
without maintaining another queue. Keep experiment sequences, working notes
and run logs separate. For web changes use the [Hosted ownership table](README.md#hosted-implementation-and-target-service)
instead of repeating product, service, screen and styling rules.

Update the [architecture map](architecture/README.md) when an entry point,
owner or path changes. Link every top-level chapter in `architecture/` and
`roadmaps/` from that map. Link every top-level `hosted/server/` chapter
from the [server guide](../hosted/server/README.md). Link to the implementation and its checks instead
of copying their contents. For document moves, update inbound links, skill
references and the [required document list](../scripts/check/check-docs.mjs).
Keep `docs/project/` and `docs/hosted/` as bookmark maps only. Preserve old
heading IDs and link each to the current section, even when the new name
differs. Never route maintained guides through these maps. Run the
[offline check](README.md#check-documentation).

Maintain architecture, design and contributor documentation in English. Keep
translated guides and UI copy in separate locale-specific files.

**Desktop Help is bundled with the app.** Update [English](help/en/README.md),
[Russian](help/ru/README.md) and [Simplified Chinese](help/zh-CN/README.md).
Use the labels from the locale dictionaries
and check the action in the owning component. Keep navigation links in the
opening contents paragraph. In the app, only headings at levels 1–3 receive
IDs; link to guide sections, not repository files. Preserve the `relay:topic`
pairs used by dialogs and the `relay:error-reference` boundary used by search.
See [Help checks](#focused-checks).

`AGENTS.md` owns repository guidance; legal terms stay in `LICENSE` and the
Contributor Agreement. Keep screenshots under `docs/screenshots/`.
Hosted deployment procedures belong in the
[server guide](../hosted/server/README.md#install-on-a-vps), not in Desktop Help.
Do not add parallel architecture/handoff documents, transcripts, completed TODOs,
or per-model tables copied from generated data. Publishing an export is separate
from generating it. Mark proposals as proposals, not available features.
Give routine check results in chat; do not add audit, benchmark or status reports
unless explicitly requested. Update an existing guide only for a maintained change.

### Changelog and release notes

Record every user-visible change in
[CHANGELOG.md](releases/CHANGELOG.md) under
`Unreleased`, grouped by behavior. Include the relevant
PR or commit in the entry when the change is ready for review. When publishing
a tag, move the shipped entries into a dated version section and leave
`Unreleased` available for the next cycle.

Keep English notes in `CHANGELOG.md` and Russian notes in
[CHANGELOG.ru.md](releases/CHANGELOG.ru.md). Additional translations use
`docs/releases/CHANGELOG.<locale>.md`. Keep each translated version heading and
date identical to English. Use `### Changed` and, when needed, `### Fixed`, with
translated headings in each locale file. Group longer lists with `####` topic
headings; align translations by topic, changes and PR/commit references.

Source changelogs contain plain Markdown, without locale markers. The release
workflow runs `bun scripts/release/build-release-notes.mjs <version-or-tag>` to
assemble the requested version from these files. It adds `relay-notes:<locale>`
markers only to the generated release body, with English first. The updater's
exact-locale, base-language and English fallback behavior stays unchanged.

Keep the audience boundary explicit: changelog entries and updater notes are
for users. Do not put test counts, CI job status, formatter or audit output,
review history, or unfinished acceptance evidence in them. Keep contributor
commands in this file, current behavior in the
[owning reference](architecture/README.md#what-is-implemented), and unfinished
or live-provider acceptance gates in the [roadmaps](roadmaps).

Group fixes by the behavior a user observes, rather than adding a bullet for
each patch. Buffer allocation, file moves and dependency-version inventories
belong in code or contributor guidance, not release notes. Preserve release
headings and references when condensing an existing section.

Stable release tags must have a matching dated section in
each maintained changelog. The release workflow fails on missing or empty
translations, duplicate versions or inconsistent dates instead of publishing an
automatically generated pull-request list as user-facing notes.

Define stable error codes in `crates/relay-core/src/error_codes.rs` and reuse its
constants in emitters and classifiers. Document causes and recovery steps in
each localized Help error table, including public aliases. Give request failures
one group in `crates/relay-core/src/usage/request-recovery.json` and a title in
each Desktop locale. Guidance never authorizes a retry. Classification and retry
policy remain in their owning modules. Preserve unknown external provider codes
as received.

### Desktop localization

The assembled English dictionary is the canonical message/key source.
Desktop messages live in `desktop/frontend/src/i18n/locales/<code>.json`.
When `shared/frontend/i18n/<code>.json` exists, Vite merges its sections
(`poolHealth`, `automations` and `moveErrors` under `errors` when present)
into the same lazy language pack. Keep
these keys in the shared file only; duplicate definitions fail the build.
Keep runtime code and diagnostics in English; additional UI languages belong
only in locale dictionaries. Do not add per-language branches to components,
startup, tray or OAuth windows. Hosted has its own localization owner.

To add a language:

1. From `desktop/frontend`, run `bun run locale:template <BCP-47-code>` to print an English
   starter with the target language's plural categories, excluding keys already
   supplied by the target's shared file. Save and translate it
   as `desktop/frontend/src/i18n/locales/<code>.json` (path relative to the repository root).
2. Add one record in `desktop/frontend/src/i18n/registry.json`: `code`, `nativeName`,
   `englishName`, `direction`, ordered `fallbacks` and `helpLocale`.
   Optional `aliases` map explicit OS/region spellings; never infer a different
   script from the same base language. English must remain the final fallback.
3. Preserve keys, placeholders and arrays. Review the translation, long text,
   font coverage and RTL layout before enabling it. `bun run check:locales`
   checks every registered dictionary, interpolation, plural forms and Help path.
   Ordinary UI tests run the same gate in CI; no extra CI language list is needed.

Settings, setup, resource loading and native language validation use that registry.
Only the selected dictionary and fallback chain load. UI switching is latest-wins;
failed loading retains the current language. A small saved public-text snapshot
localizes pre-bundle startup and the native tray; corrupt optional preferences
fall back to English without blocking startup. No credentials or user labels enter it.
Native labels update before preferences are saved; a failed save leaves the active
language applied and is recorded through the existing IPC diagnostics.

UI and Help coverage are independent. Set `helpLocale: "en"` until a translated
guide is ready. A new guide needs only `docs/help/<locale>/README.md` and the
registry value; keep topic/error-reference markers and current UI steps intact.
Release notes already use exact-locale, base-language and English fallback.
Resource budgets separately constrain shared application code, each language
pack, all packs and Help. Do not raise startup limits merely to add dictionaries.

### README tour

Build the [tour](screenshots/relay-tour.gif) from approved Desktop captures.
The renderer runs offline. It neither opens Relay nor redacts the images.
Use only reviewed, anonymized PNGs. Remove names, IDs, addresses, balances,
secrets and request content **before** handing frames to the renderer. Keep the
input folder or ZIP outside the repository.

Capture the English Desktop content area at 1648 × 1144, without the window
title bar or pointer. Use `overview.png` (24 hours), `week.png` (7 days),
`point.png` (weekly chart tooltip), `accounts.png`, `members.png`, `rules.png`,
`connect.png` (app picker only), `usage.png` and `refresh.png` (next request).
If controls move, update the [tour coordinates](../scripts/maintenance/readme-tour.py).

From the repository root, with `python` and Pillow available (tested with
Python 3.12 and Pillow 13):

~~~powershell
bun run demo ../relay-tour-frames.zip
~~~

The command also accepts a directory. Add `--output ../preview.gif` to review
the loop without replacing the README asset. Check every scene before sharing.

## Verification

Start with the affected behavior. Before committing, cover every changed
component. The [verification command](#one-verification-command) combines
checks across components. Release checks remain separate.

| Change | Checks |
| --- | --- |
| Documentation or Help | [Local links, diff, guide rendering and size](#focused-checks) |
| Desktop | [Frontend and desktop](#frontend-and-desktop) · [Windows sign-in](#windows-private-sign-in-check) |
| Rust | [Compiler feedback](#compiler-feedback) · [Shared runtime](#shared-runtime) · [Server](../hosted/server/VERIFICATION.md#verify) |
| Web | [Hosted web](#hosted-web) · [Hosted web checks](../hosted/web/README.md#checks) |
| Routing and transport | [Pool rotation](#pool-rotation-acceptance) · [Offline HTTP/2](#offline-http2-transport-check) · [Protocol probes](#protocol-optimization-probes) |
| Release | [CI and dependencies](#required-ci-and-dependency-maintenance) · [Manual checks](#manual-quality-observations) · [Release flow](#change-and-release-flow) |

### Hand off a result

Use existing evidence only when it covers the same behavior on the candidate
build and configuration. Repeat affected checks after a relevant change,
including a deployment change without a code change. For shared Core changes
check both products. If a control fails, fix the first mismatch in the
[owning component](architecture/README.md#find-the-owning-code) and repeat
the failing case and its control.

In the review or task conversation, give:

1. **Scope:** product, check, revision and relevant uncommitted changes.
   Include build features, topology, route, grant and transport where relevant.
2. **Result:** expected and observed behavior, including the first mismatch
   and a pointer to sanitized evidence. Distinguish synthetic, installed and
   live checks. A test name, skipped case or faster benchmark is not acceptance.
3. **Next:** first unverified condition, the check that resolves it, missing
   prerequisites and what can proceed independently. Update the
   [roadmap](roadmaps/README.md) only when the work or exit criteria change.

### Compiler feedback

From the repository root after setup. For `bun run check`, also install the
Hosted web dependencies with `bun install --cwd hosted/web --frozen-lockfile`.

| Command | Checks |
| --- | --- |
| `bun run check:core` | Shared Rust runtime |
| `bun run check:desktop` | Desktop Rust |
| `bun run check:hosted` | Hosted Rust with default features |
| `bun run check:hosted:local` | Hosted Rust with the opt-in local account workspace |
| `bun run check:worker` | Standalone Hosted worker, including its executable |
| `bun run check:rust` | All five Rust checks above |
| `bun run check` | Rust and both frontend TypeScript projects |

The Rust checks use the Cargo wrapper with locked dependencies and all targets.
They report `file:line:column` diagnostics and return Cargo's exit code without
building app or test binaries. Use `bun run verify` for the deeper checks.

`bun run fmt` checks Rust formatting across Core, Desktop, Hosted and Worker,
just like `bun run ci format`. Use `bun run fmt --write` to apply the pinned
formatter locally. Neither CI nor `verify` rewrites source files.

### One verification command

After [development setup](#development-setup), run verification from the root:

~~~powershell
bun run verify --changed --plan
bun run verify --changed --base origin/main
bun run verify --quick
bun run verify --base origin/main
~~~

`--quick` covers scripts, documentation, guardrails, duplicate-code checks, and
Desktop UI/web unit tests and production builds. Full verification adds compiler
checks, Rust formatting, Clippy, native and browser tests, and audits of the
two Bun and four Cargo lockfiles. Release gates are listed separately below.

`--changed` selects checks for staged, unstaged and untracked files including
both sides of renames. Add `--base` to include committed branch changes.
Documentation normally needs just the script and link checks; Help and
connector guides also select their compiled contracts. Shared UI changes select
both apps. Database changes check that schema equivalence, upgrade and restart
tests are present, then run the isolated suites with PostgreSQL and `pg_dump`.
Unclassified build inputs select the full suite. `--plan` prints
the selected commands without starting them. This local shortcut never decides
whether to skip a required CI job.

Script, documentation and guardrail checks run first. Desktop UI, web and Rust
then run in independent, sequential lanes, two at a time. Use `--jobs 1` for
sequential execution, `--jobs auto` for every independent lane or any positive
integer for an upper bound. Cargo and CMake keep their own concurrency defaults;
set `CARGO_BUILD_JOBS` and `CMAKE_BUILD_PARALLEL_LEVEL` to tune them separately.
A failure stops scheduling;
started commands finish before the runner reports failed steps, working
directories, and exit reasons. Each command reports elapsed time. Desktop Rust
tests use one thread. Cargo defaults to each package's own `target/`; the
Desktop CI runtime job explicitly shares its target with core checks.
The root and `desktop/frontend` verification commands use the same runner.
Desktop browser tests reuse the preceding verified build. Running `test:e2e`
directly still builds it first.

Full verification needs the pinned Rust toolchain and native build libraries,
locked dependencies in `desktop/frontend` and `hosted/web`, Playwright Chromium, `cargo-audit`, and
network access for vulnerability databases. Run `bun run setup:browsers` to
prepare the browser dependencies. Install the audit tool with
`cargo install cargo-audit --locked` when it is missing. On Linux, Desktop Rust
tests also need a running, unlocked Secret Service, normally provided by the
desktop session; the [Build workflow](../.github/workflows/build.yml) shows the
headless setup used in CI.

`--base` selects the existing Git reference used by guardrail and duplicate-code
checks. Use the actual PR target and fetch it first; omit the option to use each
check's normal local default. Packaging, publication, Desktop restarts and
installed-app acceptance are separate steps.

### Public metadata contract check

Deterministic catalog regressions run with the core tests. To validate current
public metadata and LiteLLM pricing through the actual loaders:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib atomic_refresh_validation -- --ignored --nocapture
~~~

These network checks use isolated temporary state without accounts or credentials.

### Required CI and dependency maintenance

`bun run ci --plan` lists the repeatable groups. Use `bun run ci <group>`
to run just one, or append `--plan` to inspect it. These are ordinary local
commands; they do not require GitHub, provision runners or publish anything.

| Group | Scope |
| --- | --- |
| `dev` | Script suite, docs, guardrails and duplicate code; accepts `--base <ref>` |
| `desktop-ui`, `hosted-ui` | Unit tests and one build of that frontend |
| `format` | Rust formatting for all four manifests and their local dependencies |
| `core`, `worker` | Compiler, lint and tests; Core includes the contention case |
| `desktop`, `windows` | Linux Desktop checks with Secret Service, or Windows compiler, test linking and native tests |
| `desktop-keyring` | Just the native credential test included in `desktop`, `windows` and Linux installer checks. It writes and removes one synthetic entry in the unlocked OS credential store. |
| `hosted` | Server checks with default, Caddy and local-account configurations, including companion libraries |
| `hosted-integration`, `hosted-package` | Isolated [server fixtures](../hosted/server/VERIFICATION.md#verify) or packaged dispatch with a verified bundle |

CI owns runner setup, independent audits, browser shards, packaging and
publication. Desktop's four browser shards download the same checked UI build.
Hosted browser shards use the web test server; integration checks use the built
site. Selected ignored Rust tests must appear in the matching target's test
list before they run. Worker load and WebSocket capacity run separately from
the other integration checks. Opt-in diagnostics under `scripts/diagnostics`
are not run against live accounts by the script suite.

The Build workflow checks pull requests and pushes to `main` and `release/**`.
A release push with an open PR and a separate, non-cancelled Build run for that
exact commit delegates checks to the PR run. All other cases, including API
lookup failures, run the complete suite. Core, Windows, Desktop and Hosted use
short compiler diagnostics before native tests. Windows also reports test linking
(`--no-run --timings`) separately from execution. Hosted checks the local account
workspace in a separate feature build and runs its owner sign-in fixture with
disposable PostgreSQL and Chromium. Linux jobs use Ubuntu 24.04.

`Check` requires development checks, Rust formatting, audits, every browser shard,
Windows and Linux Desktop checks, and the Hosted web and server checks.
Formatting runs independently so a style failure cannot mask a test failure. PRs that change
[Hosted build inputs](../.github/workflows/hosted-installer.yml) also require both
Hosted packaging jobs. A failed or cancelled job, or a missing package decision
on a PR, fails the gate. Configure the `main` ruleset to require `Check` and
`Release context` on an up-to-date branch. CODEOWNERS identifies reviewers; GitHub rulesets control
review requirements and merge bypasses. Local files do not prove those settings
are enabled; verify them in the repository settings before a release.

Third-party Actions are pinned to full commit IDs. Dependabot maintains those
pins, the Cargo lockfiles for Core, Desktop, Hosted server and Hosted worker,
and both Bun lockfiles. The independent audit jobs use one current, logged
RustSec snapshot for all four Rust packages and run `bun audit` for both frontends. Audit failures
block `Check` without stopping functional jobs. Investigate new advisories
rather than pinning an older database.

Desktop pins upstream changes pending published releases:

- `age`: [commit `11c93ccd`](https://github.com/str4d/rage/commit/11c93ccd835302b94cacda33c480dc0327ac40b6)
  moves X25519 and HPKE/P-256 off the versions flagged by RustSec.
  The Codex compatibility fixture covers the existing scrypt format; the
  master key is unchanged.
- `i18n-config`: merged [PR #176](https://github.com/kellpossible/cargo-i18n/pull/176),
  commit `2ce7b1dfe9a8cc224288bf50cbc2a67a6de863c4`, replaces unmaintained
  `basic-toml` with `toml` for localization build configuration.
- `tauri-plugin-single-instance`: [PR #3759](https://github.com/tauri-apps/plugins-workspace/pull/3759),
  commit `1dba01713786ffbfd960745e73486541ffe93f33`, migrates Linux instance IPC
  to zbus 6 without changing the Windows or macOS backends. Relay explicitly
  enables zbus's Tokio runtime so instance callbacks and shutdown stay on
  Tauri's driven runtime rather than a private D-Bus executor.

Script checks enforce immutable, credential-free Git sources, matching manifest
and lockfile revisions, and the maintained parser. Replace each Git pin when a
reviewed published release includes its fix; keep dependency audits and compiler
checks enabled.

Hosted keeps `webauthn-rs` on 0.5.5: 0.6.2 requires `crypto-glue` with an RSA
feature the fixed `rsa` 0.10.0 removed. The resolved prerelease fails
[RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html).

Native credentials use `keyring-core` with an application-owned store: Windows
Credential Manager and macOS Keychain keep their existing providers; Linux uses
`dbus-secret-service-keyring-store` with encrypted Secret Service sessions.
The `service`/`username` attributes, collection defaults and Codex key names stay
unchanged. No credential is rewritten merely to select a provider, and Relay
does not replace keyring-core's process-global default store. The explicit native
store test writes and deletes only its unique synthetic entry; CI runs it with
an unlocked Secret Service on Linux and with Credential Manager on Windows.
The retired zbus 5 crates are absent from the lockfile, not ignored by the audit.

The remaining GTK3 dependency families retain these upstream constraints:

| Advisory | Dependency owner and required migration |
| --- | --- |
| [RUSTSEC-2024-0370](https://rustsec.org/advisories/RUSTSEC-2024-0370.html) | Tauri's GTK 0.18 family uses `proc-macro-error` 1 through `glib-macros` and `gtk3-macros`. |
| [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) | GTK 0.18 retains `glib` 0.18. The published fix requires `glib` 0.20 or newer, so qualify a coordinated Tauri/GTK migration rather than mixing incompatible GTK types. |

These paths are absent from the Windows dependency graph but remain relevant to
Linux delivery. They are unresolved upstream constraints, not false positives or
audit suppressions. Recheck published parent constraints before a platform
upgrade; qualify Linux credential access with an unlocked Secret Service.

Private vulnerability reporting and CodeQL default setup are repository settings,
not local workflow files. Changes to checked-in workflows and maintenance rules
take effect on GitHub only after they reach the relevant branch. Installer
builds still require a manual run or version-tag push; publication remains
restricted to version-tag pushes.

### Offline HTTP/2 transport check

On Windows, build the executable without replacing the running app, then run
the bounded diagnostic from the repository root:

~~~powershell
bun run app:build --no-bundle
$exe = (Resolve-Path .\desktop\src-tauri\target\release\zenith-relay.exe).Path
Get-FileHash -LiteralPath $exe -Algorithm SHA256
& $exe --diagnose-http2-retries | Out-Host
~~~

The mode exits before Desktop, single-instance, credential-store or database
initialization. It uses fresh in-memory sources and synthetic keys with fixed
loopback HTTP/2 prior-knowledge peers. A default reqwest client is the positive
retry control. Normal gateway dispatch then checks refused and uncertain resets,
HTTP 429 failover, candidate limits, one logical identity and one usage attempt
per physical send. No saved accounts, sources or proxies are loaded or changed.
All work has a 20-second deadline; listeners and child tasks are cancelled on exit.

Output is one JSON line with aggregate observations and fixed error codes.
Exit 0 requires every invariant to pass; invalid arguments, setup, timeout,
accounting/retry mismatches or output failures return 2. For installed-copy
qualification, repeat with that exact executable after updating to a build that
supports this flag and retain its SHA-256 with the result. Scope is the compiled
HTTP/2 client and gateway accounting; qualify TLS/ALPN, configured proxies, live
pool load and provider behavior separately.

Source-level transport regressions also exercise certificate-verified TLS with
negotiated `h2` ALPN, directly and through source-specific HTTP CONNECT proxies:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib runtime::http2_diagnostic::tests
~~~

The TLS suite uses freshly generated in-memory certificates and bounded loopback
peers, without prior knowledge or certificate-verification bypasses. It counts
HTTP/2 streams and CONNECT tunnels, compares real gateway dispatches with usage
attempts, and checks refused/uncertain resets, HTTP 429 failover, candidate limits
and an unavailable proxy with no direct bypass. A default-client positive control
must expose protocol-level resends. The TLS matrix has a 30-second deadline;
individual fixture connections and gateway calls are bounded separately.
These tests do not qualify an installed binary or a real provider/proxy combination.

### Subscription proxy diagnostics

For a bounded, anonymous comparison of the first two saved proxies, build the
debug executable with the standard Rust wrapper, then run from the repository root:

~~~powershell
bun scripts/build/cargo.mjs build --manifest-path desktop/src-tauri/Cargo.toml --locked
& .\desktop\src-tauri\target\debug\zenith-relay.exe --diagnose-subscription-proxies "$env:LOCALAPPDATA\Zenith Relay Dev"
~~~

This mode exits before desktop, gateway, or single-instance initialization. It
reads the existing proxy vault without key creation, migration, or file recovery;
it never changes assignments or passes account tokens/cookies. It issues at most
two header-only GET observations per proxy, through the selected proxy only,
using the subscription client's public headers and management HTTP admission.
Challenges stop that route; rate limits or positive Retry-After stop the comparison.

JSON labels A/B follow saved pool order and omit proxy URLs, credentials, labels,
and account inventory. `authentication: none` and `generationTested: false` are
explicit: a 401 proves neither account access nor model eligibility. `complete`
means both routes were observed, not that authentication succeeded; `deferred`
means a provider pause prevented the second route. Exit 0 returns observations;
exit 2 indicates a setup, argument, or output failure. Setup and argument errors
use fixed codes. The running Relay is not restarted.

To compare the exact subscription query with and without a bearer, use
`--diagnose-subscription-authorization` with the same absolute data root.
It selects one enabled, non-draining Codex account eligible for quota monitoring,
with an existing explicit proxy assignment. Pool membership is not required for
this metadata-only read. It validates the account through the normal account
check, then uses the same canonical `account_id` for two subscription requests:
anonymous first, bearer second. A challenge, rate limit, or Retry-After stops
further requests. The bounded diagnostic never refreshes tokens, retries, changes
assignments, launches the desktop, or stores provider responses. It rechecks
account registration, credentials, and proxy assignment before each dispatch.
The account-check body is parsed only in memory; subscription observations retain
safe headers only. Account ids, credentials, URLs, and bodies are omitted from JSON.
`accountCheckAccepted` proves that check only, not subscription or model access.
Both subscription requests must complete for `status: complete`; inspect their
individual statuses rather than interpreting completion as authorization success.

### Experimental BPS image probe

Normal builds disable BPS Images in the pool because upstream availability is
unreliable. The adapter and its tests remain available behind an explicit build
feature. To build a research-enabled Desktop executable, use
`bun run app:build --no-bundle --features experimental-bps-images`; omit the
feature for normal builds. This is not a saved setting and does not affect
Codex Images or BPS text. The separate probe below is always explicit and never
enables pool Images.

With explicit permission to consume the selected subscription's image quota:

~~~powershell
& .\desktop\src-tauri\target\debug\zenith-relay.exe --probe-bps-images "$env:LOCALAPPDATA\Zenith Relay Dev" --allow-generation 1024x1024
~~~

This separate diagnostic sends exactly one synthetic image request per invocation
to the BPS Images endpoint, with `gpt-image-2`, high quality, PNG and `n=1`.
It omits `stream`, which the observed BPS contract rejects even when false.
It reads an eligible Excel account's existing credentials and explicit proxy
route without refreshing, migrating, modifying the pool or starting Desktop.
Redirects, transport retries, account switching and Codex fallback are disabled.
An interrupted request remains execution-uncertain and must not be replayed.

Allowed experimental sizes are `1024x1024`, `2048x2048` and `3840x2160`;
these are probe cases, not advertised BPS capabilities. Supply the returned
`accountRef` as the final argument to keep later probes on that same account.
Inspect `status` and actual PNG-header `dimensions`, not just HTTP success or
requested metadata. Results include bounded metadata, reported token counters
and sanitized errors; image bytes are not retained. These direct research sends
are not added to the working pool's usage history (`poolUsageRecorded=false`).
The CLI does not enable BPS image participants or establish 2K/4K support.

For an explicitly requested preview, append `--save-image ABSOLUTE_PROMPT_FILE
ABSOLUTE_OUTPUT_PNG` after the optional account reference. The UTF-8 prompt file
must be nonempty and at most 16 KiB; the output must be a new PNG file in an
existing directory. Directory write access is checked before consuming quota.
Only a single completed PNG result is saved, never a provider
error or unverified response. Prompt text and image bytes are not printed. A save
failure does not authorize another generation; inspect `outputFile` or
`outputError` alongside the generation status. Omit this option to retain the
synthetic, metadata-only probe behavior.

### Focused checks

For Markdown-only changes, review the content, then check local links and
whitespace. Run the install command once per checkout with the pinned Bun:

~~~powershell
bun install --cwd desktop/frontend --frozen-lockfile
bun ./scripts/check/check-docs.mjs
git diff --check -- '*.md' '*.markdown'
~~~

The equivalent is `bun run check:docs` from `desktop/frontend`. See
[what it verifies](README.md#check-documentation). For Hosted design changes,
keep visual rules in [DESIGN.md](../hosted/web/DESIGN.md#overview). Link each
surface brief there. Keep examples aligned with the declared tokens; verify
dimensions and interactions against the owning components and styles.

For bundled Help, also check all locales and the rendered guide. With
[browser dependencies](#prepare-or-run-desktop) installed, the Playwright
configuration builds the frontend, checks the compressed Help size and
serves the result on loopback:

~~~powershell
cd desktop/frontend
bun test tests/unit/i18n/help-contract.test.ts tests/unit/i18n/localization.test.ts tests/unit/i18n/i18n.test.ts
bun x --no-install playwright test operations/help-updates.spec.ts
cd ../..
~~~

If a guide exceeds its budget, shorten repeated explanations rather than
dropping error codes, recovery steps or raising the limit.

For behavior changes, reuse existing coverage or add regression cases that
exercise the affected contract when tests are in scope. Avoid tests that
merely repeat implementation, renamed identifiers, or document wording.
After relevant checks pass, expand or repeat them only for new changes,
failures, or an unresolved concern.

These two checks are the same ones CI runs. They need Bun, not PowerShell.
Use the branch targeted by the pull request as the base reference:

~~~sh
git fetch origin
BASE_REF=origin/main
bun ./scripts/check/check-agent-guardrails.mjs "$BASE_REF"
bun ./scripts/check/check-duplicate-code.mjs "$BASE_REF"
~~~

Replace `origin/main` with the target branch for a release or development pull
request. From `desktop/frontend`, the same commands are
`bun run check:guardrails -- "$BASE_REF"` and
`bun run check:duplicates -- "$BASE_REF"`.
Local guardrails also check non-ignored, untracked Rust source files without
changing the Git index. The duplicate-code check covers Core, Desktop and Hosted
Rust, and compares Desktop, Hosted and shared frontend sources together.

For PR template or metadata-workflow changes, run the isolated policy tests:

~~~powershell
bun test ./scripts/check/pr-metadata.test.mjs
~~~

The metadata workflow loads its validator from the PR's base commit. It must
never check out or execute PR-head code in `pull_request_target`, interpolate
PR text into scripts, or require write permissions or repository secrets.
The regular Build workflow also runs these tests against the proposed changes
in its unprivileged `pull_request` context.

For build, setup, check, or cleanup scripts, run
`bun run test:scripts`. The Build workflow
runs this same suite.

### Frontend and desktop

~~~powershell
cd desktop/frontend
bun run check
bun run test:unit
bun run build
bun run test:e2e
~~~

#### Renderer responsiveness checks

Use the existing suite for the changed surface; do not add a new test file or
benchmark diary for each fix.

| Surface | Suites under `desktop/frontend/tests/e2e` |
| --- | --- |
| Startup and navigation | `operations/startup.spec.ts`, `runtime/seamless-navigation.spec.ts` |
| Events and background work | `runtime/frontend-activity.spec.ts`, `runtime/runtime-refresh.spec.ts`, `settings/interface-workload.spec.ts` |
| Usage | `usage/usage-event-refresh.spec.ts`, `usage/usage-loading.spec.ts`, `usage/usage-performance.spec.ts` |
| Saved views | `runtime/previous-snapshots.spec.ts`, `overview/overview-persistence.spec.ts` |
| Network settings | `operations/network-refresh.spec.ts`, `operations/hosted-network.spec.ts` |

Run a selected suite from `desktop/frontend`, for example:

~~~powershell
bunx --no-install playwright test tests/e2e/usage/usage-event-refresh.spec.ts
~~~

Cover pending-read navigation, latest-filter wins, failures, cache invalidation and
saved-view clearing. Use the [Desktop contract](architecture/CORE_AND_DESKTOP.md#desktop-workspace)
for behavior; check affected locales, compact layouts and dialog focus.

For native telemetry or snapshot changes, run the owning Rust tests from the root:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked local_pool::store::telemetry_db::tests -- --test-threads=1
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked local_pool::commands::state:: -- --test-threads=1
~~~

Serialize Cargo runs. Opt-in `measure_*` tests live next to their implementation;
run them with `--ignored --nocapture` on the same fixture and build profile for a
before/after comparison. Keep measured results in review evidence, not this guide.
Mocked IPC counts and local CPU probes do not establish installed-app latency,
memory consumption or provider speed. Builds do not replace or restart Desktop.
For a release UI or layout change, run the focused Playwright suites as well:

~~~powershell
cd desktop/frontend
bunx --no-install playwright test tests/e2e/visual-matrix
bunx --no-install playwright test tests/e2e/operations
bun run screenshots
~~~

The visual matrix is the responsive/appearance gate. The operations folder is
the interaction and state-transition gate. `bun run screenshots` regenerates
four standalone PNGs using the mocked Desktop shell:
[Overview](screenshots/overview.png), [Connections](screenshots/connections.png),
[Pool](screenshots/pool.png) and [Usage](screenshots/usage.png).
These fixtures are separate from the [README tour](#readme-tour).
Browser scripts use the installed Playwright CLI through `bunx --no-install`,
preserving its Node interpreter on Windows.

The root verification command includes unit, build, browser and native checks.
Packaging or updater changes also require `bun run app:build`; see
[Build the desktop executable](#build-the-desktop-executable) for installer options
and compiler setup. On Windows, the executable is
`desktop/src-tauri/target/release/zenith-relay.exe`. Building does not replace or restart
an installed Relay.

The Desktop release profile uses 16 codegen units for `zenith-relay-core` to
avoid the observed Windows compiler crash with a single large unit. Release
optimization and cross-crate LTO remain enabled; other packages retain their
existing profile settings.

### Hosted web

From `hosted/web`, check the application:

~~~powershell
bun install --frozen-lockfile
bun run test
bun run build
bun run test:built
bun run test:e2e
~~~

`test:built` serves the compiled catalog and branded sites through synthetic
browser responses. The Playwright suites run on loopback. Install Chromium with
`bunx --no-install playwright install chromium`, or set
`PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH` to an existing executable. The Build workflow
checks Hosted in a sparse checkout without `desktop/`. It exercises the built site
against the Rust server, a disposable PostgreSQL cluster and a virtual passkey. For local
commands and test prerequisites see the [server guide](../hosted/server/VERIFICATION.md#verify).
The installed Desktop WebView and real authenticator/provider acceptance remain separate.

### Build artifacts

Stop builds and browser tests before cleanup. From the repository root:

~~~powershell
bun run clean --size
bun run clean --incremental --apply
~~~

Cleanup previews paths by default. `--size` also measures them; only `--apply`
deletes them. The default scope is `desktop/frontend/.build`, `desktop/frontend/dist`,
`hosted/web/dist` and `.build/dev-web`. Use `--worker` for only the Worker
target. Use `--all` instead
to also remove test reports, Desktop browser captures, `.build/desktop`,
`.build/rust/msbuild-temp`, Core, Desktop, Hosted server and Worker targets, and Tauri
permission schemas. **This includes the locally built release executable.**
From `desktop/frontend`, the equivalent commands are `bun run clean` and `bun run clean:all`.

Use `bun run clean --incremental --apply` to remove only Rust debug
incremental caches. Compiled dependencies, release executables and frontend builds
stay available; the next debug build may take longer. On Windows, an optional
positive integer GiB budget in `.build/rust-cache-budget-gib` enables the local
Cargo wrapper's periodic cleanup of eligible debug intermediates. Preview with
`pwsh -File scripts/maintenance/rust-cache.ps1`. Busy caches are skipped.

Paths are anchored to this checkout, not the caller's working directory. All
targets and their parents inside the checkout are checked before removal;
links, non-directories, or unreadable metadata abort cleanup. Removal errors
stop the command, but already removed artifacts are not restored.
Other `.build` contents, including worktrees, tool caches and saved exports in
`.build/output`, are preserved. Other `gen` contents, committed `docs/screenshots`,
user data, and installed applications are not targets.

Managed builds, verification and development block concurrent cleanup. Stop
standalone commands yourself. Cleanup paths live in `scripts/maintenance/artifact-paths.mjs`;
shared path and activity guards live in `scripts/lib`.
Run `bun test ./scripts/maintenance/clean.test.mjs` after cleanup-tooling changes.
These synthetic cleanup checks also run in CI and preserve build artifacts.

### Windows private sign-in check

Run the opt-in native regression on a Windows desktop with WebView2 installed:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay private_webviews_start_clean_while_another_private_window_stays_open -- --ignored --test-threads=1
~~~

It opens hidden WebViews against a synthetic loopback page, checks private
storage isolation and verifies cache cleanup. The embedded pane is also checked
for client-area placement and the absence of Tauri command access.

#### Isolated Windows passkey prototype

From x64 Developer PowerShell 7 with Windows SDK 10.0.28000.0, run
`./scripts/diagnostics/passkey-windows/check.ps1 -Mode WebView` for an offline
ES256 sign/verify check in a separate WebView2 profile. The script locates
the signed .NET Framework WebView2 Core assembly from Visual Studio and x64
loader from Cargo, or accepts `-WebViewCore` and `-Loader` paths.
`-Mode Registration` temporarily registers a dedicated developer package and
checks Windows COM callbacks without enabling the provider. It requires
Developer Mode already enabled. Neither check proves an interactive sign-in.

`-Mode Interactive` also requires Windows Hello. When prompted, enable only
**Zenith Relay (local test)** in Windows passkey settings, then select that
provider for both operations at `relay-passkey.test`. Cancel if missing.
Use `-Mode Native` as a control with Windows WebAuthn API 9: it targets the
enabled test provider directly, without WebView2, and requires confirmation.
`-Mode Picker` skips enumeration and asks Windows to show its normal chooser.
Select only the test provider; the script requires its creation callback before sign-in.
The key exists only in the test process. Let the script finish to unregister
the provider and package. This is not the installed Relay or a provider login.

### Shared runtime

Run the affected core contracts, including stream/terminal handling, usage,
continuations and lease isolation. Contract details stay in
the [Core and Desktop chapters](architecture/CORE_AND_DESKTOP.md#contract-map) and [BPS](architecture/BASIS_POINTS.md).

~~~powershell
bun scripts/build/cargo.mjs fmt --manifest-path crates/relay-core/Cargo.toml --all -- --check
bun scripts/build/cargo.mjs check --manifest-path crates/relay-core/Cargo.toml --all-targets --locked
bun scripts/build/cargo.mjs clippy --manifest-path crates/relay-core/Cargo.toml --all-targets --locked -- -D warnings
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked
~~~

#### Protocol compatibility matrix

The ordinary core suite includes the matrix. To print each verified client → upstream
pair without provider traffic:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib --test gateway --no-fail-fast -- protocol_matrix --nocapture --test-threads=1
~~~

| Question | Where to check | Limit of the evidence |
| --- | --- | --- |
| Will a translated conversation survive another turn? | [Adapter chains](../crates/relay-core/src/protocol/adapter/translation/tests/chains.rs): six rounds of two calls to the same tool, reversed results, a final answer and usage per turn, in JSON and fragmented SSE. | Covers the 20 converted directions, not a process restart. Other adapter fixtures cover media, schemas, reasoning effort and Messages cache TTL. |
| Does a complete tool exchange reach the right provider? | [Desktop gateway matrix](../crates/relay-core/src/providers/keys/dispatch/desktop/tool_matrix.rs): 25 JSON pairs through a loopback TLS peer, two parallel calls, reversed results, final text and two usage records. | Converted Interactions must allow a checkpoint. Run `converted_interactions_store_false_has_no_reusable_id` separately for the stateless case. |
| Did the gateway record the right usage and avoid a resend? | [Loopback metering](../crates/relay-core/tests/gateway/protocol_matrix/metering.rs): 25 wire pairs, including cache, thinking and interrupted streams. | The WebSocket column covers a Responses client with an HTTP/SSE upstream, not provider WebSockets. `-` means not applicable. |
| Do native calls and tool results stay paired? | Also run the Core library filter `providers::keys::dispatch::desktop::` for the [native cycles](../crates/relay-core/src/providers/keys/dispatch/desktop.rs). | Exercises configured fixture endpoints in the Desktop runtime, not installed clients. Leave installed-client probes ignored. |
| Does Hosted accept that conversion? | Run the Core integration target [`hosted_execution_boundary`](../crates/relay-core/tests/hosted_execution_boundary.rs) and the [server route checks](roadmaps/HOSTED.md#qualify-one-additional-route). | A working Desktop conversion does not grant a Hosted offer or authorize a second send. |

A rejected PDF name is a separate case from passing the bytes without a name;
Relay does not silently drop it.

### Protocol optimization probes

The local probes use synthetic inputs and loopback, not provider quota. Compare
the same machine, build profile and fixtures before/after; preserve unrelated
dirty work. Report results in chat or review, not this guide. Local CPU, bytes and
mock timings do not establish installed-app memory, provider TTFT, cache hits or
billing savings. Keep ordinary correctness/continuation tests passing.

#### Inspect a SIWC replay omission locally

Start a debug Relay in a terminal with request diagnostics enabled. Set
`ZENITH_RELAY_SIWC_PROBE_SESSION` in that process to the ID of one synthetic
root chat (for a manual client, use a fresh UUID as `x-session-id` on both turns).
Keep the same SIWC account; leave `prompt_cache_key` unchanged. If the only
difference at output index `0` is one missing object, the terminal prints
`SIWC omitted output field: <name>` once. Only short ASCII identifiers are shown.
Other chats, redirected output and release builds do not collect names; exports show `other`.

#### SIWC live cache comparison

`bun scripts/diagnostics/siwc-cache-probe.mjs --help` describes a separate live
probe. It requires explicit authorization and `--allow-requests MODEL EFFORT`;
it consumes provider quota for at most six synthetic generations with no retries.
Supply a current SIWC `accessToken` and optional account `proxyUrl` as JSON through
stdin from an authorized in-memory credential source, never command arguments,
checked-in fixtures or a plaintext file. Preserve the account's configured proxy.
HTTP and a persistent WebSocket use isolated cache cohorts with the same model,
reasoning and tool cycle. The probe compares both transports explicitly.
In normal use Relay prefers WebSocket and allows [HTTP fallback](architecture/CONNECTION_LIFECYCLE.md#upgrade-refusals-and-http-fallback)
only for specific upgrade refusals.
Output contains bounded timing/byte/usage observations,
not credentials, prompts or response IDs. Cache hits do not prove billing savings.
Use `bun test ./scripts/diagnostics/siwc-cache-probe.test.mjs` for offline checks.

#### BPS discovery continuation probe

Check retained-size accounting and exact continuation-budget boundaries, then
measure local lookup advancement for small, large-schema, and fragmented-output
fixtures. Preparation stays outside the timing window; use the same build profile
for both runs. These timings do not measure provider latency or process memory.

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib discovery::tests::continuation -- --include-ignored --nocapture --test-threads=1
~~~

#### Request compression probe

Compare identity/Zstd transfer and copied/shared request bodies:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --target-dir desktop/src-tauri/target --locked --release --lib payload:: -- --include-ignored --nocapture --test-threads=1
~~~

Fixtures and sampling live with the tests. Windows timer-floor differences are
inconclusive. Do not change the 64 KiB–8 MiB gate, two-job limit or native-Codex
allowlist based only on a mock link; BPS compression needs separate evidence.

#### Schema and cache probes

Schema conversion, with exact-output equivalence:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --target-dir desktop/src-tauri/target --locked --release --lib measure_canonical_gemini_schema_conversion -- --ignored --nocapture --test-threads=1
~~~

Historical catalog preparation:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib measure_catalog_history_preparation -- --ignored --nocapture --test-threads=1
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib measure_bps_large_history_preparation -- --ignored --nocapture --test-threads=1
~~~

Claude catalog preparation with 200 synthetic models and the installed client's
publisher metadata (Desktop 4.29.0+ on Windows or macOS):

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay measure_catalog_preparation_and_publisher_probe -- --ignored --nocapture --test-threads=1
~~~

This reads version metadata without opening the client, changing its profiles,
or sending provider requests. Compare preparation time and publisher-probe count;
these measurements do not establish live response latency.

Installed Claude Code capability-to-wire qualification, using model rows produced
by Relay's actual profile generator:

~~~powershell
$env:ZENITH_CLAUDE_CODE_BIN = 'C:\path\to\installed\claude.exe'
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay installed_claude_code_preserves_generated_identity_and_native_effort -- --ignored --nocapture --test-threads=1
~~~

Select the exact executable for the intended Desktop/Code version, not an
unrelated newer installation. The test starts an isolated CLI process with
`--bare`, no tools or permission bypass, an empty temporary profile and a synthetic
key. It sends only to its loopback fixture and checks unchanged model IDs,
exact effort, one generation request per case, and a complete synthetic SSE
answer. Each child has time/output limits; temporary profiles are removed after
the run. It does not close Desktop, read working accounts, or establish actual
Desktop picker/settings handoff or real-provider acceptance. Keep unsupported
effort controls separate: Code may downgrade a native model's unsupported level
even without a Relay alias.

To qualify the same installed executable through Relay's actual in-process
gateway, generated profile rows, and a synthetic Messages upstream:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay installed_claude_code_roundtrips_generated_identity_through_gateway -- --ignored --nocapture --test-threads=1
~~~

Use the same explicit `ZENITH_CLAUDE_CODE_BIN`. The fixture owns both loopback
servers and synthetic keys; it never attaches to the running Relay or a real
provider. It checks the client alias, canonical upstream model, exact effort,
one physical request and one successful usage record per case. The bounded
observer buffers the synthetic SSE reply for correctness checks.
Client token-count calls remain local fixture replies, not token-count endpoint
qualification. Desktop UI handoff, sparse menus and real-provider acceptance
remain separate.

For the installed client's complete synthetic tool cycle through native Messages
and explicitly declared Responses, Chat Completions and Gemini upstreams:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay installed_claude_code_completes_gateway_tool_cycle -- --ignored --nocapture --test-threads=1
~~~

This opts in only the fixture's deterministic `mcp__relay_contract__lookup` tool.
Built-in tools stay disabled and the strict MCP configuration contains only that
local stdio server. `--allowedTools` authorizes that exact synthetic tool, not a
general permission bypass. Its loopback audit callback uses a fresh per-case
capability and must occur between the two generations. A successful case needs
one audited execution, the original call ID/name/arguments and result in order,
two physical sends, matching effort and terminal usage on both sends. The fixture
server negotiates MCP 2025-11-25 and exits on EOF or its deadline; it is not a
general MCP implementation. Each synthetic endpoint declares its own protocol
support, without relaxing native-protocol admission. Messages, Responses and Chat
cases use the declared Max/XHigh levels; the Gemini case declares and requests
High. This is an independent supported-level case, not a substituted Max/XHigh.
The Chat case checks reasoning replay, and Gemini checks original thought
signatures and function-call/result association. A non-opt-in unit check also
validates the foreign fixtures and fragmented streams without launching Code.
Other tool types, real provider behavior, streaming latency and Desktop UI remain
separate checks.

#### Installed Codex tool cycle

Qualify an explicitly selected Codex executable through a generated Relay catalog,
the in-process gateway and a synthetic native Responses upstream:

~~~powershell
$env:ZENITH_CODEX_BIN = 'C:\path\to\installed\codex.exe'
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay installed_codex_completes_gateway_tool_cycle -- --ignored --nocapture --test-threads=1
~~~

The driver uses an empty temporary `CODEX_HOME`, strict inline config, ephemeral
sessions and a read-only sandbox. User config, project instructions, remote
discovery, plugins, telemetry and updates stay outside the fixture. Its only MCP
server exposes the deterministic lookup tool; all generation and audit traffic
stays on loopback with synthetic keys. Any unexpected connection fails the check.
The test requires positive adoption of the generated instructions, unchanged model
and declared Low effort, one audited execution, two physical requests and two
terminal usage records. A content/type/order digest checks every text part of the
client's tool result at the physical upstream, including client-added metadata.
For each run record the selected executable version and [route inputs](roadmaps/DESKTOP.md#qualify-one-route).
The observer forwards SSE bytes incrementally with backpressure and reports first-byte, first-text,
tool-argument and terminal timing separately. A synthetic upstream is not a
provider-latency benchmark. This mode leaves working accounts and the running
Relay untouched.

For an explicitly authorized real-provider check, select an existing Codex profile,
one model from its generated catalog and an exact declared effort:

~~~powershell
$cli = (Get-Command codex.exe -CommandType Application | Select-Object -First 1).Source
$profile = Join-Path $HOME '.codex\config.toml'
bun scripts/diagnostics/check-codex-wire.mjs --cli "$cli" --profile "$profile" --model "<generated catalog ID>" --effort high --allow-provider-requests
~~~

This mode makes real generation requests through the selected profile's
authenticated loopback `/v1` provider. Its local key stays in the parent process;
the isolated client receives a synthetic observer key. Only the selected catalog
row is copied into temporary state. The check requires two generation requests,
one audited MCP execution, the original dynamic call identity and complete result,
two completed SSE responses, and the exact final acknowledgement. Unknown
connections, extra generations and unrelated built-in execution fail qualification.
The output distinguishes `live_gateway` from synthetic modes and reports client
cycle and between-request time. Match its Relay request IDs against retained
usage/attempt records before claiming physical-send counts or accounting acceptance.
When a completed stream leaves `output` empty, the check uses indexed
`response.output_item.done` snapshots without changing the SSE sent to Codex.

Add `--scenario parallel` to qualify two independent MCP functions in the first
response and both distinct results in the next request. Each tool has its own audit
and expected result. The check preserves namespaces, dynamic call IDs and argument
strings, and accepts independently returned result order. Duplicate executions,
swapped/missing results, a serial-only first response, explicit disabled parallel
policy and unrelated executable output fail qualification. A rejected audit blocks
the next provider generation. The ordinary single-function scenario remains the
default. Effort comes from the selected catalog row and is checked unchanged on
the wire; the installed client's strict configuration must also accept it.

Qualification remains specific to the selected client version, model, effort and
route. JSON clients, other tool kinds, larger batches, media, foreign protocols,
Desktop UI handoff and provider failure/recovery need their own checks. A cache hit
on the next turn is an observation, not a matched cold/warm performance comparison.

Prepared BPS prefix reuse and opt-in debug fingerprinting:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --target-dir desktop/src-tauri/target --locked --release --lib measure_bps_turn_prefix_reuse -- --ignored --nocapture --test-threads=1
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --target-dir desktop/src-tauri/target --locked --release --lib measure_cache_context_fingerprinting -- --ignored --nocapture --test-threads=1
~~~

Preserve tool order, original schemas, malformed-declaration rejection and
current-call permissions. Debug fingerprint timings do not describe debug-off work.

#### BPS stream and batch probes

Measure parallel stream normalization, passthrough output during batch expansion,
and single-call batch screening:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib -- parallel_stream_normalization_latency measure_bps_batch_passthrough measure_bps_single_call_batch_probe --ignored --nocapture --test-threads=1
~~~

Preserve native call identity, output order, atomic batch validation and terminal
barriers. These probes measure local CPU work; qualify provider timing/cache separately.

#### BPS tool-envelope probe

Compare referenced and legacy envelope decoding on identical synthetic inputs:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib performance::envelope -- --include-ignored --nocapture --test-threads=1
~~~

Run the same build profile before and after a change. The probe checks exact
payload serialization and unchanged inputs, then reports local decode medians
and p90 for object and JSON-string envelopes. It does not measure provider
latency or token savings; small timing differences may be noise.

Discovery classification and cleanup, including the client call/result/next-response
regression and malformed-argument checks:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib discovery::tests::inspection -- --include-ignored --nocapture --test-threads=1
~~~

### BPS attachment preparation probe

Compare in-place image resolution with the reference JSON-roundtrip path:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib measure_bps_attachment_json_roundtrips -- --ignored --nocapture --test-threads=1
~~~

Preserve exact serialized output and discovery continuation state. JSON/SSE,
catalog continuation and a warm request must reuse the same uploaded file reference.
This measures preparation, not real upload or provider generation.

### Pool rotation acceptance

The core suite covers lifecycle churn and mixed loopback transports. CI also
runs the opt-in per-principal queue-limit test:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib large_mixed_queue_reaches_per_principal_limit_without_starvation -- --ignored --nocapture
~~~

Measure scheduler overhead separately from provider latency:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib scheduling_latency_under_contention -- --ignored --nocapture
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib million_weighted_dispatches_in_reordered_waves -- --ignored --nocapture
~~~

For 240 mixed-transport loopback waves of 24 requests each:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --test accounts extended_mixed_transport_soak -- --ignored --nocapture
~~~

Set `RELAY_TEST_MIXED_SOAK_SECONDS` for an additional sustained phase
(86,400 for one day, up to 259,200 for three days). The same gateway handles
24 concurrent requests every 2.4 seconds without catch-up bursts. The fixture
checks and discards the recorded requests after each wave. This tests the
local engine, not Hosted storage or upstream capacity.

Check bounded metadata, fairness across principals and release after draining.
Scheduler timings have no hardware-dependent pass threshold or provider I/O.

Live acceptance still requires an explicitly authorized isolated pool and the
installed executable's identity. Include unequal generation durations, quota
resets, cancellations, and account replacement; verify outcomes and ownership,
not only the visible reply. Do not replace or restart the user's app as part of
a synthetic check.

#### Large pool comparison

Run these commands separately on both revisions with no other builds active.
Use the same toolchain, machine and synthetic workload; no provider or user
database is involved.

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --release --locked --lib -- --ignored --nocapture --test-threads=1 admission_phase_comparison automatic_pool_comparison refresh_pool_comparison
bun scripts/build/cargo.mjs test --manifest-path desktop/src-tauri/Cargo.toml --locked --bin zenith-relay inventory_storage_comparison -- --ignored --nocapture
~~~

Use `RELAY_TEST_POOL_SIZE=1000` or `10000` to isolate a size. For peak memory
measure the test executable printed by Cargo, not the compiler. Use identical
test filters: a process peak includes test setup and all preceding tests.
The rotation fixture times preview **and** reservation for 600 turns. The
phase fixture separates eligibility, ranking and reservation with empty or
populated history. The refresh fixture checks six job types per connection
against a full scan. The SQLite fixture counts loader reads on a cold inventory,
warm individual lookups and one revision change, not operating-system disk I/O.

#### Cache-affinity admission comparison

Run the synthetic admission fixture with:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --target-dir desktop/src-tauri/target --locked --release --lib measure_cache_affinity_under_parallel_load -- --ignored --nocapture --test-threads=1
~~~

Cover both sides of the margin, unequal/saturated capacity, quota/health/order
policies, owner yield and ordinary no-affinity scheduling. This measures route
reuse, not cached tokens; preserve payloads and continuation ownership.

### Manual quality observations

`quality_probe` is a development example, not a startup/background monitor.
Use it only when live generation is explicitly authorized; it consumes quota
and may cost money. Start with one model and two samples. Compare models with
the same batch and explicit supported effort, using a request key scoped to
the intended members. A model ID alone does not select an account or prove
the upstream protocol.

With an already running local Relay and an existing scoped **pool request key**
in `ZENITH_RELAY_PROBE_KEY` (not a management token or provider credential):

~~~powershell
bun scripts/build/cargo.mjs run --manifest-path crates/relay-core/Cargo.toml --locked --example quality_probe -- --allow-requests http://127.0.0.1:PORT/v1 model-a,model-b 2 high
~~~

Replace `PORT` and the model IDs with the intended local endpoint and exact
catalog IDs. Supply the environment variable securely; do not put credentials
in commands, source, fixtures, or reports. The probe rejects external hosts,
URLs containing credentials/query/fragment, proxies, and redirects. The request
limit is 1–4 models × 1–8 samples (maximum 32), sequential, with no retry or
external judge. This is **not a token or monetary budget**: BPS ignores
`max_output_tokens`, so use conservative batches and account-side limits.

JSON-lines reports contain local-reference correctness, inconclusive counts,
latency and numeric usage; they omit raw prompts, answers, and credentials.
Wrong well-formed answers count as incorrect. Transport errors, refusals,
unfinished output and invalid answer shapes count as inconclusive. The probe
does not quarantine, disable, or reconfigure anything; normal gateway requests
still affect usage/quota and ordinary route health. This is not an isolated
provider observation channel, and a mixed pool cannot yield account-specific
quality conclusions. A small sample is not proof of degradation or its absence.

Local, synthetic checks do not send provider requests:

~~~powershell
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --lib quality::tests
bun scripts/build/cargo.mjs test --manifest-path crates/relay-core/Cargo.toml --locked --example quality_probe
~~~

## Change and release flow

1. Inspect the active branch and working tree. Preserve unrelated local work.
2. Change the owning layer and update its callers only when its contract
   changes.
3. For behavior changes, use coverage that would detect a regression. Add or
   update a focused case when existing coverage leaves a meaningful gap.
4. Run the relevant checks and refresh affected screenshots or [tour scenes](#readme-tour).
5. Review the diff for secret leakage, stale Help wording, and generated-file
   noise.
6. Update the English changelog and its separate translations for user-visible behavior, or state in the
   PR why no entry is needed.
7. Verify contributor consent and rights, required checks, and the applicable
   CODEOWNER review. Target the development/release branch designated by the
   maintainer; do not assume every PR should go directly to <code>main</code>.
8. Merge reviewed release work into <code>main</code> when the maintainer is
   ready to release it. Tag and publish a product release
   after the release checks pass; reserve a <code>production-ready</code> claim
   for the [Desktop](roadmaps/DESKTOP.md) or [Hosted](roadmaps/HOSTED.md)
   live acceptance gates, as applicable.

### Continuous integration

Pull requests and pushes to <code>main</code> and <code>release/**</code> do not build
Desktop installers or publish a release. Pushing a <code>v*</code> tag builds the Desktop
installers and, after those checks pass, publishes the GitHub Release and updater
manifest. The release remains a draft until every asset upload and the stable
updater manifest succeed. Failed uploads stop publication and can be retried.
A manual Build run retains desktop installers as Actions artifacts
without publishing, even when started from a tag.

Desktop and Hosted browser checks each run in four independent Playwright
shards. Desktop installer builds run alongside the checks; publication requires
the [CI gate](#required-ci-and-dependency-maintenance) and all six Desktop builds.

### macOS distribution

macOS builds use Tauri's ad-hoc identity (`APPLE_SIGNING_IDENTITY=-`); they do
not need an Apple Developer Program membership or Apple secrets. The release
build checks the app inside the DMG and the updater archive for a valid ad-hoc
signature before publishing. Release assets include SHA-256 checksums. Ad-hoc
signing does not establish a trusted developer identity and is not Apple
notarization, so downloaded apps still require the one-time macOS approval
described in the localized Help. Test fresh installation and in-app
updating on separate Intel and Apple Silicon Macs before claiming that those
flows work end to end. Never remove quarantine from the whole system or all
downloads. The `TAURI_SIGNING_PRIVATE_KEY` secret remains required for signed
in-app updates; it is separate from macOS code signing.

### GitHub merge requirements

Maintainers should configure branch protection or rulesets for the branches
that accept changes. Require pull requests, the <code>Release context</code>
status check, an up-to-date branch, and code-owner review for the paths in
<code>.github/CODEOWNERS</code>. Restrict bypass permissions to the intended
maintainers. These files alone do not enable branch protection. A PR author
cannot approve their own PR as a code owner; owner-authored policy changes need
another authorized reviewer or an explicitly managed maintainer exception.

GitHub loads the <code>pull_request_target</code> workflow from the repository's
default branch; this workflow explicitly loads the validator from the PR's base
commit. Bootstrap the workflow in the default branch and the agreement,
template, validator, and tests in each target branch through maintainer review
before making the check required.

In **Settings → Actions → Policies**, scope the active event policy to the
exact workflow path `.github/workflows/pr-metadata.yml` and allow only
`pull_request_target` in that policy. Leave the default block in place for
other workflows. Verify that `Release context` runs on a PR before relying on
the check.

A policy change must not use its own proposed wording to authorize itself.
The template links to the agreement on `main`, with no version and no
release-branch pin. Changing the link or the agreement requires the template,
validator, and tests to change together. Open pull requests need fresh consent
after the new text is on `main`.

### Updater changelog for release admins

The updater changelog is read from the GitHub Release body. In the published
Release, put each translation after a <code>relay-notes:&lt;locale&gt;</code>
marker. A section continues until the next marker. A pull request note can stay
in the contributor's own language and can include a screenshot; add the locale
markers when publishing the Release, not in the pull request or source changelogs.
The release workflow generates these blocks from the separate changelog files.

~~~markdown
<!-- relay-notes:en -->
- English changes

<!-- relay-notes:ru -->
- [Russian translation of the changes]
~~~

Use lowercase locale codes. For a new language, add another section such as
<code>&lt;!-- relay-notes:zh --&gt;</code>; no updater code change is required. The
app selects the exact locale, then its base language, then English, and finally
the first available section.

After editing the Release, rerun the <code>Publish updater manifest</code> job.
It copies the current Release body into <code>latest.json</code>; editing the
Release without rerunning that job does not update the in-app changelog.
