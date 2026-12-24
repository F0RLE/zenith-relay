# Subscription use and provider permission

Relay can use consumer subscriptions, not only metered API keys. The user signs
in through the provider's OAuth flow, and Relay sends requests shaped like the
provider's official application. This is client emulation: the provider sees
Relay as its own app, not as a separately registered gateway. Relay stores and
refreshes the user's OAuth grant and sends it from the gateway; the provider
charges that user's plan. Code and tests prove the request shape; they do not
prove that the provider permits this use. By default Relay uses the official
client's pinned public ID and, where the token endpoint requires it, its public
installed-app client secret (or configured overrides); neither is a private
secret and neither proves authorization for Relay.

## What Relay uses

| Connection | Consumer plan | How Relay presents itself | Quota evidence |
| --- | --- | --- | --- |
| ChatGPT / Codex | ChatGPT subscription | Codex client profile: Codex user agent/originator, account/device identity, Chrome TLS and zstd on `chatgpt.com` | Codex quota endpoints/headers; shared estimate |
| SIWC | ChatGPT subscription | Sign in with ChatGPT dynamic client and public Responses transport | No own counter; linked observation only |
| Excel / BPS | ChatGPT subscription | Excel/BPS OAuth grant and executor | Shared limit reader |
| Claude | Claude Code subscription | Claude Code CLI envelope: `claude-cli/...`, `x-app: cli`, Stainless metadata, billing header, system identity, CCH signature, currentDate reminder, beta order, MCP aliases, BoringSSL and header order | None; unknown |
| Antigravity | Google Antigravity plan | Antigravity Hub user agent, Cloud Code scopes/headers, saved device profile, stable session/cascade IDs | Cloud Code provider counter |
| Google AI Ultra | Google AI Ultra plan | Registered Ultra client version, `x-goog-api-client`, DPoP, per-user quota scope, `Api-Revision` | Per-user quota counter |
| GitHub Copilot | Copilot plan | Copilot CLI user agent/headers and saved device profile | None; unknown |
| Kimi | Kimi Code / Kimi plan | `kimi-code-cli`, `x-msh-platform`, `x-msh-device-id` and device headers | Kimi usage counter |
| Grok Build | Grok plan | Grok CLI user agent/headers, saved device profile, CLI chat proxy | None; unknown |
| Muse Code | Meta Muse plan | Muse CLI user agent/headers, stable session/thread IDs | None; unknown |
| Devin | Devin plan | `chisel` chat client metadata, device fingerprint and OS profile | None; unknown |
| Kimi Code / MiniMax Plan keys | Plan key, not OAuth | Static plan key; no client emulation | Kimi usage / MiniMax remains |

The exact headers, versions, device fields and body transformations are owned
by [Core and Desktop](CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth)
and the [partner client envelope](../../crates/relay-core/src/providers/partner/client.rs).
The registry of sign-ins and quota readers is in
[Connection methods](CONNECTION_METHODS.md#partner-grant-policy).

## What is not proved

- A public client ID proves a known application registration, not permission
  for Relay or another gateway to use it.
- An OAuth token proves the user signed in, not that the provider permits a
  third-party client or shared use.
- A successful generation proves technical compatibility for that request, not
  provider approval, stable behavior or an entitlement to every model.
- A quota counter describes the consumer plan's remaining allowance. Relay
  consumes that allowance; it is not a separate metered API balance.
- `extra_usage_disabled` and `subscription_extra_usage_disabled` are legacy
  operator/user declarations that extra provider charges are disabled. They are
  accepted for compatibility but no longer gate inference. They are not a
  provider billing control, and Relay cannot verify the provider's setting.

## Provider permission and Hosted sharing

Relay does not check, enforce or gate provider permission. Adding an account
and using it in a pool, sharing it in Hosted or selling access is technically
allowed by Relay; the operator decides whether to accept the provider's terms
and risk. A working sign-in or a subscription is not evidence of permission to
share capacity, but Relay does not block it on that basis. The Hosted account
bridge still requires its configured capacity approval and no incremental
provider charge; that is an operator setting, not a provider check.

The operator can record the decision outside Relay. At minimum, answer:

- Do the provider's terms allow OAuth use from a third-party gateway or
  unofficial client?
- For Hosted, do they allow one plan's quota to be shared across users?
- Are extra charges disabled at the provider, not only declared in Relay?
- Which public client ID and client version are used, and who owns them?
- What account-restriction or ban risk does the operator accept?
- Who rechecks the decision when the provider changes its client or terms?

| Connection | Personal Desktop | Hosted shared | Relay gate or declaration |
| --- | --- | --- | --- |
| ChatGPT / Codex | User's own login; operator accepts terms/risk | Account bridge; operator accepts shared-use risk | Approved capacity; no incremental charge (operator setting) |
| SIWC | User's own login; operator accepts terms/risk | Account bridge / SIWC; operator accepts shared-use risk | Approved capacity; no incremental charge (operator setting) |
| Excel / BPS | User's own login; operator accepts terms/risk | Account bridge / BPS; operator accepts shared-use risk | Approved capacity; no incremental charge (operator setting) |
| Claude | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Antigravity | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Google AI Ultra | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| GitHub Copilot | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Kimi | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Grok Build | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Muse Code | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Devin | User's own login; operator accepts terms/risk | Partner OAuth grant; operator accepts shared-use risk | Endpoint pins; zero purchase rates (operator settings) |
| Kimi Code / MiniMax Plan | Hosted-only | Static plan key; operator accepts shared-use risk | Enabled by default; exclude with `[network.auth]` |

Partner sign-in uses the subscription by default on Desktop and Hosted; use
explicit `access = "sign_in"` for verification-only. `extra_usage_disabled` is
accepted as a legacy declaration but no longer gates inference.

The Hosted switches are described in the [server guide](../../hosted/server/SUPPLY.md#partner-oauth-switches)
and [subscription keys](../../hosted/server/SUPPLY.md#subscription-keys).
None of these flags verifies the provider's terms; registration, a saved grant
or a green test does not replace the operator's decision.

## Risks to track

- Account restriction or ban under the provider's terms.
- Detection of non-official traffic; revocation or rotation of a public client
  ID; changes to client version, headers, endpoints or request shape.
- Consumer-plan quota, fair-use and rate limits; shared quota in Hosted.
- Hosted concentrates many users behind one server, client ID and egress;
  provider rate limits or detection may treat it differently from Desktop.
- Extra provider charges if the provider still bills overage despite the
  declaration.
- A provider may allow personal use but not pooled or resold use.

Relay does not check provider terms, detect account restrictions or manage
provider billing. Live provider checks and the operator's acceptance remain
separate from local tests.
