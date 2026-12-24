# Zenith Relay documentation

[Download Desktop and watch the tour](../README.md) ·
[English Help](help/en/README.md) · [Справка на русском](help/ru/README.md) · [简体中文帮助](help/zh-CN/README.md)

**Working on the code?** Compare the [target architecture](architecture/README.md#target-architecture)
with [how Relay runs today](architecture/README.md#how-the-pieces-fit).
For a folder-by-folder overview, see the [repository tree](#repository-tree).
For installation, go to [Hosted](#run-your-own-server).

Using an app subscription? [Subscription use](architecture/SUBSCRIPTION_USE.md)
explains that Relay consumes consumer-plan quota through an unofficial client;
provider permission and account risk are separate from a successful login.

## Find the right document

For a local pool, install **Desktop**. You don't need a server. The guides
are also available in **Help** inside the app.

| In Desktop | English | Русский | 简体中文 |
| --- | --- | --- | --- |
| Send a first request | [Quick start](help/en/README.md#quick-start) | [Быстрый старт](help/ru/README.md#быстрый-старт) | [快速开始](help/zh-CN/README.md#快速开始) |
| Add a connection | [Account](help/en/README.md#account-sign-in) · [API source](help/en/README.md#api-sources) | [Аккаунт](help/ru/README.md#вход-в-аккаунт) · [API-источник](help/ru/README.md#api-источники) | [账号](help/zh-CN/README.md#登录账号) · [API 来源](help/zh-CN/README.md#api-来源) |
| Connect a client | [Applications](help/en/README.md#applications) · [Local API](help/en/README.md#local-api) | [Приложения](help/ru/README.md#приложения) · [Локальный API](help/ru/README.md#локальный-api) | [应用](help/zh-CN/README.md#应用) · [本地 API](help/zh-CN/README.md#本地-api) |
| Choose models and members | [Pool](help/en/README.md#3-pool) | [Пул](help/ru/README.md#3-пул) | [连接池](help/zh-CN/README.md#3-连接池) |
| Check a request or its cost | [Usage](help/en/README.md#5-usage) | [Использование](help/ru/README.md#5-использование) | [用量](help/zh-CN/README.md#5-用量) |
| Fix a problem | [Errors](help/en/README.md#8-errors) · [Recovery](help/en/README.md#6-recovery) | [Ошибки](help/ru/README.md#8-ошибки) · [Восстановление](help/ru/README.md#6-восстановление) | [错误](help/zh-CN/README.md#8-错误) · [恢复](help/zh-CN/README.md#6-恢复) |
| See what's changed | [Changelog](releases/CHANGELOG.md) | [Журнал изменений](releases/CHANGELOG.ru.md) | [更新日志（英文）](releases/CHANGELOG.md) |

### Run your own server

**Hosted** is a separate, restricted installation. Installing it does not
open a public paid service.

1. [Choose a VPS installer](../hosted/server/README.md#install-on-a-vps) or
   [set up a local server](../hosted/server/README.md#install-locally).
2. [Manage owner access](../hosted/server/OPERATIONS.md#manage-owner-passkeys),
   [add a source](../hosted/server/SUPPLY.md#add-an-api-source-in-the-admin-panel)
   or [sign in from Desktop](../hosted/server/SUPPLY.md#desktop-sign-in-and-paired-devices).
3. [Check service health](../hosted/server/OPERATIONS.md#runtime-probes),
   [back up](../hosted/server/OPERATIONS.md#back-up-the-installation) and
   [update or roll back](../hosted/server/README.md#update-or-roll-back).

To follow a request from hold to charge, see [Usage](../hosted/web/README.md#live-usage-and-charges)
or [Использование](../hosted/web/README.ru.md#обновление-запросов-и-списания).

### Develop Relay

| Task | Start here |
| --- | --- |
| Decide what to do next | [Roadmap index](roadmaps/README.md) · [Desktop priorities](roadmaps/DESKTOP.md#delivery-focus) · [Hosted priorities](roadmaps/HOSTED.md#engineering-priorities) |
| Find where a change belongs | [Task → code → tests](architecture/README.md#find-the-owning-code) · [Shared code and boundaries](architecture/README.md#how-the-pieces-fit) |
| Trace a request | [Desktop](architecture/README.md#desktop-request) · [Hosted](architecture/README.md#hosted-text-request) · [Troubleshooting](architecture/README.md#trace-a-symptom) |
| Understand Desktop | [Current contracts](architecture/CORE_AND_DESKTOP.md#contract-map) · [Qualify one route](roadmaps/DESKTOP.md#qualify-one-route) |
| Work on a provider | [Add a connector](architecture/README.md#add-a-provider-or-sign-in-method) · [Protocol contracts](../.agents/skills/relay-protocol-adapters/references/contracts.md) · [OpenAI migrations](../.agents/skills/relay-protocol-adapters/references/contracts.md#openai-model-migrations) · [Excel / Basis Points](architecture/BASIS_POINTS.md) |
| Update model metadata | [Catalog policy and export](../crates/relay-core/catalog/README.md) |
| Build and test | [Set up](CONTRIBUTING.md#development-setup) · [Choose checks](CONTRIBUTING.md#verification) · [Contribute](CONTRIBUTING.md#change-and-release-flow) |
| Edit the guides or prepare a release | [Documentation policy](CONTRIBUTING.md#documentation-policy) · [Release notes](CONTRIBUTING.md#changelog-and-release-notes) |
| Work with an agent | [Repository instructions](../AGENTS.md) · [Agent guidance](CONTRIBUTING.md#agent-guidance) |

### Hosted: implementation and target service

- **Available now:** [installation](../hosted/server/README.md),
  [operations](../hosted/server/OPERATIONS.md), [supply](../hosted/server/SUPPLY.md),
  [execution and accounting](../hosted/server/EXECUTION.md),
  [verification](../hosted/server/VERIFICATION.md) and the
  [web app](../hosted/web/README.md) ([на русском](../hosted/web/README.ru.md)).
- **Current interfaces:** [management API](../hosted/server/openapi.yaml)
  and [customer inference API](../hosted/server/inference.openapi.yaml).

| When changing Hosted | Where the contract lives |
| --- | --- |
| Who uses the website and why | [Product scope and constraints](../hosted/web/PRODUCT.md) |
| Current request and billing behavior | [Ingress](architecture/HOSTED_INGRESS.md) · [Output limits](../hosted/server/EXECUTION.md#http-output-limits) · [Reservations](../hosted/server/EXECUTION.md#text-reservations-and-balance-errors) · [Customer reports](../hosted/server/EXECUTION.md#customer-reports) · [Owner Usage](../hosted/server/OPERATIONS.md#owner-usage) |
| Target service boundaries and data meanings | [Service](architecture/HOSTED_TARGET.md) · [Accounting](architecture/HOSTED_ACCOUNTING_TARGET.md) · [Deployment](architecture/HOSTED_DEPLOYMENT_TARGET.md) · [Implementation contracts](architecture/HOSTED_CONTRACTS_TARGET.md) |
| Target screen behavior, including failure and recovery | [Screens and interactions](architecture/HOSTED_WEB_TARGET.md#screen-inventory) |
| How a control looks and adapts | [Design system](../hosted/web/DESIGN.md#overview) |
| What to build or verify before release | [Priorities](roadmaps/HOSTED.md#engineering-priorities) · [Release blockers](roadmaps/HOSTED.md#remaining-release-work) |

[Report a vulnerability privately](../.github/SECURITY.md) ·
[License](../LICENSE) · [Contributor agreement](CONTRIBUTOR_LICENSE_AGREEMENT.md)

## Repository tree

Start in the product that handles the action. If both products need the
same rule, look in [Relay Core](../crates/relay-core/src/lib.rs) first.
For a shared control, look in [shared/frontend](../shared/frontend).
This tree shows the main entry points, not build outputs or every file.

```text
zenith-relay/
├── desktop/                            Local application
│   ├── frontend/src/features/relay/    Pages, shell, UI state, typed IPC
│   └── src-tauri/src/
│       ├── desktop.rs                  Native application and command registration
│       ├── launcher/                   Client launch and Hosted device access
│       └── local_pool/                 Commands, accounts, profiles, runtime and storage
├── hosted/                             Separate server installation
│   ├── web/src/                        Public pages, customer and owner workspaces
│   ├── server/
│   │   ├── src/                        http.rs for management, inference.rs for /v1
│   │   ├── migrations/                 Append-only PostgreSQL changes
│   │   └── tests/                      Server scenarios, including request_selection/
│   ├── worker/src/                     Auxiliary worker binary and shared link protocol
│   └── deploy/                         Installers, edge templates and updates
├── crates/
│   ├── relay-core/
│   │   ├── src/                        Shared Rust policies, execution and protocols
│   │   ├── catalog/                    Model metadata, ordering and export schemas
│   │   └── tests/                      Account, gateway and scheduler scenarios
│   ├── relay-hosted-device/            Scoped Desktop access to Hosted
│   ├── relay-vault-envelope/           Protected storage format, not a shared vault
│   ├── relay-webview2/                 Windows webview integration
│   ├── relay-windows-launch/           Windows application notifications
│   └── relay-windows-power/            Windows power notifications
├── shared/frontend/                    Reusable UI, styles and shared test scenarios
├── scripts/                            Development tooling
│   ├── setup/ · dev/                   Prerequisites and local process management
│   ├── check/ · check/ci/              Local verification and required CI groups
│   ├── build/ · release/               Compiler wrappers, packages and release notes
│   └── diagnostics/ · maintenance/ · lib/  Opt-in probes, cleanup and shared helpers
└── docs/
    ├── architecture/                   Code map, current contracts and named targets
    ├── roadmaps/                       Open Desktop and Hosted work and acceptance
    ├── project/, hosted/               Links for old bookmarks only
    ├── help/                           Bundled guides by language
    ├── releases/                       Changelogs by language
    └── screenshots/                    Product images and tour
```

At the root: [commands](../package.json), [Rust toolchain](../rust-toolchain.toml),
[repository instructions](../AGENTS.md), [task guidance](../.agents/skills)
and [CI](../.github/workflows).
Desktop and Hosted build independently. Build a matching Hosted server
and site with the [server guide](../hosted/server/README.md#build-a-deployment-bundle).

## Local artifacts and private data

| Local paths | Treatment |
| --- | --- |
| `desktop/src-tauri/target/`, `crates/relay-core/target/`, `hosted/server/target/` | Rust build outputs. Full cleanup also removes the locally built executables. |
| `hosted/worker/target/` | Standalone worker build outputs, outside the cleanup list. |
| `desktop/frontend/node_modules/`, `hosted/web/node_modules/` | Installed frontend dependencies. |
| `desktop/frontend/.build/`, `desktop/frontend/dist/`, `hosted/web/dist/` | Frontend build outputs. |
| Test reports and browser captures | Generated verification artifacts. |
| `.build/desktop/`, `.build/rust/msbuild-temp/` | Desktop build diagnostics and Rust/Windows temporary files; included in full cleanup. |
| `.build/output/` | Local exports and saved outputs; preserved by cleanup. |
| Other root `.build/` contents | Local build worktrees and tool caches; preserved by cleanup. |
| `.dev-data/` | Private local data. `dev/` contains the development session and isolated Hosted installations. Never publish or clean it as build output. |

Use the [documented cleanup command](CONTRIBUTING.md#build-artifacts) to remove
build outputs while preserving profiles, credentials, installed applications, and
committed screenshots and the [README tour](CONTRIBUTING.md#readme-tour).

## Check documentation

From the repository root:

```powershell
bun run --cwd desktop/frontend check:docs
```

The offline check validates required files, local links, heading anchors and
filename case. This index must link to the architecture map, the
[roadmap index](roadmaps/README.md) and the [server guide](../hosted/server/README.md).
The map must link to every top-level architecture and roadmap document.
The roadmap index and server guide must each link to all chapters beside them.
For the six original paths in `docs/project/` and `docs/hosted/`, the check
validates the bookmark count and each heading's link to its current section.
It rejects links back to these maps. Link directly to the current chapters.
For [Hosted design](../hosted/web/DESIGN.md#overview), it also checks that
each surface brief is linked and the [examples](../hosted/web/.impeccable/design.json)
refer to declared components, typography and matching colors.
The check does not verify external URLs or application behavior.
For bundled Help, also run the [rendering and size checks](CONTRIBUTING.md#focused-checks).
