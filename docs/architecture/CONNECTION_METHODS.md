# What a connection can do

Start with the **credential**, not the model name. A login method, a protected
grant, a model observation, membership and a customer offer are different
things. The tables below describe the current Core registry, **not** available
subscriptions, tested installations or permission to serve customers. See
[subscription use](SUBSCRIPTION_USE.md) for what Relay imitates and which
provider risks remain.
The [inventory tests](../../crates/relay-core/src/providers/connectors/inventory_tests.rs)
compare them with the registered adapters and key endpoints without credentials.

## Sign-in registry

“Private” means the **primary** flow has an implementation allowed by the
[private-client policy](../../crates/relay-core/src/providers/connectors/attempt.rs).
It does not mean a given host can start it. Device and headless flows cannot
use that channel, including the alternate Codex device flow. Desktop can
start them separately without promising a private browser. The configured
application selects the Devin flow.

| Connector ID | Inventory | Flows in preference order | Private |
| --- | --- | --- | --- |
| `openai.codex` | Account | PKCE, Device | Yes |
| `openai.siwc` | Account | Dynamic PKCE | Yes |
| `openai.excel_bps` | Account | PKCE | Yes |
| `github.device` | Personal | Device | No |
| `openrouter.headless_pkce` | Metered source | Headless PKCE | No |
| `huggingface.device` | Metered source | Device | No |
| `google.vertex` | Metered source | Service account | Yes |
| `anthropic.claude_pkce` | Partner source | PKCE | No |
| `google.antigravity_pkce` | Partner source | PKCE | No |
| `google.ultra_pkce` | Partner source | PKCE | No |
| `github.copilot_device` | Partner source | Device | No |
| `moonshot.kimi_com_device` | Partner source | Device | No |
| `moonshot.kimi_ai_device` | Partner source | Device | No |
| `xai.grok_build_device` | Partner source | Device | No |
| `meta.muse_code_device` | Partner source | Device | No |
| `cognition.devin_pkce` | Partner source | PKCE, Headless PKCE | No |

## Named static keys

These are the unions of native wires by [key connector](../../crates/relay-core/src/providers/keys.rs),
not promises about every URL or model. Check the exact endpoint, region,
billing class and model. A compatible custom URL does not infer a plan. Vertex
uses a service account, not a static key.

| Connector | Billing | Native wires |
| --- | --- | --- |
| `openai` | Metered | responses, chat_completions |
| `anthropic` | Metered | messages |
| `gemini` | Metered | gemini, gemini_interactions |
| `xai` | Metered | responses, chat_completions |
| `meta` | Metered | responses, chat_completions, messages |
| `moonshot` | Metered | responses, chat_completions, messages |
| `minimax` | Metered | responses, chat_completions, messages |
| `openrouter` | Metered | responses, chat_completions, messages |
| `huggingface` | Metered | responses, chat_completions, messages |
| `kimi_code` | Plan | responses, chat_completions, messages |
| `minimax_plan` | Plan | responses, chat_completions, messages |

## Which evidence to check

| Family | Identity, renewal, quota | Model execution and missing evidence |
| --- | --- | --- |
| Codex | [Account policy](../../crates/relay-core/src/providers/chatgpt/connector.rs) checks binding, plan and grant. OAuth renewal needs a refresh token. The local agent identity is not a Hosted grant. Quota is a shared estimate. | Responses binding. Only Desktop Codex OAuth can attach a native profile. Independently check active model and operation; never infer image availability from text access. |
| SIWC | Its own client registration and issuer. No direct quota reader. A linked observation is evidence from a different authorized reader. | Responses binding. A missing observation is not a zero balance or permission to change the selected method. |
| Excel/BPS | Separately bound OAuth grant; shared limit reader. | Responses binding with the [BPS executor](BASIS_POINTS.md); standard tier only. A linked card is not another physical slot. |
| Personal GitHub | [Personal inventory](CONNECTION_LIFECYCLE.md#personal-github-and-copilot-inventory), revision-bound renewal and optional runtime readings. | Not a pool adapter. A Copilot reading cannot authorize a model request or activate the partner connector. |
| OpenRouter / Hugging Face / Vertex | [Metered grant rules](CONNECTION_LIFECYCLE.md#api-keys-and-metered-grants). OpenRouter issues a key. Hugging Face requires reauthorization at expiry; an optional profile is not an allowance. Vertex renews a project-bound service credential. | Use the exact metered source route. Vertex binds Gemini. A credential exchange is not route verification. |
| Static key | Replace or revoke explicitly, no OAuth renewal. Neither a key prefix nor a provider rate header proves a subscription. The two [plan keys](../../hosted/server/SUPPLY.md#subscription-keys) have distinct optional usage readers. | Use the endpoint matrix above plus independent catalog and route evidence. Plan and metered grants at one URL are not interchangeable. |
| Partner source | [Grant policy](../../crates/relay-core/src/providers/partner/contract.rs) declares refresh support, capacity scope and discovery. The [saved grant](../../crates/relay-core/src/providers/partner/credential.rs) determines actual renewability. No quota reader means unknown, not unlimited. Antigravity's `provider_counter` reads Cloud Code model quota and best-effort 5-hour/weekly buckets; missing evidence stays unknown. | [Provider-specific login and wire table](../../hosted/server/SUPPLY.md#partner-oauth-switches). A sign-in-only registration has no executable routes. Hosted requires one approved endpoint; no automatic conversion or publication. |

### Hosted client and supplier protocols

| Published HTTP contract | Approved supplier | Qualification and continuation |
| --- | --- | --- |
| Native | Same wire on the exact approved endpoint | Existing route-specific checks. No capabilities inherited from another wire. |
| Responses | Claude OAuth → Messages, direct included grant only | Independent JSON and SSE probes on the converted inventory item. Optional `function_tools` and `tool_choice` in one profile. Full-history tool replay is worker-local, bound to the settled owner and grant. No parallel controls, reasoning, remote state or cache guarantee. |
| Chat Completions | Claude OAuth → Messages, direct included grant only | Separate Chat JSON and SSE evidence, including nested `function_tools` and optional `tool_choice`. Full-history tool replay cannot borrow Responses state. Usage chunks are opt-in; billing uses native counters even when omitted. No strict, parallel or reasoning controls. |
| Responses | Antigravity → Gemini Generate Content, direct included grant and bound project | Separate JSON and SSE probes. Optional `function_tools` and `tool_choice`. Replay restores the original signed Gemini call on the settled owner only. No native Gemini continuation token or explicit cache handle. |
| Chat Completions | Antigravity → Gemini Generate Content, direct included grant and bound project | Separate Chat evidence for JSON, SSE, functions and choice. Same owner-bound full-history replay. `finishReason` alone does not complete the stream; validate trailing usage and EOF before `[DONE]`. |
| Messages | Antigravity → Gemini Generate Content | Independent JSON/SSE evidence. Full `tool_use`/`tool_result` history, no native threads, prewarm, cache controls or stop sequences. |
| Gemini Generate Content | Claude OAuth → Messages | Text or qualified functions with `parametersJsonSchema`. Match call ID and name, replay on the original owner. No native Gemini cache, thought signatures or continuation token. |
| Messages, Chat Completions, Gemini Generate Content | Kimi.ai Device → Responses | Qualify each pair separately. Full-history replay with `store:false`, never a remote Responses reference. Meter the original Responses events, including a failed terminal. |
| Responses, Messages, Gemini Generate Content | Kimi.ai Device → Chat Completions | Qualify each pair separately. One choice; stream requires the supplier usage chunk for full accounting. Missing counters are not zero. A static plan key at the same URL does not qualify. |
| Responses, Chat Completions, Messages, Gemini Generate Content | Google Ultra → Interactions | Independent JSON and SSE probes per pair on the per-user quota endpoint. `store:false`, full-history tool replay; retain signed native steps on the original owner, never as client input. Count reported thought tokens in output once. |
| Interactions | Claude → Messages, Antigravity → Generate Content, Kimi.ai → Responses or Chat Completions | Separate evidence for each pair and tool profile. Full steps with matching call IDs. No storage reference: a bounded in-memory transcript fingerprint selects the settled native tool blocks, not an interaction ID. |
| Native Interactions | Google Ultra → per-user quota | `relay_interaction_profiles` separates `store:true` (owner-bound ID, ordered tool results or checkpoint; PostgreSQL, five minutes) from `store:false` (full transcript and worker-local signed steps). Both require independent tool and stream evidence. |
| Native Messages | Direct Claude key or OAuth grant | `relay_http_features` for JSON, `relay_http_stream_features` for SSE. Each profile needs its own function calls, signed or redacted thinking, image and schema results when requested. Explicit parallel mode requires two distinct calls in one turn. |

For the converted Hosted rows, `client_reference` is the full transcript,
`upstream_state` is `not_used`, `history_delivery` is full input with local
replay for tool results, and `cache_evidence` is `reported_usage_only`.
The worker restores supplier reasoning only on the matching tool turn;
neither signed blocks nor a public thinking summary are part of the converted
response contract.

The [qualifier](../../hosted/server/EXECUTION.md#native-text-streaming) checks
streaming separately. Admission fixes the customer tariff and operation
before dispatch; the original supplier terminal and usage determine settlement,
not translated events. Synthetic acceptance does not authorize a live listing.

## Partner grant policy

The [contract tests](../../crates/relay-core/src/providers/partner/tests/contract.rs)
compare both audiences with this table. **Refresh** describes the adapter,
not a promise that a particular grant has a usable refresh token or parent
authorization. Older Copilot and Muse slots without a parent require a new
sign-in to enable renewal. **None**
means there is no adapter reading; it does not mean zero or unlimited.
The arrow shows how enabling verified account lookup changes the capacity
key. A different proxy, device or endpoint alone never adds capacity.
See the [binding rules](CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth).

| Provider | Capacity | Refresh | Quota reader | Discovery | Transport |
| --- | --- | --- | --- | --- | --- |
| `claude` | principal | Yes | None | models | native_http |
| `antigravity` | principal | Yes | provider_counter | provider_rpc | cloud_code |
| `google_ultra` | principal | Yes | provider_counter | models | interactions_per_user_quota |
| `copilot` | principal | Yes | None | models | native_http |
| `kimi_com` | issuer → principal | Yes | subscription_usage | models | native_http |
| `kimi_ai` | issuer → principal | Yes | subscription_usage | models | native_http |
| `grok_build` | issuer → principal | Yes | None | models | native_http |
| `muse_code` | issuer | Yes | None | models | native_http |
| `devin` | principal | No | provider_counter | provider_rpc | connect_rpc |

For the native protocol, continuation and cache behavior of each grant,
use the [partner transport matrix](CONNECTION_LIFECYCLE.md#partner-transport-matrix).
Check the actual model, exchange and final usage before claiming support.
Hosted must qualify its own tools and continuations. A cache key never
authorizes replay. Cloud Code and Connect RPC are not generic Gemini or Chat
Completions endpoints.

## Quota and execution

Read the two [rotation trace](../../crates/relay-core/src/scheduler/rotation/decision.rs)
axes independently. `verified_available`, `verified_exhausted`, `unknown` and
`stale` describe the applicable provider reading. `ready`, `rate_limited`,
`unavailable` and `authorization_required` describe admission now. A 429 can
start cooldown without erasing a positive reading or proving exhaustion.
Changing accounts for the same request still requires proof of non-execution
and no client output.

| Source | What counts | Admission |
| --- | --- | --- |
| Antigravity | Cloud Code counter for the exact model, including reported rolling and weekly buckets | A current zero blocks the matching model, not unrelated models. |
| Google Ultra | Per-user included counter | A current zero applies to the whole subscription. |
| Kimi regional grants | Included subscription usage | Apply account windows, not wallet credit. |
| Devin | [GetUserStatus](../../crates/relay-core/src/providers/partner/rpc/seat.rs) daily and weekly percentages, matched to the saved user and optional organization | A reported zero guards the shared seat, not paid fallback. An omitted percentage is unknown, even with a reset or a plan. |
| Claude | [Response headers](../../crates/relay-core/src/quota/response.rs) can report 5-hour and 7-day utilization, status and reset | Diagnostic only. Neither a rounded percentage nor a window rejection establishes the subscription balance. |
| Copilot, Grok Build, Muse | No verified remaining counter here | `unknown` even after login, discovery or a successful send. |
| Native accounts and linked readings | Applicable native windows or a verified, current linked observation | Preserve missing windows as unknown. A link does not transfer execution permission. |

Unknown is neither zero nor unlimited. Automatic can still select a qualified,
ready included route within its [load limits](../../hosted/server/SUPPLY.md#partner-renewal-and-dispatch-limits).
It cannot infer permission for a paid fallback. A retained zero blocks
until reset or, without a reset, until the original observation expires.
Neither a partial read nor a restart renews this guard. Provider observations do not
increase Relay capacity or fund a customer balance; the customer still needs
access and a successful hold for the qualified route.

Desktop schedules partner balance reads from the same Core registry as the
grant policy. Devin's unary RPC follows CLIProxyAPI `v8.1.32` (`bdfbde6`),
`internal/auth/devin/user_status.go`. Relay checks field presence, identity
and reset bounds, and exposes only a closed tier and plan dates, not the
provider profile. Reading status does not renew the session.

## From registration to execution

1. [Core](../../crates/relay-core/src/providers/connectors.rs) checks the typed
   adapter, not just a string ID. Account, source and personal attempts share
   purpose, state and expiry checks. Pin revisions before starting an exchange.
   Never retry an exchange whose effect on the grant is unknown.
2. [Desktop](../../desktop/src-tauri/src/local_pool/commands/connections.rs)
   reports setup separately from private-window support. [Hosted](../../hosted/server/src/auth/connections.rs)
   also checks the owner's policy, intake and configured issuers. In strict
   mode every external login needs an operation approved by a trusted Desktop.
   Check the backend again at submission. A local test does not change a switch.
3. Verify identity, issuer, workspace and grant ownership before replacing a
   credential. Preserve the host's protected checkpoint and recheck the current
   generation on recovery. Do not equate saving with admission.
4. Qualify one model, operation, wire pair, transport and feature set in one
   environment. Test tools, history, cancellation, terminal usage, cache
   accounting and failure after send. Unknown usage is not a zero charge.
   Use the [Desktop route steps](../roadmaps/DESKTOP.md#qualify-one-route) or
   [Hosted route steps](../roadmaps/HOSTED.md#qualify-one-additional-route).
   An unverified combination stays outside the offered routes.

## Where to verify a refusal

| Missing condition | Negative check | What must not happen |
| --- | --- | --- |
| Enabled account or correctly bound reader | [Desktop grant checks](../../desktop/src-tauri/src/local_pool/accounts/quota_refresh/tests/siwc_permissions/access.rs) and [Hosted account switches](../../hosted/server/src/auth/local_accounts/pool/tests/access.rs) | A saved login or linked quota reader cannot override a disabled method. |
| Matching source or current grant | [Desktop source checks](../../desktop/src-tauri/src/local_pool/commands/connections/tests.rs) and [Hosted grant recovery](../../hosted/server/src/vault/grants/tests/partner_cases.rs) | A named plan does not confer membership. Restart must not reuse an uncertain grant exchange or override operator policy. |
| Partner permission for this host | [Registration tests](../../crates/relay-core/src/providers/partner/tests/contract.rs) and [dispatch tests](../../crates/relay-core/src/providers/keys/dispatch.rs) | Off, sign-in-only and opposite-host registrations do not expose executable routes. Unsupported operations must not claim a send. |
| Exact operation, price, model and transport | [Hosted execution boundary](../../crates/relay-core/tests/hosted_execution_boundary.rs) | No send on a refused operation, no direct bypass of a failed assigned proxy, no retry after an ambiguous send. |

## Live acceptance

The [protocol fixtures](../CONTRIBUTING.md#protocol-compatibility-matrix) and
[Hosted settlement tests](../../hosted/server/VERIFICATION.md#verify) use synthetic
replies. **No route in these tables is live-qualified by those tests.** Keep
separate results for Desktop and Hosted with PostgreSQL. For each authorized
test, record the date, provider and plan, model, client and supplier protocols,
transport, claimed features and result. Omit credentials, account identifiers
and request or response bodies.

Check clean login, renewal or required reauthentication, revocation, actual
catalog, JSON and first streamed text before completion. Exercise each
advertised tool mode and the next turn, quota or missing readings, cooldown,
ambiguous failures and restart. Verify the actual usage and charge once in
Hosted. An untested feature stays unqualified. Before a paid listing, also
confirm [permission for that source](SUBSCRIPTION_USE.md) independently of
the technical checks.
