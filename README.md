<div align="center">
  <img src="desktop/src-tauri/icons/zenith-relay.svg" width="72" alt="">
  <h1>Zenith Relay</h1>
  <p>
    <strong>Your AI accounts, one local API.</strong><br>
    Use ChatGPT, Claude Desktop, OpenCode, or your own API client.
  </p>
  <p>
    <a href="https://github.com/F0RLE/zenith-relay/releases/latest"><img src="docs/screenshots/download.svg" width="288" alt="Download for Windows, macOS and Linux"></a>
  </p>
  <p>
    <a href="docs/help/en/README.md#quick-start">Quick start</a>
    &nbsp;·&nbsp; <a href="docs/help/ru/README.md#быстрый-старт">Быстрый старт</a>
    &nbsp;·&nbsp; <a href="docs/help/zh-CN/README.md#快速开始">快速开始</a>
  </p>
</div>

![Zenith Relay Desktop tour: daily and weekly traffic, account quotas, model rules, the app picker and incoming requests.](docs/screenshots/relay-tour.gif)

[Connect your app to a pool](docs/help/en/README.md#connect-an-application-through-the-pool)
of accounts or API sources. Relay picks an available connection for each request.
Open **Usage** to check the route, response time and token count.
API equivalents are estimates, not charges.

Subscription connections use your existing app plan through OAuth and
official-client-shaped requests. That consumes the plan's quota; provider
terms and account restrictions remain separate from a successful login. See
[subscription use](docs/architecture/SUBSCRIPTION_USE.md).

**macOS:** The app is ad-hoc signed and not notarized. First launch:
[English](docs/help/en/README.md#install-on-macos) · [Русский](docs/help/ru/README.md#установка-на-macos).

---

[Documentation](docs/README.md) · [Roadmaps](docs/roadmaps/README.md) · [Architecture and code map](docs/architecture/README.md) ·
[Self-hosting](hosted/server/README.md#install-on-a-vps) ·
[Changelog](docs/releases/CHANGELOG.md) · [Contributing](docs/CONTRIBUTING.md) ·
[Security](.github/SECURITY.md) · [AGPL-3.0-only](LICENSE)
