# Hosted funding, inference and reporting

[Installation](README.md#choose-an-installation) · [Operator shortcuts](README.md#operator-shortcuts) · [Architecture](../../docs/architecture/README.md#hosted-text-request)

Use the [restricted installation](README.md), [customer access](OPERATIONS.md#customer-access) and [source setup](SUPPLY.md) guides first. Check the [inference contract](inference.openapi.yaml) and [measurement procedures](VERIFICATION.md#measuring-hosted-requests) separately.

| Task | Start here |
| --- | --- |
| Fund a request | [Wallet credits](#wallet-credits) · [First text request](#first-funded-text-request) · [Images](#funded-image-generation) · [Refunds](#voluntary-refunds) |
| Explain a limit or refusal | [HTTP output limits](#http-output-limits) · [Reservations and balance errors](#text-reservations-and-balance-errors) · [Automatic admission and manual ceilings](#automatic-admission-and-manual-ceilings) |
| Check a protocol | [Text history](#text-history-and-request-features) · [Streaming](#native-text-streaming) · [Responses WebSocket](#responses-websocket) · [Ultra](#native-ultra-interactions) · [Gemini continuation](#gemini-text-continuation) and [cache](#gemini-cached-contents) |
| Follow a charge | [Customer reports](#customer-reports) · [Owner Usage](OPERATIONS.md#owner-usage) · [Owner economics](#owner-economics) · [Reporting storage](#reporting-storage) · [Closed ledger snapshots](#closed-ledger-snapshots) |
| Connect a worker | [Configuration and HTTP](#configuration-and-http) · [Direct HTTPS outbound approval](#direct-https-outbound-approval) |
| Check public data | [Model prices](#public-model-prices) · [Model status](#public-model-status) · [Landing activity](#landing-activity) |

## Funding and request execution

### Wallet credits

A local qualification checkout lets named testers review a
USD top-up, confirm it once and recover the same payment from **Balance**. The
server saves the amount, fee and quote before a separate worker can claim the
invoice. A lost merchant reply is resolved by lookup; a browser return never
changes a wallet.

**Continue payment** in Balance opens the original invoice
after a fresh lookup by the same merchant. An accepted quote need not still be
valid. A paid, closed, expired or unverified invoice gives no checkout link.
Reopening takes no invoice slot and creates no payment or wallet posting.

In **Admin → Payment methods** (`/admin/payment-methods`), an HTTPS installation
can save the minimum top-up, suggested amounts, custom entry and open-invoice
limit before connecting a merchant. Reload the page to see the saved draft.
This does not publish a method, issue an invoice or credit a customer.

In the local sandbox, choose from profiles installed by the private payment worker.
A new installation has none. Add a merchant connection, select and order its
methods, and choose who pays the fee from the adapter's supported options.
Set the USD minimum, quick amounts, custom entry and open-invoice limit.
**Save draft → Check draft → Publish** is explicit; the check applies to the
saved revision for ten minutes. Methods with no eligible amounts stay in the
draft but are omitted from checkout. Publication and disabling require
[owner confirmation](OPERATIONS.md#owner-confirmation). Changing an accepted term
retires the old method ID for new confirmations; accepted invoices retain their
amounts and binding. Reordering unchanged methods or changing the open-invoice
limit keeps their existing quotes.

A personal workspace starts with an empty USD wallet. The private payment
worker accepts a paid invoice only through its configured verifier. The
accepted invoice fixes the wallet and credit; the event must match its merchant
binding, reference, payable amount and currency. Posting, balance update and
receipt commit together. Redeliveries return the original receipt, including
after a restart. A mismatched or unverified event never credits another wallet.

Reapply [runtime](runtime-grants.sql) and [payment worker](payment-grants.sql)
grants after upgrading. A local sandbox worker registers the methods for its
provisioned merchant binding using [`register_sandbox_profile`](src/payments/registry.rs).
For supported handoffs, implement `checkout_origin` and `reopen` and poll
[`resume_next`](src/payments/checkout.rs) independently of invoice creation.
Return a link only for the original invoice under its accepted terms. The
worker checks the exact HTTPS origin; the web process cannot reach the merchant
or reconcile a credit. The handoff expires after six seconds in an unlogged
exchange, is consumed on read, and never enters history. Exclude data in
`relay_hosted.checkout_resume_checks` from logical backups and omit SQL
parameter logging for payment queries. The signed sandbox adapter exists only
in tests.

#### Voluntary refunds

In **Balance → Payment history**, a tester can request part or all of a
credited sandbox top-up in whole USD cents, excluding the processing fee.
Each payment has at most one open request. The request does not affect the wallet.
In **Admin → Payment methods → Refunds** (`/admin/payments`), approve or decline the
case with [owner confirmation](OPERATIONS.md#owner-confirmation). Approval reserves the amount only
if both the payment's remaining refundable credit and the wallet cover it.
Balances separate inference and refund reserves.

The [private refund adapter](src/payments/refunds.rs) submits a claimed refund
using its durable ID and the original invoice and merchant binding, even if
the payment method has since been disabled. After a lost reply or restart,
page `pending_lookups` and reconcile the same ID rather than submitting again.
Verified success consumes the reserve and posts a refund receipt; a verified
final refusal releases it. An unconfirmed result keeps the reserve, including
in maintenance. The browser cannot call the merchant or post the outcome.
Real merchants, non-USD settlement, fee refunds and disputes require qualification.

### First funded text request

The [text worker](inference.openapi.yaml) serves the owner-published models for
the current scope. Nothing is seeded. The web process cannot read the API
vault or invoke paid providers. For [account supply](SUPPLY.md#server-account-supply),
it executes only signed, single-use customer dispatches through the private link.

Text HTTP bodies (including Gemini cache writes) and WebSocket creates allow
up to 4 MiB of UTF-8 JSON, before and after normalization. Oversize HTTP
requests return `413 relay_request_too_large` before a hold. The active key's
`GET /v1/models` lists each published `max_input_bytes` and `max_output_tokens`.
These limits are independent of the model ID length and the provider's context
window. Existing offers retain their reviewed limits.
Each model also carries its current customer `context_tariff`, including flat
prices. Rates are decimal USD per million tokens. For an input above a published
threshold, apply only the highest exceeded band's overrides to the base rates.
Reading the catalog does not lock the price for a future request.

`supported_endpoint_types`, `formats` and `relay_http_features` describe the
published route, not the entire model family. `service_tiers: []` means Standard
only. For account-backed `POST /v1/responses` (JSON or SSE), use only the
extensions present on that exact key and model:

- `images`: up to four `input_image` parts in user messages, with inline
  `data:image/…;base64,…` PNG, JPEG or WebP data, at most 4096 × 4096 each.
  The input bound counts at least 64 KiB per encoded image. This pads the
  reservation, not the actual token usage. Remote URLs and file IDs are rejected.
- `function_tools`: client functions and `parallel_tool_calls`. Send the full
  history including each `function_call` and exactly one subsequent
  `function_call_output` with its `call_id`. Non-auto choices need `tool_choice`.
- `reasoning`: `reasoning.effort` and `include: ["reasoning.encrypted_content"]`.
  Keep encrypted reasoning items unchanged in the next turn's input.

These extensions do not enable cache writes, prewarm, input counting or
WebSocket features. Missing or stale reference data leaves text available;
a plain API supplier is not a fallback for an extended account request.

For **Responses**, **Chat Completions**, **Messages**, **Gemini Generate
Content** and **Interactions**, qualify each non-native pair separately
against the included grant. Claude OAuth executes Messages, Antigravity
executes Gemini through Cloud Code, Google Ultra executes Interactions
on per-user quota and Kimi.ai Device executes Responses or Chat Completions. The catalog
names the client protocol. The physical endpoint, pin, minute window and
reported usage remain the supplier's. Native inventory never implies translation.
`function_tools` and `tool_choice` need evidence for the exact pair. Strict
schemas, parallel tool controls, reasoning, images, explicit cache options,
input counting and WebSocket state do not carry over. Converted Chat also
excludes participant names and `include_obfuscation`. Converted Messages
does not support threads, prewarm or stop sequences. Converted Gemini
uses `functionDeclarations` with `parametersJsonSchema`, explicit call IDs
and matching `functionResponse` names. No thinking config or stop sequences.

For tool results send the complete transcript in order, with the original
calls and IDs. In Chat, send `assistant.tool_calls` followed by one `tool`
message per `tool_call_id`. The same worker must still have the settled turn
for that client protocol, workspace, key, authority, model, source, grant revision and
endpoint (at most five minutes; eviction can be earlier). Send the same
explicit `X-Session-Id` or `Thread-Id` from the first turn. Admission binds a
key-scoped fingerprint, not the raw header, including on converted Cloud
Code requests. A missing or
mismatched binding on a converted route returns `409
response_continuation_unavailable` without sending a generation. This is
local replay, not provider storage or a guarantee of a cache hit. The
original Gemini tool signature stays with that grant; a converted turn
cannot use a provider `continuationToken` or a native Gemini cache handle.
For converted Interactions send `store:false` and replay each `function_call` followed
by its `function_result` with the same `call_id`. On subsequent questions include
the completed answers as well. The worker retains the transcript fingerprint and
native tool blocks in memory, not a reusable interaction ID or a copy of the
client's full input.
On converted routes, JSON and SSE expose the text and calls, not supplier
reasoning. The next matching tool turn restores Claude signed and redacted
blocks, Kimi.ai Responses reasoning items or Chat `reasoning_content` in
the original order. This does not enable reasoning controls. A normal stop
with only private reasoning is not a successful text reply.

For direct Claude `POST /v1/messages`, read `relay_http_features` for JSON
and `relay_http_stream_features` for SSE. Each lists one verified combination,
never a union of suppliers or transports. `function_tools` allows client-defined
tools, `tool_choice` enables explicit selection, `parallel_tool_calls` is needed
to explicitly set `tool_choice.disable_parallel_tool_use:false`,
`reasoning` covers thinking and effort, and `structured_output` is required
for JSON schema output and strict tools. `images` accepts up to four base64
PNG, JPEG or WebP images in user or tool-result blocks, each up to 4096 × 4096.
Both generation and counting reserve at least 64 KiB per encoded image against
the input bound. That padding is not a billable token count. Return exactly one `tool_result`
per `tool_use` at the start of the next user message; preserve signed and
redacted thinking blocks in order. Relay does not run tools. A forced call
cannot be combined with enabled or adaptive thinking. A single eligible
source must cover the whole request, including on a retry.

1. [Save a synthetic source](SUPPLY.md#private-connection-storage) and approve a tester scope in
   `/admin`. Create separate `CONNECT`-only qualifier and inference logins.
   As the migrator, apply [qualification-grants.sql](qualification-grants.sql)
   with `psql -v ON_ERROR_STOP=1 -v qualification_role=relay_qualifier -f hosted/server/qualification-grants.sql`
   and [inference-grants.sql](inference-grants.sql) with
   `psql -v ON_ERROR_STOP=1 -v inference_role=relay_inference -f hosted/server/inference-grants.sql`.
   Select each command's own credential using `ZENITH_RELAY_HOSTED_DATABASE_URL_FILE`;
   both workers also need `ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE` and the vault key file.
2. With the qualifier login, run `zenith-relay-hosted qualify-text --print-scope`.
   Prepare a review file using that scope, the source UUID, a fresh operation UUID
   and the actual model ID and limits from your local synthetic provider. Example shape:

   ```json
   {
     "id": "<new UUID>", "scope": "<printed UUID>", "source": "<vault source UUID>",
     "source_label": "Text fixture", "endpoint": "http://127.0.0.1:9100/v1",
     "model": "<exact upstream ID>", "provider_revision": 1, "proxy_revision": 1,
     "uses_proxy": true, "max_input_bytes": 40000, "max_output_tokens": 30000,
     "tokens_per_byte": 1, "overhead_tokens": 0, "close_after_s": 65, "valid_for_s": 3600
   }
   ```

   The sizing values are the operator-reviewed charge bound, not a measured context
   window. `max_input_bytes × tokens_per_byte` must be at most 4,194,304;
   overhead is added separately. For a source that never had a proxy, use `false` and revision `0`;
   after revocation, use the actual tombstone revision. For local fixtures use
   literal loopback HTTP endpoints and optional loopback HTTP proxies. For
   direct HTTPS see [outbound approval](#direct-https-outbound-approval). Store no
   secrets in the profile.
   For a direct `https://api.anthropic.com/v1/messages` key or enabled
   [Claude grant](SUPPLY.md#partner-oauth-switches), optionally add
   `"message_features": ["images", "function_tools", "tool_choice", "structured_output", "reasoning"]`.
   Select only the features to verify. `tool_choice` requires `function_tools`.
   Add `parallel_tool_calls` to both of those to verify two independent
   calls with different IDs and arguments in the same turn. The probe uses
   up to 256 output tokens for parallel calls, or 2048 with reasoning.
   Allow enough input for the probe, including image padding.
   Omit the field for plain text. Use a new check ID when changing the profile.
   To qualify **a conversion**, use the direct Messages endpoint with an
   included Claude OAuth grant, or
   `https://cloudcode-pa.googleapis.com/v1internal:generateContent` with
   an included Antigravity grant and bound project. For a Kimi.ai Device
   grant use `https://api.kimi.ai/coding/v1` for Responses or append
   `/chat/completions` for Chat. For Google Ultra qualify
   `https://generativelanguage.googleapis.com/v1beta/interactions` with
   the included grant, not a developer key. Use no proxy and set
   `"conversion": {"client_wire":"responses","features":["function_tools","tool_choice"]}`
   **instead of** `message_features`. For the other clients use
   `chat_completions`, `messages`, `gemini` or `gemini_interactions` in a separate profile.
   Omit `conversion` when the wires match. Use `features: []` for text alone.
   For native Ultra storage or tools, qualify an [interaction profile](#native-ultra-interactions) instead.
   Allow for the converted body and provider overhead in the reviewed limits.
   A different feature set, wire or grant requires fresh evidence. A static
   API key cannot qualify these conversions. The input bound includes the
   physical OAuth or RPC envelope before compression.
3. Run `zenith-relay-hosted qualify-text --profile REVIEW.json --vault-dir PRIVATE_DIR`.
   It reads the source's catalog first. A missing model or an explicit exclusion
   of the selected protocol stops the check before generation. If the catalog
   omits protocol details, the operator can still test the selected native route.
   The check sends one short request through the selected adapter. An unusable proxy,
   incomplete usage, stale credential or expired scope cannot add inventory.
   Repeating the identical completed operation does not send again; an
   unconfirmed send is not retried. The check is
   operator work, never a customer request or charge. The supplier can bill
   this request. A feature check replaces the plain probe, not a second call:
   tools require a new `echo` call, images require identifying a synthetic
   square's color, and structured output requires an exact JSON result.
   Combined checks require all requested evidence in one reply. Reasoning requires
   a signed or redacted block and raises the Claude probe cap from 64 to 2048
   output tokens, still bounded by `max_output_tokens`.
4. Set the connection's prices and add the verified model to **Pool → Members**
   at `/admin/pools`, in either order.
   - In the API source editor, save the supplier's **Purchase** rates in USD
     per million tokens. Reference prices are hints until saved. Include any
     applicable context thresholds and cache-write windows.
   - In **Sale**, set a multiplier for the connection or override it per model.
     100% means purchase cost, 200% doubles it. Manual rates override individual
     components. No component may fall below cost, even between band edges.
   - In **Pool → Model rules** (`/admin/pools?tab=models`), turn on the model
     to publish the first offer. Open the model and choose **Use this price**
     to change the selected supplier price. **Estimate change** reprices up
     to 1,000 metered requests for the model and protocol from the latest 4,096
     requests in seven days, holding purchases constant. It also shows which
     price changes reduce the number of eligible suppliers.
   - Alternatively, select the **Model** heading and open **Model rates** on a publisher group. Review the
     calculated prices and save. The group discount can prefill the
     percentage; account overrides are not copied. For models without a
     configured official reference, the editor can use a current exact standard
     base price from the server catalog. Such rows are marked as reference
     prices. Cached or inferred rates cannot set a customer price. This does
     not set purchase rates, enable an inactive model or create an official
     comparison for the landing page.
   - Use the switch on the right for access. Routing can change suppliers but
     cannot change the accepted price. If a new purchase rate exceeds the
     customer tariff, the owner gets a notice and that route stops serving
     new requests. Other compatible suppliers can continue at the same price.
   - For a single source, use **Connections → API sources → Generation**. Prices
     and access in the pool catalog do not replace source-level rules.
   - **Sources and backup:** API offers serve from eligible APIs. A qualified
     subscription offer can use only explicitly approved backups, after fresh
     quota exhaustion, within the source purchase cap and the held selling rates.
     See [subscription fallback](../../docs/architecture/HOSTED_TARGET.md#paid-api-fallback-for-subscription-offers).
5. With the inference login, run `zenith-relay-hosted serve-text --bind 127.0.0.1:PORT --vault-dir PRIVATE_DIR`.
   It can start with an empty catalog; price and access changes do not require a restart.
   A tester sees effective prices on `/app/models`; their bearer key lists available
   IDs at `GET /v1/models` on the worker. These are reads, not provider probes.
   Changing a credential or proxy invalidates the old observation even if the
   connection later returns to direct mode. Do not expose this listener publicly.

At the scheduled time, new admissions cannot use the old terms even if the
activation worker is late. A price increase preserves existing holds; a removal
also fences dispatch for held but unsent work. Timed activation does not grant
tester access or enable a suspended model. The [owner API](openapi.yaml) also
supports explicit scheduling, cancellation, and emergency suspension with notices.

#### HTTP output limits

Clients use the method matching their model's `wire_api` in `GET /v1/models`:

| Model `wire_api` | Text method | Relay key header | Output limit |
| --- | --- | --- | --- |
| Absent | `POST /v1/responses` | `Authorization: Bearer …` | `max_output_tokens` |
| `chat_completions` | `POST /v1/chat/completions` | `Authorization: Bearer …` | `max_completion_tokens` or `max_tokens` |
| `messages` | `POST /v1/messages` | `Authorization: Bearer …` or `x-api-key` (not both) | `max_tokens` |
| `gemini` | `POST /v1beta/models/{model}:generateContent` | `x-goog-api-key` | `generationConfig.maxOutputTokens` |
| `gemini_interactions` | `POST /v1/interactions` or `/v1beta/interactions` | `x-goog-api-key` | `generation_config.max_output_tokens` |

Send an explicit output limit by default. For HTTP text generation, the server
can opt in to `adaptive_output_tokens`, advertised at the top level of the
text catalog. Omitting the field then lets the worker choose a **real token
limit**, not a dollar estimate. On success `X-Relay-Output-Limit` reports the
limit it supplied. It can truncate a long answer. To set your own cap, specify
it. [Gemini continuations](#gemini-text-continuation) with `continuationToken`
always require an explicit limit.
Explicit limits, cache prewarms, token counts, images and WebSocket frames are
unchanged. Retry an omitted-limit operation with the same path, query and
decoded body bytes. A changed forecast does not authorize another send.

Set `[server.limits].adaptive_output_tokens` consistently on all text workers
and choose a ceiling within the offers you serve. The normal offer and
reasoning checks still reject incompatible limits before dispatch. A cold
worker, busy history lock or expired history uses that ceiling. Each worker
keeps up to 4,096 summaries for 30 minutes since their last update. It prefers
the same key's conversation, then the same workspace, model, wire, streaming
mode and reasoning effort. Only completed, settled HTTP turns with usable
metering update the moving average and deviation. The cap is 1.5 times mean
output plus twice the deviation, rounded up and clamped between one eighth
of the ceiling and the ceiling. No prompts, prices or database history reads
are needed for this forecast. The [reservation](#text-reservations-and-balance-errors)
uses the resulting cap; the forecast never sets the charge.

#### Text history and request features

All methods accept full text history and system instructions. For
Responses, pass the history in `input` and keep `store: false`. Replay supported
assistant messages unchanged, including `incomplete` items and `refusal` parts. Claude requires
`anthropic-version: 2026-10-21` or `2023-06-01`. Hosted uses the qualified
`2026-10-21` upstream profile for both. The [inference schema](inference.openapi.yaml)
lists the accepted fields. Relay returns the selected client JSON and SSE format and
does not send the client's key upstream. See
[OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create),
[Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create),
[Claude Messages](https://platform.claude.com/docs/en/api/messages/create),
[Gemini Generate Content](https://ai.google.dev/api/generate-content) and
[Gemini Interactions](https://ai.google.dev/api/interactions).
Native Hosted Chat Completions and plain Interactions accept text over JSON or SSE.
Converted Chat and Interactions support functions only where listed in
`relay_http_features`. Only [native Ultra](#native-ultra-interactions) can use
stored Interactions. No background tasks or agents.
Set `stop_sequences` for Claude or `generationConfig.stopSequences` for
Gemini (up to five) in JSON or SSE requests. Claude reports the matched
`stop_sequence` in the message or final `message_delta`; Gemini uses `STOP`
for both natural and custom stops. An empty array sets no custom stops.
Claude text blocks can be replayed with `citations: null` or `[]`;
`cache_control: null` sets no breakpoint.
For Gemini JSON, SSE and token counting, replay the original model text
parts in order, including `thought` and
[`thoughtSignature`](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures).
Claude responses include a diagnostic [`request-id`](https://platform.claude.com/docs/en/api/errors#request-id),
also returned as `request_id` in errors. Use `X-Request-Id` when present to
check accounting status.
Qualify a native source before publishing a model with its method.

**Input token counts.** For models with `count_tokens: true` in `GET /v1/models`,
use the same key and version headers as for generation. The full JSON body
must fit 4 MiB and the published `max_input_bytes`.

| Native method | Text input | Result |
| --- | --- | --- |
| [POST /v1/responses/input_tokens](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) | `model`, full `input`, optional `instructions` | `object: "response.input_tokens"`, `input_tokens` |
| [POST /v1/messages/count_tokens](https://platform.claude.com/docs/en/api/messages/count_tokens) | `model`, `messages`, optional `system`; direct Claude also accepts qualified client tools, reasoning and cache markers. No `thread`, `max_tokens` or `stream`. | `input_tokens` |
| [POST /v1beta/models/{model}:countTokens](https://aistudio.google.com/api-reference/tokens/count-tokens) | Text `contents`; for system instructions use `generateContentRequest` with `model: "models/<id>"`, `contents` and `systemInstruction`. No `cachedContent`, tools or media. | `totalTokens` |

Counting creates no generation, cache, charge or receipt. Admission is paced to
one start per second per workspace and per source across all workers. Follow
`Retry-After` when present on 429. A provider quota or budget refusal sets
`X-Should-Retry: false`; do not retry it automatically. Without a provider
reset time, this refusal has no `Retry-After`. Retry a counting 503
with backoff: Relay did not contact the provider.
A 502 disables automatic retries.

The database operator verifies counting with text and system instructions on
the exact source and model (both request forms for Gemini). Record the
inventory item, purchase revision, workspace, check time and expiry (up to
24 hours) in `text_count_checks`. The latest observation can withdraw support
with `supported=false`. Generation checks do not qualify a counting endpoint.
For Claude the same physical source must also cover the input features.
`?beta=true` on the count endpoint requires `anthropic-beta`. If supplied, the
header must contain `token-counting-2024-11-01` once. It can also confirm
effort and structured output already present in the input, not add them.

**Message Threads.** A model advertises `message_threads.json` and
`message_threads.sse` in `GET /v1/models`. Choose `plain`, `5m` or `1h`.
Send `anthropic-version: 2026-10-21` and `anthropic-beta: message-threads-2026-08-12`
with `thread.type: create` or `continue`. SDKs may include `?beta=true` for
threads, tools, reasoning or 1h TTL. Without a thread, omit the beta header or
confirm only flags implied by the validated body. Relay selects OAuth itself.
For a continuation, send just the new messages and
`thread.previous_message_id` from the last response. Omit `system` and `tools` and keep
the top-level `cache_control` unchanged. For SSE, use `message_start.message.id`
after `message_stop`. Continuing a thread does not guarantee a cache hit.
The same key, model and physical supplier revision must remain authorized.
The five-minute binding stores a keyed digest, not the conversation. Anthropic
retains the conversation for this beta, which is not zero-data-retention eligible.
After an interrupted stream, recover the request status before creating another
operation. Relay does not restore the reply or replay the conversation.
See [Anthropic Message Threads](https://platform.claude.com/docs/en/build-with-claude/message-threads).

The operator records a verified `create → continue` pair in
`text_message_thread_checks` for the inventory item, purchase revision,
workspace, transport and cache mode (`0` plain, `1` 5m, `2` 1h). For SSE or
cache writes, the ordinary stream or cache evidence is also required.
The latest check can withdraw the capability with `supported=false`.

For cache writes, check `cache_write` in `GET /v1/models`. Responses accepts
`prompt_cache_options` and text breakpoints (`30m` or `12h`); Claude accepts
`cache_control` (`5m` or `1h`). For **JSON prewarm**, check `prewarm_json` and set
`prompt_cache_options.prewarm: true` without an output limit in Responses, or
set `max_tokens: 0` with a writable Claude breakpoint. Relay reserves no output
budget and requires empty output and reported `output_tokens: 0`. Ordinary
generation keeps a positive output limit. Qualification and tariffs for explicit writes
and prewarm are operator-maintained in `text_cache_sale_rates`,
`text_cache_purchase_rates` and `text_cache_checks`; JSON, SSE and prewarm
checks are separate. Prewarm does not guarantee a cache hit on the next request.
Keep the cacheable prefix and, if supplied, `prompt_cache_key` unchanged between
prewarm and generation. Relay derives the supplier cache key per API key;
the client label is never forwarded as-is. Starting with GPT-6.2, put reusable
instructions in the first `developer` message in `input`: OpenAI bills
top-level `instructions` as uncached input. Relay does not move them.

Request status separates normal input, reads and writes by TTL in
`cache_write_usage` when write counters are reported. Unpriced or inconsistent
writes are not treated as ordinary input. See the native
[Responses](https://developers.openai.com/api/docs/guides/prompt-caching)
and [Claude](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)
caching contracts.

#### Text reservations and balance errors

PostgreSQL saves one hold at the selling tariff and pins the eligible inventory.
It covers the prepared input and enforceable output, without assuming a cache
hit. Full history is counted once. For an authorized native Responses socket
or Messages thread, a completed parent with final settlement contributes its
confirmed input and output. Where cache writes can be metered separately or
input is not confirmed, retain the prepared input bound. Without qualified
final output, retain the full parent bound. This does not make a missing or
incompatible parent usable. A new turn uses its own tariff, not the parent's.

`402 relay_balance_reserved` means that releasing other inference holds in
full would cover the shortfall. They might instead settle as charges.
`402 relay_insufficient_balance` means even that would not be enough. Neither
response counts a pending refund as spendable or overrides the key budget.

New holds reference an immutable, scope-local set of inventory IDs, purchase
revisions and rule revisions read together. Existing receipts keep their
original arrays or single offer. An identical set can be shared; customer
authorization, parent, transport, policy and wallet state cannot. Plain JSON
and SSE selections use separate entries in a 4,096-slot cache for at most
15 seconds, bounded by the earliest readiness or route expiry. Publication
updates the route index in its transaction and queues optional preparation
for one model per maintenance pass. A missed or expired entry falls back
to a fresh selection. To prove that an offer has supply, the listing first
checks the publishing source, then tries all sources if necessary. Catalog
visibility ignores probe failures; dispatch does not. The hold still captures
all eligible suppliers. During a roster update, a cache miss still serves
the current request but does not publish a temporary gap. Explicit
cache writes, WebSocket features and continuations require a fresh intersection.
For plain HTTP Responses the quote can reuse the static intersection only
while the entry for the requested transport (JSON or SSE) still matches
the hold's full set and no member is cooling. The quote still checks
the key, policy, quotas, live stream evidence for SSE,
purchase bound and occupancy. Expiry, eviction or a change of generation
forces a live intersection with the original set.
For ordinary HTTP Responses the quote checks the request's transport once
and matches the exact purchase revision and all three rates as a set.
Only matching flat tariffs use the direct HTTP bound. Context bands,
cache writes, bound cache inputs and WebSockets retain the full calculation.
The locked claim always calculates the purchase bound independently.
The Responses feature check can read the eligible IDs from the current
JSON selection. It still reads the features and input formats of one
configured account route. An SSE-only selection is not a substitute.
Neither a cached set nor a quote is a send permit: the final claim checks
current permissions, availability, purchase revision, limits and capacity
against the original set. A new supplier or purchase rate needs a new hold.
Route maintenance examines at most 128 old sets per pass. It removes only
sets at least 30 days old without request or cache references. An open hold
or a retained receipt protects its set regardless of age.
For Automatic, a hold restricted to accounts stays restricted even after removal.
Both the quote and the final claim also check for newly configured accounts.
Existing subscription backup consent and exhaustion checks still apply.
Automatic compares ready sources for the same input and output budget. For
ordinary HTTP Responses and Messages (JSON or SSE), text workers share a route
preference for up to five minutes within one API key, scope, admission epoch,
model and protocol. Responses uses `prompt_cache_key`. Messages uses the
session ID from `x-claude-code-session-id` or JSON in `metadata.user_id`,
including a matching child's parent ID, or a bounded fingerprint of the opening
user turn. Only a keyed digest is used for routing. The client metadata is not
sent upstream. This is not thread ownership or cache prewarming.
Before upgrading text workers, apply all migrations from the same build and
reapply [`inference-grants.sql`](inference-grants.sql). The ranked quote
requires its own execute grant, even with cache affinity disabled.
The optional PostgreSQL cache has 4,096 slots for digests, request references
and timestamps. A collision, maintenance lock or database crash can drop a
preference, not a hold. A spare does not extend the preferred route's lifetime.
With no measured cache reads this only breaks price ties. If the supplier
reported cache reads, the purchase revision is unchanged and the input hasn't
shrunk, ranking can credit at most those reads at the applicable context rates.
Budget checks and claims still use the full bound; settlement uses actual usage.
Manual rotation and continuation ownership are unchanged.
The worker skips capped or cooling routes and waits only until the claim deadline
if otherwise eligible capacity is busy. PostgreSQL rechecks the grant, selected
inventory, rate revision, source capacity and workspace capacity before authorizing
the send. A possibly sent request keeps its slot until reconciliation closes
it. Waiting never renews a hold or extends its original claim deadline.

### Automatic admission and manual ceilings

No requests-per-second setting is required. Before listening, each text
worker sizes its working window from available CPU parallelism and free RAM
and tries to publish that window using an idle database connection. If the
host cannot report these resources at startup, the initial window is bounded
by the worker's database pool. The window adjusts every two seconds. It grows
under demand with fresh CPU and memory data and backs off under CPU, memory,
queue or database pressure. A single observation of a full connection pool
blocks growth, but does not by itself revoke queue allowance while SQL is
progressing. A second full sample, a full pool without progress, or a high
share of slow operations triggers backoff. Linux also uses stall counters and network
utilization where available. Windows reports traffic rates without assuming
a link speed. Critical pressure can stop new
work without interrupting open streams. A lost memory reading cannot reopen
a measured stop. Larger request bodies reduce the number of extra slots
available at the same free memory. Images and token counting can borrow idle
places from each other, leaving one place for text on windows larger than
two. Images must also fit the estimated memory cost of decoding.

The text queue allows up to twice the working window in entries, subject
to the process ceiling. Its retained input budget follows both the window
and available memory. One workspace can use
half the byte budget or one larger request that still fits the total. A
full process, exhausted rate window, full queue or occupied image/counting
lane can reject work before a PostgreSQL key lookup. This never authorizes
a request: admitted work still needs a live key check. Concurrent lookups
temporarily reserve room in the window and any configured rate budget.
Cancellation or failed authorization releases that room without charging
an arrival. Before creating a hold
the worker reserves one queue entry and its input bytes. A full queue returns
`429 relay_capacity` without creating a hold. A duplicate, cancellation or
failed reservation releases its entry. Parked requests retain their memory,
hold and workspace allowance but release their working slot. With healthy
measurements the worker may admit up to two parked turns per working slot
within the queue, available memory and configured process ceiling. On wake it
reacquires a working slot **before** a fresh quote. Key checks, quote rechecks
and scoped customer reads together leave at least one database connection
for other work when the pool has more than one connection.
With a continuous backlog, measured intervals between successful claims can
also reject a new turn before reserving funds if the same workspace's
comparable queued work is unlikely to clear within the wait budget. This
estimate does not move a continuation or cancel existing work.

On Linux and Windows, the text worker checks the vault filesystem before listening and
on the two-second admission loop. At 70% occupied it warns the operator;
at 80% it skips optional diagnostic and capture writes; at 90% it refuses
new turns, including image, token-count and cache work. Below 256 MiB free
it also backs off, and below 64 MiB it stops new turns regardless of percent.
This does not revoke permits or suppress terminal evidence, settlement,
recovery or status reads. Missing samples do not lift restrictions. Admission
recovers gradually after two healthy samples.

For separate **local** PostgreSQL data or WAL volumes, set
`ZENITH_RELAY_HOSTED_STORAGE_WATCH` on each `serve-text` process to
up to eight absolute directory paths (`:` on Linux, `;` on Windows). Use an accessible
empty directory on each mount, **not** access to the database files.
Verify the mounts in the worker's namespace before startup. The worker uses
the largest occupancy and the smallest available space. A failed watch or
a reading older than eight seconds stops new turns and optional writes.
The disk gauge is omitted until a fresh sample arrives. Two healthy samples
are required to admit new turns again; existing requests keep their permits.
The worker cannot detect a different filesystem mounted at the same path.
Monitor remote databases and off-host backups at their own storage layer.

Leave `[server.limits]` out for Auto. To cap specific resources, uncomment
the section and only the desired settings in [config.example.toml](config.example.toml).
Zero is invalid. A ceiling never forces the worker to accept work under pressure.

| Setting | Range | Applies to |
| --- | --- | --- |
| `max_concurrent_requests` | 1–1024 | Working and parked requests per process |
| `max_concurrent_per_workspace` | 1–1024, at most the process ceiling | Each workspace locally and its open holds and sends across executors, not per key or IP |
| `max_queue_requests`, `max_queue_memory_mb` | 1–1024 each | Entries and MiB of retained text input per process |
| `max_queue_wait_seconds` | 1–30 | Maximum text wait; local timer starts before reservation, database claim deadline starts with the hold |
| `max_image_requests`, `max_token_count_requests` | 1–1024 each | Separate, pressure-sensitive process ceilings within the working window |
| `max_websocket_connections` | 1–2048 | Open sockets per process, independent of active turns |
| `max_requests_per_second` | 1–1,000,000 | Optional rolling second per process, **not** a cluster quota. Counts authenticated admissions before body validation, including WebSocket turns, image, counting and cache mutations; excludes idle sockets and status reads. |
| `adaptive_output_tokens` | 1–1,000,000 | Opt-in default ceiling for omitted HTTP generation limits only. Off by default; independent of concurrency. |

The old `server.text_request_limits` section and `per_worker` / `per_workspace`
names remain aliases. Do not specify both forms. On upgrade, apply `migrate`
and the updated `inference-grants.sql` before restarting text workers.
To change or remove the workspace ceiling or wait deadline, run `migrate`
with the same configuration first. A mismatched worker refuses to start.
Other changes only require restarting the affected worker.

Auto uses fresh executor reports to share capacity across keys, models and
workers. With no fresh report it falls back to 20 open holds and two active
sends per workspace, subject to lower ceilings. Per-source and proxy permits
are independent.

In **Pool → Pool rotation settings**, choose the API sources tab. A verified
API source starts at one slot. Clear **Concurrent requests** for Auto, or
enter a ceiling from 1 to 32, then save. Either way, a new window starts at
one and grows only with successful traffic. With Auto, fresh executor reports
also bound the window; without a report it returns to one. A lower limit
lets existing work finish. Changing concurrency resets the learning history;
changing only RPM does not. Reconfigure concurrency after rotating the
credential or proxy. Grants and account-backed routes cannot be widened here.

**Requests per minute** is independent of concurrency. Clear it to remove
the owner's rate limit, not the supplier's. Each configured member shares
one rolling minute across models and workers. A quote does not spend it;
a committed dispatch counts even if its outcome becomes uncertain. Neither
control overrides quota, provider waits, proxy capacity or spending rules.
The editor shows a snapshot of occupancy and waiting causes, not a reservation.

Only a separate, lower **workspace** dispatch ceiling (1–1024) requires the
database owner. Use the actual `workspace_id` as a `psql` variable:

```sql
INSERT INTO relay_hosted.text_workspace_dispatch_limits(workspace_id,max_active)
VALUES (:'workspace_id',4)
ON CONFLICT (workspace_id) DO UPDATE SET max_active=excluded.max_active;
```

Delete the workspace row to restore Auto. See [how dispatch windows adapt](../../docs/architecture/HOSTED_TARGET.md#shared-rotation-and-hosted-admission).

The worker rotates among waiting workspaces and prepares at most one claim
per workspace at a time. A blocked claim does not hold up other workspaces on
independent supply. Every waiter gets its first quote. On contention the
worker listens for empty PostgreSQL capacity notifications. A release advances
the oldest waiter per workspace for each distinct set of physical resources.
For identical, ranked sets, a local close advances one waiting head within
the physical slot count. The worker discards a matching, recent echo from
its own PostgreSQL backend. Peer notifications can cover multiple closes
and advance up to the slot count. Overlapping but different sets are independent.
Unknown or large sets (64 or more routes) keep the per-workspace rule.
This hint is not dispatch authority. Short polls continue at the head of the
queue; matching blocked followers may wait until their heartbeat.
When turns see the same set of ready resources, PostgreSQL counts
earlier waiters on each resource. The worker lets as many turns compete
as the widest resource has slots; later turns yield before taking a local
lease. A claim, cancellation or busy result prompts one follower to get
a fresh quote. A stalled attempt cannot defer the next scheduled check
(250 ms). This includes a single ready source, even on the first quote.
Different ready sets are independent.
If a ready route lost local selection to a tentative lease, returning that
lease without a database claim can wake one matching waiter. A confirmed
claim still waits for settlement to release database capacity.
Bounded checks continue if notifications are lost. While all workspace
slots are busy, followers can wait until their next heartbeat. A contested
recheck with just one free supplier yields to an earlier eligible waiter
before taking a local slot. No prior quote can dispatch a request.
PostgreSQL orders competing claims for the same supplier across
processes. Streaming releases the local supplier slot once the terminal frame
is validated, even if the client has not read it.

For text generation, an `Idempotency-Key` belongs to one workspace and
customer key. Without it, each accepted HTTP POST is a new operation.
Repeating an accepted request with that key and the same validated content
returns `409` with the original `X-Request-Id`, even before an SSE stream
opens. `relay_request_in_progress` includes uncertain outcomes;
`relay_request_result_unavailable` means the request closed. Neither
replays the answer or charges again. Different content returns
`409 relay_idempotency_conflict` without the original ID. Use the originating
customer key as Bearer on `GET /api/hosted/v1/requests/{id}/status` to read
its accounting state. The operation and input fingerprints are retained
with the financial record, not with the diagnostic or report cache. There
is no automatic purge of open obligations or sealed receipts. Expiry of a
report, a source hint or a diagnostic is not permission to reuse a key.
Status, `/v1/models`, and Gemini cache metadata GETs share a read budget: half
the worker's database pool (at least one) and a three-second
deadline. On `429`, wait `Retry-After: 1` before repeating the GET. On `503`,
repeat only the GET with backoff.

Within each `serve-text` inference pool, access checks, planning reads,
probes, optional diagnostics and maintenance (including recovery) together
use at most `max(1, N - 1)` concurrent database operations. The read and
recovery limits apply **inside** that budget. With at least two connections,
this leaves room for reservations, send claims and terminal accounting, not
a private connection for any one of them. With one connection, work serializes.
Queued dispatch and waiting for the supplier do not hold a pool connection.

The worker commits the validated terminal outcome, nullable usage counts and
observation time before settling the wallet. It stores no response body. If
accounting is interrupted, recovery applies the saved observation once against
the original deadline and selling tariff, even when recovery runs after that
deadline. Recovery starts with the listener. Each pass leases up to 32 due
requests, taking one per workspace before a second and preferring workspaces
that have waited longer since their last turn. Workers skip locked rows and
use at most half their database connections (minimum one).
The 15-second lease is checked again under the wallet and request locks;
a stopped worker can neither apply nor defer a successor's claim.

After progress the next pass starts immediately. Empty passes and storage
errors wait two seconds. Individual settlement failures retry after 2, 4, 8
and 16 seconds, then every five minutes until resolved. A partial observation
is not an error: the original close deadline still applies. Cache cleanup
runs separately. `reconcile-text` performs one batch and best-effort cleanup
without vault access, including while admissions are paused. Reapply
`inference-grants.sql` after migration before starting updated workers.

A worker lost before its send claim releases the hold at the claim deadline.
After a possible send, the request is not replayed. Without timely complete
usage, close at the saved deadline using only evidenced priceable components,
or waive the hold. Exact late usage that lowers a partial charge produces one
separate credit at the original tariff. The original receipt is unchanged.
A credit that does not fit in the wallet is retried when there is room. Late
higher usage never posts a second debit. An over-bound result caps the debit
and fences the source observation that served it. A `429` with `Retry-After` or
a typed Google RPC `RetryInfo` delay
records the provider's wait for future requests to that source and model
without retrying this request. An explanation of a service limit or denied
access does not change `relay_outcome_pending`: check the request status.

The physical send permit separately pins the purchase-rate revision, UTC month
and maximum supplier cost. Editing purchase prices affects future permits, not
customer holds or earlier attempts. Terminal usage that fully prices an attempt
records the supplier expense once, even if it arrives after the customer receipt
has closed. Without enough evidence, the cost remains bounded rather than being
counted as zero. A purchase cost above its bound is recorded in full and fences
the route; it never increases the customer's debit.

The owner API (`GET` and `POST /api/hosted/v1/admin/connections/{id}/purchase-limit`)
reads and updates the optional monthly USD cap for a saved API connection.
Spend and outstanding bounds count across its models, customers and keys, even
without a cap. The **$** toggle in
**API sources** and **Pool → Members** shows these UTC-month amounts, not the
provider balance. Changing the cap does not reset the UTC month.
If counted exposure plus the next bound exceeds the cap,
that source cannot send. With no ready alternative, the worker releases the
unspent customer hold. The cap does not fund the provider.

The worker captures terminal usage and reconciles it separately. Its dispatch
permit is bound to one request and supplier; it has no direct settlement grant.

### Reporting and model status

#### Reporting storage

After the schema upgrade, reapply `runtime-grants.sql`. The control lease
holder projects usage and balance changes in the background through
`maintain_usage_periods()`. This is not an inference-worker permission.
Requests count in the UTC period of admission. The wallet changes in the
period of each journal entry. A late credit therefore corrects the original
usage period and appears in the wallet when posted. An internal transfer
between available and reserved funds is not a debit.

The two projections keep the current and preceding 719 UTC hours and 365
UTC calendar dates including today. Their month partitions also key on the
full UTC period and workspace. An upgrade queues occupied periods in pages
of 32 rather than copying request history. The current hour coalesces changes
for 15 seconds. A pass stages up to 64 jobs or replaces one staged window.
A correction outside the complete hourly range rebuilds the day from source
records. A crash leaves the staged job available; later writes can mark the
same period independently. Cleanup removes at most 512 old rows per table
and granularity per pass. It never removes the journal, admission evidence
or the receipts held by active reports.

The customer overview uses only hourly summaries committed before the
report's visibility cut. It can read a whole hour at once, or the occupied
five-minute intervals inside an hour split by a chart boundary. The exact
remainder comes from the same timestamp range and saved versions as history.
An hour with pending work, missing backfill, changed observations or a newer
projection falls back to those records. Model, bucket and UTC Today filters
can use the summaries; finer filters still use matching records. No boundary
is rounded to the nearest minute. These projections never replace wallet
reads, the pinned report's snapshot or a financial archive.

#### Closed ledger snapshots

Use `archive-ledger` as the database owner, once per workspace. Choose a
fresh snapshot UUID, a new output directory under a private parent and an
independent, randomly generated 32-byte binary key file outside it. Keep
the key separate from the archive and the vault key. Use absolute paths
and owner-only permissions (Unix parent `0700`, key `0600`; verify Windows
ACLs separately). Keep the installation, workspace and snapshot IDs with
the off-host inventory.

```text
zenith-relay-hosted archive-ledger --installation UUID --workspace UUID --snapshot UUID --key-file PRIVATE_FILE --archive-dir NEW_DIR
zenith-relay-hosted verify-ledger --installation UUID --workspace UUID --snapshot UUID --key-file PRIVATE_FILE --archive-dir COPY_DIR
```

Export uses a read-only repeatable snapshot of the journal and wallet. Allow
for database sorting and read I/O; run outside peak load. Version 1 groups
postings by original operation, not by time of credit. It checks unresolved
holds against the wallet but does not archive them as closed. Up to 512
closed operations share a gzip-compressed, encrypted page (2 MiB maximum
before compression and before encryption; 131,072 pages).
An encrypted index with ID ranges, counts and SHA-256 digests is published
last, after replay. An interrupted export needs a **new** directory.

Run `verify-ledger` on an isolated copy. It needs no server config or DB.
It authenticates each object, rebuilds the ledger in memory and checks
counts, linked entries, balanced postings and wallet totals. Success prints
JSON with `operations`, `entries`, `postings`, `credits` and `debits`
(money in integer micro-USD); errors exit nonzero. For a single request,
payment, refund or referral entry append `--operation UUID` to verification.
That checks only its page. Compare snapshots to identify a later credit;
the earlier copy is not rewritten. These commands do not import, delete or
release financial records. This is not a physical backup, a delivery check
or permission to prune: retention and deletion still need an owner decision.

#### Customer reports

On the normal web server `/app/overview` charts logical requests, recorded
tokens and net posted charges in rolling 24-hour, 7-day or 30-day UTC windows.
Open an interval to see the same population and exact totals in `/app/usage`.
The usage page also supports **Today** (since UTC midnight), filters for model,
API key, execution, accounting, protocol and transport, and search by request ID.
Totals and exports cover every match, not just the selected 8, 16 or 32 rows.
**Download CSV** includes the matching receipts with UTC bounds,
public key prefixes and original, credited and net microUSD values. Missing
observations and unposted charges are blank. Request starts determine usage
buckets; Profile → Balance (`/app/profile`) uses journal posting time and the wallet read is current.

The server can reuse a snapshot for the same workspace, period and report mode:

| Mode | When an existing snapshot can be returned |
| --- | --- |
| Live web view (`live: true`) | For up to 250 ms, even on **Refresh**. |
| Fixed report API (`live: false` or omitted) | For up to two minutes, unless `refresh: true` requests a new snapshot. |

Neither mode reuses a 24-hour snapshot across midnight UTC. A link with a
fixed report ID keeps the original snapshot until expiry. Reuse windows are
not polling intervals.

Overview and Usage refresh in place on `/api/hosted/v1/usage/updates` for
the signed-in workspace or `/api/hosted/v1/admin/usage/updates` for the owner.
The visible rolling first page groups events for 300 ms and starts at most
one refresh every 500 ms, independent of history size. The server coalesces
signals too; slow reads and reconnects can add latency. Idle pages do not
poll for changes. Charts retain their own volume-based cadence. Browsing
other pages, a pinned interval or a request detail does not follow the feed.
Returning to the live list catches up. Exports keep their selected snapshot
or interval. Refreshing usage never sends a generation.

One request keeps one row. **Cost** shows **Held** (hover, focus or open
details for the amount), **Calculating…** while awaiting settlement, then
the posted amount net of credits. A confirmed release can show zero. The
execution icon is independent. A quick request can appear already priced.
Owner totals reuse clean whole-hour projections in the retained window
for unfiltered, model and workspace selections. Partial or dirty hours, older
history and finer filters use matching records. Customer live reads share two rotating snapshots
per workspace and period without consuming fixed report slots. Pinning takes
a fixed slot without changing the ID, interval or visibility of the report.
If fixed slots are full, pinning fails without invalidating the live view.
Hidden tabs disconnect; reopening resynchronizes the view. Each web process
allows 512 live statistics connections, at most eight per workspace and eight
for the owner. Extra connections receive `429 report_read_busy`; this does
not prevent reading a report or downloading it.
Expanded usage receipts show measured response time for completed requests and
first output and generation speed when the stream produced usable samples. Saved reports pin
these measurements; current details omit expired or unavailable measurements.
**Request details** in a report opens the receipt from that snapshot. A direct
request link without a report ID opens the current receipt, which can include
a customer-safe explanation and a status refresh or the operator's configured
support link. A failed refresh keeps the last receipt visible and marks it as
such. Support copy includes time, the request ID, execution/accounting states,
coverage and the public code when recorded. **Download JSON** adds customer-safe
diagnostics when retained and applicable to the receipt. Unlike JSON, CSV does
not include diagnostic observations.

Fixed reports keep committed request visibility for ten minutes, with up to 16
per workspace and 96 total slots per installation. Opening a report does not copy
the selected period. If a visible receipt changes, the report keeps its prior
version until expiry. Totals are cached for up to 16 filter combinations per
report; history pages use a bounded cursor. After filtering, CSV allows 8192 rows
and JSON 1024. Both have an 8 MiB cap. Each web process admits two renders
and eight FIFO waiters per format. One verified workspace can have just one
queued or running export across both formats; owner downloads use a separate
identity. Waiting releases the database connection, expires after three seconds
and is followed by a fresh access check. Too-large selections return no file.
JSON omits credentials, labels,
raw IDs and content, and has one legend and consistent references per file.
Foreign and expired
IDs cannot be read or exported. The report cache is disposable; preserve the
source journal in backups. Report reads never send inference.

#### Model status

`/app/status` follows `/app/models` order and shows the customer's requests,
confirmed completions, cache reads and measured completion time for rolling
24h/7d. Company membership comes from the same snapshot as the history.
The worker measures from the start of dispatch preparation after reservation
to a validated completion, before settlement, for JSON and streaming.
The average uses recorded completion measurements. Missing values stay neutral.
Each model's `current` condition is independent of its historical metrics.
Withdrawal removes the row on refresh. Status reads never contact providers.
Customer setup, model and status reads check the current session, workspace
and authorization on every request without resetting the 30-minute idle timeout.

Maintenance removes availability slots once they leave the 7-day window.
Timings are kept for 7 days, or 30 days when they include a Desktop generation sample.

To collect availability, give a dedicated PostgreSQL login (no group
memberships) the [model monitor grants](model-monitor-grants.sql):
`psql -v ON_ERROR_STOP=1 -v model_monitor_role=relay_monitor -f hosted/server/model-monitor-grants.sql`.
Set `ZENITH_RELAY_HOSTED_MODEL_MONITOR_DATABASE_URL_FILE` to its private DSN
file and run `zenith-relay-hosted collect-model-status --prometheus 127.0.0.1:9090`
with the installation's `ZENITH_RELAY_HOSTED_CONFIG`. Use a private Prometheus
listener on numeric loopback. Schedule this one-shot command externally (for
example, every five minutes), after qualifying the independent probe feed.
`serve` does not run it.

The feed is `relay_hosted_model_probe_success{publication_id="<UUID>"}`.
Publish one `1` (healthy) or `0` (failed) per UTC five-minute bin, timestamped
at the actual completion of a separately qualified check for that publication.
Omit unknown outcomes. Preserve the event timestamp; do not re-stamp a cached
gauge at each scrape. Scrape success, catalog checks and customer requests
are not probe results. One unambiguous series must cover all six bins:
all healthy → operational, all failed → unavailable, mixed → degraded.
Missing bins, duplicate observations, invalid values and duplicate series leave
the publication's slot unknown.

The collector uses the database clock and queries raw samples for at most
the last two completed half-hours, via
[Prometheus instant range-vector queries](https://prometheus.io/docs/prometheus/latest/querying/api/#instant-queries).
It sends only currently eligible publication IDs, without credentials, request
retries, redirects or proxies; each response is limited to 128 KiB and each run
to 30 seconds. Malformed or annotated query results fail closed. Output
contains counts only. An accepted slot can be an identical retry; a conflict
keeps the first observation. Previously accepted slots survive a later query
failure.

- `model_monitor_targets(origin)` returns up to 128 configured `items` in one snapshot
  (`model`, `publication_id`, `published_at_ms`), or `{"error":"status_capacity"}`
  without partial results. The collector queries at most 64 IDs per batch.
  A target is not evidence of availability. Price edits
  preserve the publication ID; withdrawal and republication replace it.
- `attest_model_status(origin, publication_id, slot_at, state)` accepts
  `operational`, `degraded` or `unavailable` for a complete UTC half-hour.
  `recorded` also acknowledges an identical retained result for the current
  publication. `conflict` means the slot already has a different result;
  `inactive` means the installation/scope/publication is no longer current;
  `invalid` includes pre-publication, incomplete, expired or unobserved slots
  submitted an hour or more after their end. Skip slots without evidence.

### Native streaming and continuations

#### Native text streaming

For an existing JSON-verified inventory binding, run `qualify-text --profile`
with `{"id":"<fresh operation UUID>","scope":"<active scope UUID>","stream_inventory":"<JSON profile id>"}`.
Use the same qualifier login and vault options. The separate check requires
the expected output, a clean protocol-specific terminal and complete final usage.
Plain profiles require nonempty text. Direct Claude and converted inventory
repeat their own JSON feature probe over SSE. For tools, the expected `echo`
calls replace the text requirement. A text-only result cannot certify calls
or signed/redacted thinking. Native stream evidence cannot enable a conversion.
Legacy text-only checks on direct Messages still cover plain SSE. Qualify a
new inventory item and its stream to add feature evidence; old checks are sealed.
An identical successful check does not send again. A changed credential, proxy,
endpoint or inventory binding does not inherit SSE evidence.

Set `"stream": true` for Responses, Chat or Claude. For native Gemini use
`:streamGenerateContent?alt=sse`. Without a verified compatible SSE supplier the
worker returns `403` without a hold or provider send. Relay validates Responses
terminal events and Claude's `message_stop`. For Gemini it waits for a finish
reason or prompt block and clean EOF, retaining usage even if a later read fails.
The same rule applies to converted Gemini: trailing usage is checked before
the client receives `response.completed` or `[DONE]`.
The [converted route tests](src/vault/grants/tests/partner_cases/converted.rs)
exercise the real PostgreSQL hold and deadline against local TLS fixtures.
After a lost worker or broken stream, reconciliation captures only priceable
supplier counts (`provider_partial`). Without usage, including Chat before
its final usage chunk, it releases the hold (`policy_waiver`). Neither
recovery nor a duplicate operation sends a second generation.
Claude overload arrives as `event: error` with `error.type: overloaded_error`.
On an error or a broken body, read the same request's status.

The worker allows 30 seconds for upstream HTTP headers (and the full JSON response
on non-streaming calls). Active streams run until two seconds before the saved
reservation deadline, with a 10-second upstream read-idle limit. Events are capped at
1 MiB and streams at 4 MiB. The queue holds one event, with up to five seconds per
downstream send. A disconnect stops local reading without replay. An already
observed JSON or SSE terminal is recorded independently of response delivery.
Nonterminal usage can settle only as partial evidence at the saved deadline;
absent priceable usage, the hold is waived. Unresolved supplier cost stays counted separately.

#### Native Ultra Interactions

For `qualify-text` use the direct Google Ultra grant, its approved
`/v1beta/interactions` endpoint and, for example,
`"interaction":{"store":true,"features":["function_tools","tool_choice"]}`.
Do not combine this with `conversion`, `message_features` or a proxy.
Use a separate inventory item for `store:false` tools, and a separate
`stream_inventory` check for each streaming profile. A stored text-only
profile uses `features:[]`. The probe is a single generation; a successful
tool probe checks the requested call, not live multi-turn reliability.
`GET /v1/models` reports these combinations in `relay_interaction_profiles`.
Use a single matching entry; never merge entries.

* **`store:true`** opts in to provider storage. Send an explicit stable
  `X-Session-Id` or `Thread-Id` from the first turn. Within five minutes of
  a verified terminal, send `previous_interaction_id` and your new input
  on the same key, dialog and model. For `requires_action`, send only the
  ordered `function_result` group with each original `call_id` and `name`.
  For a resumable incomplete turn, send the ID and `continuation_token`
  without `input`, `tools` or `system_instruction`. A different worker can
  verify the binding in PostgreSQL after settlement. The original inventory
  item, authority and grant must still be eligible. The prior input and
  output usage count towards the new input bound. Use a new operation key
  for each hop. A dropped stream alone creates no binding.
* **`store:false`** (default) sends full history. For tool replay, keep the
  same explicit dialog, key and worker. Include the original calls, results
  and later answers without thought signatures. Only a settled, matching transcript can
  restore signed steps from memory. Eviction or worker loss requires
  starting again; a previous ID is not a substitute.

Unknown, expired or mismatched continuations return `409
response_continuation_unavailable` without a generation. Malformed requests
and unqualified features are rejected at admission. The continuation tables
store keyed fingerprints and route references, not IDs, tokens or transcripts.

#### Gemini text continuation

After `CONTINUATION`, send the terminal candidate's `continuationToken` with the
same original request and key. Keep partial output out of `contents`. Keep the
total `maxOutputTokens` across hops; raise it only when resuming `MAX_TOKENS`
with a token. Supply it explicitly on every continuation, even with adaptive
defaults. If omitted on the first hop, use that response's `X-Relay-Output-Limit`.
For SSE, read to clean EOF before using the token. With the Google
Gen AI SDK, use `automatic_continuation=False` and a distinct `Idempotency-Key`
for each hop. See [Gemini long decode](https://ai.google.dev/gemini-api/docs/generate-content/long-decode).

The binding lasts up to five minutes across workers sharing the installation
database. PostgreSQL stores a keyed fingerprint and the reference to the
original qualified route, not the token or request body. If the binding expires
or that route is no longer eligible, Relay does not switch suppliers.
Reusing the original operation key and
body recovers an accepted hop's `X-Request-Id`, not its text or token. Each hop
has its own receipt based on provider usage; retained context counts against
the input limit.

#### Gemini cached contents

For a model with `cached_contents` in `GET /v1/models`, use the same Relay key
in `x-goog-api-key` for each step. This is the
[Gemini Cache API](https://ai.google.dev/api/caching) for `generateContent`.
[Gemini 4 and the Interactions API](https://ai.google.dev/gemini-api/docs/caching)
do not support explicit cache resources.

1. `POST /v1beta/cachedContents` with an `Idempotency-Key` and
   `{"model":"models/MODEL_ID","ttl":"300s","systemInstruction":{"parts":[{"text":"LONG_CONTEXT"}]}}`.
   Supply enough text for the model's cache minimum, within its byte limit and
   the 4 MiB JSON limit. `cached_contents` lists the rates and their `tariff_revision`.
   `ttl` accepts 15 seconds to `cached_contents.max_ttl_seconds` (currently one
   hour), without leading zeros and with up to six fractional digits. Relay
   allows at most 16 active or potentially created resources per workspace.
2. Send `POST /v1beta/models/MODEL_ID:generateContent` with
   `{"cachedContent":"NAME_FROM_CREATE","contents":[{"parts":[{"text":"Summarize the context."}]}],"generationConfig":{"maxOutputTokens":512}}`.
   Do not repeat `systemInstruction`. `:streamGenerateContent?alt=sse` works
   only if the cache's original source qualifies for cached SSE. The model's
   `cached_contents.sse` describes at least one source, not every resource.
3. List `GET /v1beta/cachedContents` (`pageSize`, `pageToken`) or read
   `/v1beta/cachedContents/{id}`. Omit `pageSize` or send `0` for 16 items;
   otherwise use `1`–`1000`. Pass `nextPageToken` unchanged as `pageToken`.
   `PATCH` accepts `ttl` or `expireTime`;
   omit `updateMask` or match it to the field sent. `DELETE` removes the
   resource. Each mutation needs its own `Idempotency-Key`.

Relay stores metadata, not the prefix. The cache belongs to its key, model and
original inventory binding. It cannot move after a credential or proxy change.
Creation and storage appear separately from generation in `cache_storage`.
Extension bills only time beyond the prepaid expiry; shortening and deletion
do not refund it. Repeating an accepted mutation with the same key, path and
body returns `409` with the original `X-Request-Id`, without a second send.
A conflicting operation returns `409` without that ID. Read status using the
same API key in `Authorization: Bearer`, not `x-goog-api-key`. For a completed
create, recover the name from `data.cache_storage.name`.

The database operator sets `gemini_cache_sale_rates` for the published offer and
`gemini_cache_purchase_rates` for the exact supplier item and rate revision.
Record a fresh `gemini_cache_checks` entry for the workspace only after observing
the cache lifecycle and cache-backed generation on that binding. Mark `sse`
only after a successful cache-backed stream; ordinary JSON or SSE qualification
does not verify explicit caching.

#### Responses WebSocket

Use the [local HTTPS switches](README.md#local-https-qualification) for qualification
only. A loopback **bind** is not enough: `serve-text` also checks `public_origin`.
Use the [turn and recovery contract](../../docs/architecture/HOSTED_INGRESS.md#responses-websocket)
for client headers, SSE versus native upstream, continuation and lost replies.

Open sockets adapt to available memory and pressure, up to 2048 per process.
The SSE bridge retains up to 4 MiB of input per socket. Its separate process
budget follows the working window, socket ceiling and available memory, up
to 1 GiB. When the budget shrinks, existing checkpoints count against it
until replaced or released. A new parent may not fit.
For additional ceilings, edit `server.text_websocket_limits` in
[config.example.toml](config.example.toml) and restart `serve-text`.

Set `per_worker` to 1–2048 and `per_workspace` to 1–`per_worker`. Omit
`per_workspace` to use the worker ceiling. All keys in a workspace share
its worker-local limit. Idle sockets hold no inference
slot; active admissions use `server.limits` before the shared
dispatch limits. Upgrades have a separate authentication queue. Pending
checks cannot outnumber free socket places or the current working window.
On upgrade `429`, honor `Retry-After` and
reconnect with jittered backoff. Upgrading reserves no turn.

Size file descriptor and memory limits for both hops: a retained native
session uses a downstream and a provider socket on the worker, plus both
sides of the Caddy connection at the edge. Check [private metrics](OPERATIONS.md#private-worker-alerts)
under the expected traffic before increasing the cap. An open socket stays
on its original worker; a reconnect cannot restore its native parent.

WebSocket qualification is separate from JSON and SSE: the operator records
the observed feature and TTL combination in `text_websocket_checks`, keyed by
exact inventory item, purchase revision and workspace. A fresh check is
required at admission and at each send, even on an open socket.

### Funded image generation

The `serve-text` worker registers `GET /v1/images/models`,
`POST /v1/images/generations` and `POST /v1/images/edits` for a loopback
origin or a configured [private account link](SUPPLY.md#server-account-supply).
On a server domain without the link these routes return 404. With the link,
only eligible account offers can serve images. Configure the `relay_text`
edge, apply [inference grants](inference-grants.sql) and set the sale price in
Model rules. The following procedure is **only** for paid API sources in a
local tester scope.
Create a separate `CONNECT`-only login and apply [image operator grants](image-operator-grants.sql)
with `psql -v ON_ERROR_STOP=1 -v image_operator_role=relay_image_operator -f hosted/server/image-operator-grants.sql`.

With a saved source credential in the vault, an explicit source purchase limit
and the [outbound policy](#direct-https-outbound-approval), prepare the private
profile below. Use the currently approved tester scope, a fresh operation UUID,
the exact source revisions and reviewed amounts in microUSD. For direct HTTPS,
set `uses_proxy` to `false`. The loopback address and prices here are examples.

```json
{
  "operation": "<new UUID>",
  "scope": "<active scope UUID>",
  "source": "<vault source UUID>",
  "model": "gpt-image-2.6-sunburst",
  "endpoint": "http://127.0.0.1:9100/v1",
  "provider_revision": 1,
  "proxy_revision": 0,
  "uses_proxy": false,
  "price_micro_usd": 50000,
  "purchase_bound_micro_usd": 20000,
  "valid_for_s": 3600
}
```

Use the image operator database login and the existing vault configuration:

```sh
zenith-relay-hosted publish-image --profile PATH --vault-dir PRIVATE_DIR
zenith-relay-hosted withdraw-image --offer UUID
zenith-relay-hosted record-image-cost --attempt UUID --micro-usd AMOUNT
```

Publication requires a successful probe for each source, model, operation and
`preset`, with a fresh operation UUID, sale price and purchase bound for that
profile. Omit `action` for generation or use `"action": "edit"`; the edit probe
uses a synthetic 2048 × 2048 PNG, so the bound must cover input and output.
The probe decodes the result, checks its dimensions and binds the measured size
to the offer. An incompatible result does not qualify the preset.

| `preset` | GPT Image size | Gemini imageSize / aspectRatio | xAI resolution / aspect_ratio |
| --- | --- | --- | --- |
| `square` (default) | `1024x1024` | `1K` / `1:1` | `1k` / `1:1` |
| `landscape` | `1536x1024` | `1K` / `3:2` | `1k` / `3:2` |
| `portrait` | `1024x1536` | `1K` / `2:3` | `1k` / `2:3` |
| `square_2k` | `2048x2048` | `2K` / `1:1` | `2k` / `1:1` |

These are probe settings, not a support list. The [OpenAI guide](https://developers.openai.com/api/docs/guides/image-generation)
describes custom sizes for Sunburst, but the [generation](https://developers.openai.com/api/reference/resources/images/methods/generate)
and [edit](https://developers.openai.com/api/reference/resources/images/methods/edit) references
do not explicitly list 2.6 Sunburst under custom sizes. Qualify its 2K separately
for each operation. See the [Gemini size table](https://aistudio.google.com/docs/image-generation#aspect-ratios-and-image-size)
and [xAI Images REST reference](https://docs.x.ai/developers/rest-api-reference/inference/images.md)
for their provider settings.

Relay sends the reference inline to [OpenAI Images edits](https://developers.openai.com/api/reference/resources/images/methods/edit),
[Gemini `generateContent`](https://ai.google.dev/api/generate-content) or
[xAI Images edits](https://docs.x.ai/developers/model-capabilities/images/editing).
OpenAI and xAI sources end in `/v1`; Gemini ends in `/v1beta`.
The offer lasts 60–86,400 seconds, bounded by scope expiry.
Withdrawal stops new requests without restoring an older offer. Repeating the
probe's operation ID cannot send again.

The catalog defaults to generation and `square`. Filter by operation and
size, for example `?operation=edit&preset=landscape`. It lists the price and
measured `width` and `height` in pixels (omitted for pre-0135 square offers).
Send `model`, `prompt` and optional `preset` as JSON to `/v1/images/generations`,
or as multipart fields with one `image` file to `/v1/images/edits`. Both use
the Relay bearer key and `Idempotency-Key`. A completed image at the qualified
size settles the hold at the listed price; size mismatches are uncertain
outcomes with no automatic retry or substitution. Relay stores the receipt,
not the upload or output. After a lost response, reuse the operation key and
request inputs, including the preset, and check request status.
Purchase reserves are separate. Use `record-image-cost` with the probe operation
UUID or the customer request UUID only after confirming the supplier charge.
Exceeding the reviewed bound fences the offer.

### Direct HTTPS outbound approval

For an approved external source, add one `[[network.outbound_policy.text_sources]]`
entry to the private server config used by `qualify-text`, `publish-image` and `serve-text`.
Set `source` to the stored source UUID, `endpoint` to its exact HTTPS URL
ending in `/v1`, `/v1/chat/completions`, `/v1/messages`, `/v1beta`,
`/v1/interactions` or `/v1beta/interactions`, and `ipv4` to a reviewed public
address for that host.
Use the same endpoint in the profile. For direct access set `uses_proxy` to `false`.
The route uses port 443, validates TLS for the hostname and connects only to
that address; it does not resolve from DNS, follow redirects, or use environment
proxies. Private, special-use and known metadata addresses are rejected.
The deployment's egress firewall must also block locally routed and platform-only destinations.

For a proxied text source use the `proxy` table shown in the example config,
set `uses_proxy` to `true` and match the saved `proxy_revision`. Use a
canonical hostname and explicit non-default HTTPS port. The vault supplies
proxy authentication. Relay validates proxy TLS at its own public IP, asks
it to connect to the **numeric** supplier pin on port 443 and validates
supplier TLS inside that tunnel. No direct fallback, remote worker egress,
image or native supplier WebSocket route is enabled by this approval.
Local fixture proxies are unchanged. The observer saves both pins in PostgreSQL.

The same saved proxy shares an automatic concurrency window across sources.
It starts at four, capped at 128 or an optional lower `ceiling` (1–128).
Use identical settings for the same proxy host and port. An optional load
reading under **Connections → Proxies** shows current activity and measured
transfer rates, not a speed test. Small responses and token pauses do not
provide a bandwidth sample. A dash means no recent measurement. A sustained
drop in estimated aggregate throughput under load reduces the affected
destination's window. Two independent affected destinations can reduce the
shared window. Recovery is gradual; bandwidth pressure expires after a
minute without usable samples.

Before changing or removing a pin, suspend the affected listings and stop the
text workers. Restart them on the same updated config, then run a fresh
qualification with a new operation UUID before republishing on a new pin.
A mismatched route cannot dispatch. The worker can use a compatible approved
alternative or release the unspent hold.
With a non-loopback origin, only approved HTTPS routes can be used;
fixture loopback destinations and proxies are refused. Use only synthetic
fixtures until the provider, accounting and deployment gates in
the [Hosted design](../../docs/architecture/HOSTED_CONTRACTS_TARGET.md#design-decisions-that-must-not-be-guessed)
are satisfied for the intended route.

## Configuration and HTTP

Configuration is read at process start; unknown TOML keys are errors. `server.bind`
requires loopback and a nonzero port. `server.public_origin` is a fixed HTTPS
origin (HTTP only for loopback development). Optional `auth.admin_rp_id` must equal
its exact domain; first-owner setup requires it. Forwarded headers cannot change
either value. Do not use the development origin for a real service or expose
the development listener directly. See [name and logo](README.md#name-and-logo) for
`[branding]`. Connection limits are required: pool 1–64,
acquisition 100–30,000 ms, statement 100–60,000 ms, lock 100 ms up to the
statement limit. For example a zero pool or `mode = "live"` is rejected.

Set `[policies]` entries `terms`, `privacy`, `refunds` and `support` to reviewed
HTTPS pages for this operator. Omit any unpublished entry. Credentials, query
parameters and fragments are rejected. Relay displays links without fetching
those sites or supplying another operator's policies.

To let visitors read a document on `/legal`, add its approved public plain text
under `[policies.documents]` in the same TOML file. Use `terms`, `privacy` or
`refunds` and a multiline string for each. The 64 KiB limit applies to the
whole configuration. Text is served as written, without HTML or automatic
translation. If the matching HTTPS link is also set, the reader links to the
original. `support` remains a link only.

`GET /api/hosted/v1/public/config` lists the published document names in
`policy_documents` when present. `/legal?document=privacy`, for example,
requests only `/api/hosted/v1/public/policies/privacy`. Unpublished names
return 404. Neither the reader nor the support links require sign-in.

### Public model prices

Set `[public_pricing].enabled = true` to expose all active owner-published
text offers at `GET /api/hosted/v1/public/models`. The default is off. The
landing page filters the snapshot by model publisher and paginates it without
sign-in. `terms` contains the same active retail rates as the customer listing,
including cache reads, any priced writes for `protocol` and context overrides.
Each range inherits missing rates from the base. `rates` and `bands` retain
the input/output pairs for older clients. This does not
open registration or add customer grants. A draft, expired binding or withdrawn
publication does not appear.

The owner's custom model order takes precedence. Otherwise ranking counts
successful logical requests within the latest 8,192 requests
from the last 30 days, only for models with completions from at least three
workspaces. No counts or workspace data leave the server. When usage does not
rank a model, sort by the exact sum of its published input and output rates,
highest first. The model ID breaks ties.

The landing and signed-in Models pages compare base input and output rates
and a published context band when the reference starts at
the same input threshold and covers the whole band. Each comparison uses
the current rates for that band, never a base discount, cache charges or
scheduled prices.
With no official entry, a fresh exact standard price from the server catalog
can appear as **Catalog price**, without an official link.

For **Official price**, configure `[public_pricing.official."<exact-model-id>"]`
as in [config.example.toml](config.example.toml), after verifying the equivalent
official text rates in USD per million tokens. Set the source URL and an expiry
(Unix seconds). Optional `bands` list complete verified input/output pairs in
increasing `after` order, with the same source and expiry. A base pair alone
does not certify long-context rates. Expired entries hide the comparison instead of switching to
the catalog. Updating the reference does not change billing; only a confirmed
publication changes a tariff. Savings are calculated server-side for each
component, rounded down to a tenth.

### Owner economics

**Overview → Profit** shows posted usage debits minus credits at posting time,
less API purchases at claim time and the elapsed share of subscriptions. Top-ups
and holds are not revenue. Checks and failed attempts count only once. Unknown
purchase costs leave profit and margin blank; margin also requires positive
revenue. All time includes earlier financial events even without requests.

With **All models**, use **+** beside Profit to record a subscription once for its UTC month,
optionally against an account or an included partner connection. Each partner
appears once, even outside the pool. Its cost is not inferred from API prices.
Retry a lost acknowledgement with the same operation. Removing the account
preserves booked amounts. Editing an account's
reference cost does not book a payment. The chart apportions the payment evenly
over the month, rounding cumulative shares down to whole microUSD. A model
filter excludes these shared payments. The monthly economics API still returns
full booked amounts and separate outstanding costs.

### Public model status

With `[public_pricing].enabled = true`, the landing page links `/status`.
`GET /api/hosted/v1/public/status` follows the public text catalog automatically.
Publishing or withdrawing a model changes the next read without a restart.
An explicit `status_models = []` disables public status; an existing list of up
to 64 exact IDs restricts it to those publications in that order, even with
prices disabled. Omit the setting to follow public pricing.

A published model stays visible when paused or out of supply. A model pause
takes precedence; no eligible route means **Unavailable**. Otherwise the latest
completed [monitoring interval](#model-status) determines the state, or **No data**
if missing. A single supplier failure is not evidence of degraded service.
Only a matching observation provides a timestamp. Reads never send probes or
expose suppliers, workspace usage or private inventory.

Without a query the endpoint returns only current conditions. Add `?hours=24`
or `?hours=168` for publisher metadata and the same rolling UTC intervals as
the [customer status](#model-status) (48 half hours or 28 six-hour intervals).
Only completed observations from the current publication count. Availability
divides operational time by monitored time; coverage divides monitored time
by the selected duration. Incomplete intervals remain neutral. The public
reader never returns request counts, completion timings or cache statistics.

### Landing activity

The landing animation is illustrative by default. To publish approximate
activity, set `landing_activity = true` under `[server]` in the
[configuration](config.example.toml), and restart `serve`.

The level reflects accepted model requests in a rolling minute. Counts below
5 stay quiet; 5–19, 20–59, and 60+ show 3, 6, and 9 moving strokes. The server
shares one result for 15 seconds; an unavailable sample leaves the lines still.
No exact counts or breakdowns are published.

[openapi.yaml](openapi.yaml) defines the public read, routine owner calls and
separate local setup exchanges. Public config contains no installation ID, RP configuration,
wallet, source, role, or customer data. The control API never returns the SPA for
unknown endpoints. The production web build rejects incompatible responses;
development [preview fixtures](../web/README.md) are independent of the server.
