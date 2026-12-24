# Official protocol contracts

Before changing behavior, check the documentation and SDK types for the affected
endpoint, version, grant and transport.
Official sources define the upstream contract; Relay behavior belongs in
[Protocol adapters](../../../../docs/architecture/PROTOCOLS.md#protocol-adapters)
and the [Hosted inference spec](../../../../hosted/server/inference.openapi.yaml).
Use [acceptance.md](acceptance.md) for tests, not as evidence of upstream support.

| Protocol | Primary sources | Boundaries to verify |
| --- | --- | --- |
| OpenAI Responses | [API reference](https://developers.openai.com/api/reference/resources/responses/methods/create), [function calling](https://developers.openai.com/api/docs/guides/function-calling), [tool search](https://developers.openai.com/api/docs/guides/tools-tool-search), [streaming](https://developers.openai.com/api/docs/guides/streaming-responses) | Item ID versus call ID, namespaces, client versus server execution, terminal status, encrypted reasoning, continuation |
| OpenAI Chat Completions | [API reference](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create), [streaming events](https://developers.openai.com/api/reference/resources/chat/subresources/completions/streaming-events), [reasoning](https://developers.openai.com/api/docs/guides/reasoning) | Message/tool grouping, supported options, streamed argument fragments, requested usage chunks and finish reason |
| Anthropic Messages | [Messages](https://platform.claude.com/docs/en/api/messages/create), [streaming](https://platform.claude.com/docs/en/build-with-claude/streaming), [thinking](https://platform.claude.com/docs/en/build-with-claude/thinking), [tool use](https://platform.claude.com/docs/en/agents-and-tools/tool-use/overview) | Ordered content blocks, tool use/result IDs, signatures, stop reasons, input/output/cache usage |
| Anthropic Message Threads, native only | [Threads guide](https://platform.claude.com/docs/en/build-with-claude/message-threads), [beta Messages](https://platform.claude.com/docs/en/api/beta/messages/create), [API version](https://platform.claude.com/docs/en/api/migration-2026-10-21), [Python SDK v2.2.0](https://github.com/anthropics/anthropic-sdk-python/blob/v2.2.0/src/anthropic/resources/beta/messages/messages.py) | `thread` create/continue, `?beta=true`, fixed fields, owner/expiry, prompt-cache independence, terminal SSE and recovery codes |
| Gemini Generate Content | [API reference](https://ai.google.dev/api/generate-content), [Schema SDK type](https://googleapis.github.io/js-genai/release_docs/interfaces/types.Schema.html), [function calling](https://ai.google.dev/gemini-api/docs/function-calling), [thought signatures](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures) | Candidate/part order, function call IDs, native signatures, schema dialect, finish reason and usage metadata |
| Gemini Cached Contents | [Cache API](https://ai.google.dev/api/caching), [official service proto](https://github.com/googleapis/googleapis/blob/master/google/ai/generativelanguage/v1beta/cache_service.proto), [pricing](https://ai.google.dev/gemini-api/docs/pricing) | Resource model and owner, expiry-only updates, cached input tokens versus storage duration, and provider-specific availability |
| Input token counting | [OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count), [Claude Messages (2026-10-21)](https://platform.claude.com/docs/en/api/messages/count_tokens), [Gemini Developer REST (v1beta)](https://aistudio.google.com/api-reference/tokens/count-tokens) | Separate route verification; OpenAI returns `response.input_tokens`, Claude returns `input_tokens`, Gemini returns `totalTokens` |
| Gemini Interactions | [API reference](https://ai.google.dev/api/interactions), [SSE](https://ai.google.dev/gemini-api/docs/streaming), [stateless functions](https://ai.google.dev/gemini-api/docs/function-calling#stateless-function-calling), [legacy Python SDK v1.60.0](https://github.com/googleapis/python-genai/tree/v1.60.0/google/genai/_interactions/types) | Separate model-create route; model steps, call/result IDs, `previous_interaction_id`, terminal usage. Generate Content evidence does not establish an Interactions endpoint. |

## Conversion and transport boundaries

- **Reasoning display:** Messages [`adaptive`](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/thinking_config_adaptive_param.py)
  and [`enabled`](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/thinking_config_enabled_param.py)
  support `summarized`/`omitted`; this is independent of effort and budget.
  Compare [Responses `summary: "auto"`](https://github.com/openai/openai-python/blob/main/src/openai/types/shared_params/reasoning.py)
  and [Gemini `includeThoughts`](https://github.com/googleapis/js-genai/blob/main/src/types.ts).
  Do not enable thinking to set display, invent signatures, or discard hidden
  reasoning needed on the next tool turn. Chat has no portable summary control.
  Messages [`clear_thinking_20251015` with `keep: "all"`](https://platform.claude.com/docs/en/build-with-claude/context-editing)
  preserves history; it does not qualify pruning.
- **Schemas:** [structured output](https://developers.openai.com/api/docs/guides/structured-outputs)
  is not JSON mode. Responses `text.format.strict` defaults to false; the
  [function-tool default](https://developers.openai.com/api/docs/guides/function-calling#strict-mode)
  differs. Preserve best-effort tool schemas with explicit `strict: false`
  when lowering to Responses. Check Gemini's [MIME and schema variants](https://ai.google.dev/gemini-api/docs/structured-output)
  and [nested `generationConfig`](https://ai.google.dev/api/generate-content#v1beta.GenerationConfig)
  before declaring an option portable.
- **Stream and retry:** Responses [SSE `error`](https://developers.openai.com/api/reference/resources/responses/streaming-events)
  has top-level `code`, `message`, `param` and `sequence_number`, not a nested
  HTTP error body. [Socket reuse](https://developers.openai.com/api/docs/guides/websocket-mode)
  is not multiplexing or safe replay. SDKs may honor `X-Should-Retry: false`;
  it cannot prevent a new client request. [Token-rate limits](https://developers.openai.com/api/docs/guides/rate-limits)
  are not context or body limits; [Cloudflare 1010](https://developers.cloudflare.com/support/troubleshooting/http-status-codes/cloudflare-1xxx-errors/error-1010/)
  is not proof of invalid credentials.
- **Tool stops:** Messages [`pause_turn`](https://platform.claude.com/docs/en/build-with-claude/handling-stop-reasons)
  is a server-tool loop, not `max_tokens`. [Fine-grained tool input](https://platform.claude.com/docs/en/agents-and-tools/tool-use/fine-grained-tool-streaming)
  can end mid-JSON at its limit; incomplete calls are not executable.
- **Gemini:** keep Generate Content [Part signatures](https://ai.google.dev/gemini-api/docs/thinking#signatures)
  on their original parts, distinct from Interactions thought steps. Interactions
  `steps`/`step.*` differ from legacy `outputs`/`content.*`/`interaction.complete`;
  `thought_summary` adds a summary, `arguments_delta` appends a fragment, and
  `requires_action` is not terminal. [Interactions replay](https://ai.google.dev/gemini-api/docs/interactions-overview#server-side-state-management)
  preserves signed steps and request-scoped tools/settings. Separate thought
  and output usage.

## OpenAI model migrations

Check the [latest guide](https://developers.openai.com/api/docs/guides/latest-model)
against the requested version. Shared public API references:
[unchanged prefixes](https://developers.openai.com/api/docs/guides/keep-prefix-unchanged),
[reasoning](https://developers.openai.com/api/docs/guides/reasoning), and
[prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching).
Use the [acceptance matrix](acceptance.md#openai-migration-acceptance) and
[Desktop roadmap](../../../../docs/roadmaps/DESKTOP.md#model-provider-and-harness-compatibility).
Subscription entitlement and SIWC/Codex/BPS restrictions require their own evidence.

### Endpoint and parameter selection

Use the discovered model, grant and upstream endpoint, not a hardcoded family
rule. Check tiers, regions and retention for the exact model and organization.
Keep Responses `reasoning.effort` distinct from Chat `reasoning_effort`.
Client migration advice is not permission for Relay to rewrite a request.
Preserve supported intent or return a specific incompatibility.

**[GPT-6.3 Astra migration](https://developers.openai.com/api/docs/guides/latest-model/gpt-6.3-astra.md)**
(`gpt-6.3-astra`, checked 2026-12-12):

- Keep supported tools and fixed effort (`low`, `medium`, `high`, `xhigh`, `max`).
  The [model page](https://developers.openai.com/api/docs/models/gpt-6.3-astra)
  lists both Chat and Responses; verify tools for the selected endpoint.
- Pro (`reasoning.mode: "pro"`) and `service_tier: "ultrafast"` are unsupported.
  A client migrating a Responses request can omit `mode` and choose `fast` or
  omit the tier for the project default. Never make either choice silently.
- [Persistent reasoning](https://developers.openai.com/api/docs/guides/persistent-reasoning)
  is a separate Responses beta: `reasoning.experimental.persistent.deadline`
  is `"24h"`, the hosted `clock` tool is required and fixed effort must be absent.
  Do not inject a default effort or treat persistence as `max`.
- Qualify [audio input](https://developers.openai.com/api/docs/guides/audio-understanding)
  (`input_audio`) and [video understanding](https://developers.openai.com/api/docs/guides/tools-video-understanding)
  (`input_video_reference` with `video_read`) independently for each route.

**[GPT-6.2 Astra/Sol migration](https://developers.openai.com/api/docs/guides/latest-model/gpt-6.2-astra.md)**
(`gpt-6.2-astra`, `gpt-6.2-sol`):

- Chat Completions supports text; tool calling requires a Responses upstream
  and a qualified conversion for foreign client formats.
- For new integrations start with `medium`; clients migrating from `none` or
  `minimal` can choose `low`.
- Omit `temperature`, `top_p`, `logprobs` and `top_logprobs` from new Chat
  requests. In Responses, omit `temperature`, `top_p` and `top_logprobs`,
  and remove `message.output_text.logprobs` from `include`.

### Continuation without rewriting history

- Starting with GPT-6.2, Responses places top-level `instructions` after `input`.
  When authoring a new conversation, put reusable instructions in the first
  `developer` message at `input[0]` so they can be cached. Keep guidance for
  just this request in `instructions`. Do not move caller instructions when
  forwarding a request or replaying existing history.
- Preserve original messages, tool declarations/results, native item order and
  opaque reasoning. GPT-6.2 can discard reasoning after prefix edits, a model
  downgrade, or a change of end user/organization. Cache hits do not prove that
  reasoning survived; routing affinity does not authorize foreign-state replay.
- On supported Responses routes, append `configuration_update` for effort or
  structured-output changes, keeping the original request-level setting. Append
  developer-role `additional_tools` for new tools; use supported `allowed_tools`
  restrictions rather than rewriting historical declarations. Retain each update
  at its original position on subsequent turns. Do not invent a cross-protocol
  representation when the target cannot preserve these semantics.
- Append new developer instructions instead of editing earlier ones. Shorten
  tool outputs or resize media before their first send, never by silently
  rewriting previously submitted history. Provider-native compaction has its own
  reasoning-preservation contract; Relay's SIWC text-summary bridge and BPS
  preparation are not equivalent guarantees. For explicit
  [native compaction](https://developers.openai.com/api/docs/guides/compaction),
  omit `instructions` from `/responses/compact`, preserve the returned window's
  order, and restore configuration updates/developer-added tools as documented.
- Stateless/ZDR continuations replay complete compatible output, including
  encrypted reasoning, in order. `store: false` alone neither grants approved
  ZDR nor changes Relay's local retention policy.

### Cache policy, accounting and diagnosis

- On GPT-5.6 and later, use supported `prompt_cache_options.ttl` (`"30m"` by
  default, or `"12h"` for Responses) instead of migrating the older
  `prompt_cache_retention` field blindly. Older models retain their own contract.
  Preserve caller-selected modes, breakpoints and per-breakpoint TTL overrides;
  never opt a user into longer paid cache writes automatically.
  A minimum TTL is not a deletion deadline. A read does not restart a 12-hour
  lifetime; it preserves any later expiry and provides at least 30 more minutes.
- Explicit-only caching without an explicit breakpoint performs no cache reads
  or writes. The documented minimum is 1,024 visible input tokens for this
  model generation; older interval/rounding rules are not universal. Transport
  choice or a persistent socket alone does not guarantee cache reuse.
- Before GPT-5.6, a stable `prompt_cache_key` can influence cache routing; for
  GPT-5.6+ it separates accounting and is not needed for routing optimization.
  It never grants continuation ownership or proves a cache hit.
- Input reads and writes are distinct subsets of total input. For complete
  usage, ordinary input is `input_tokens - cached_tokens - cache_write_tokens`.
  Apply the evidenced model/tier rates to ordinary input, reads and each write
  TTL separately. Write prices are full component rates, not an extra fee on
  ordinary input; do not add the aggregate write count again after its TTL
  components. Missing counters or prices remain unknown, not free usage.
- Where supported, request an explicit comparison with
  `prompt_cache_options.comparison_response_id` and inspect
  [cache diagnostics](https://developers.openai.com/api/docs/guides/prompt-caching/diagnostics).
  Inspect `input_transformations` separately for discarded reasoning.
  Comparison is best-effort evidence, not proof of reasoning reuse. Keep this
  targeted and opt-in; never log raw input, signatures or provider bodies.

## Typed contract references

The first four SDK baselines were checked on 2026-10-23. The other links record
field-specific comparisons. Treat pins as evidence for those checks, not as
newest-version labels.

| Boundary | Source and revision |
| --- | --- |
| Responses events and completed reasoning | [OpenAI TypeScript](https://github.com/openai/openai-node/blob/4c11b87c3e5e4fcddeeffc85b55502b2296f49fd/src/resources/responses/responses.ts): take completed opaque reasoning from `response.output_item.done`, not the added item |
| OpenAI Python retry and call items | [Retry owner](https://github.com/openai/openai-python/blob/81792ff040a2ca2b70348163049d3d69d5ba95cf/src/openai/_base_client.py), [function-call item](https://github.com/openai/openai-python/blob/81792ff040a2ca2b70348163049d3d69d5ba95cf/src/openai/types/responses/response_function_tool_call.py) |
| Messages baseline | [Anthropic TypeScript](https://github.com/anthropics/anthropic-sdk-typescript/blob/bc9cbb0a5bce1d50f2589e556f7e81f7fcbc4aab/src/resources/messages/messages.ts) |
| Generate Content baseline | [Google Gen AI TypeScript](https://github.com/googleapis/js-genai/blob/0dd787c23d76139982d7acb01e3c99978f563007/src/types.ts) |
| Responses history: `in_progress` / `completed` / `incomplete` | [Input items](https://github.com/openai/openai-python/blob/44b1555aff1c22998c008c84400e7acce39fb928/src/openai/types/responses/response_input_item_param.py) and [reasoning](https://github.com/openai/openai-python/blob/44b1555aff1c22998c008c84400e7acce39fb928/src/openai/types/responses/response_reasoning_item_param.py) |
| Responses nullable output: message `phase`, reasoning `encrypted_content`, tool `caller` | [Responses output types](https://github.com/openai/openai-node/blob/17e0f08e83e2381efa075b1bbe9ed5eb7b63a6e1/src/resources/responses/responses.ts) |
| Responses input `additional_tools` requires `developer`, unlike the output type | [Responses input types](https://github.com/openai/openai-node/blob/e35205033764ec2a2adc7fc71f3d2df9b0ea8679/src/resources/responses/responses.ts) |
| Function vs. custom results: optional name and nullable ID vs. required ID and no name; `caller` changes execution semantics | [Responses result types](https://github.com/openai/openai-node/blob/bb024d41522d0b5a6b6c64055471111068811ccd/src/resources/responses/responses.ts), [async tools](https://developers.openai.com/api/docs/guides/async-tool-calling), [programmatic tools](https://developers.openai.com/api/docs/guides/tools-programmatic-tool-calling) |
| Incomplete tool argument strings | OpenAI Python [Responses incomplete item](https://github.com/openai/openai-python/blob/7db9d884c33b0d5ef252e9a4b6e7ae0bbd217e5b/src/openai/types/responses/response_function_tool_call.py) and [Chat argument validation](https://github.com/openai/openai-python/blob/7db9d884c33b0d5ef252e9a4b6e7ae0bbd217e5b/src/openai/types/chat/chat_completion_message_function_tool_call.py) |
| `X-Should-Retry: false` can override status-based retries | [OpenAI Python retry precedence](https://github.com/openai/openai-python/blob/553703e2d3db379a83e3ead9e40436b7a66f639e/src/openai/_base_client.py) |
| Chat roles, choice indexes, nullable limits, refusals, and function vs. custom selectors | [Chat types](https://github.com/openai/openai-node/blob/e9f788ebfb1b6e2f5aa59022eee3da202110390e/src/resources/chat/completions/completions.ts) |
| Messages roles, ordered blocks, signatures, stop reasons and tool choices (`none` has no parallel-use flag) | [Messages types](https://github.com/anthropics/anthropic-sdk-typescript/blob/ca50812ed769a40510bb2f9e5e232e95cdd376f1/src/resources/messages/messages.ts) |
| Messages inline systems: text-only, with exact route support; not a foreign developer role | [Placement guide](https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages), [system-message type](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/system_message_param.py) |
| Gemini Content roles, function-call identity, Part data oneof, calling modes/defaults | [Google SDK types](https://github.com/googleapis/js-genai/blob/177ee684ada5d2fd39450e88a9416b301eaa6ff4/src/types.ts), [Generate Content proto](https://github.com/googleapis/googleapis/blob/bc7e3baa28fbb223fa93782e130260fab8205bfc/google/ai/generativelanguage/v1beta/content.proto) |
| Attribution: opaque Messages `user_id`; Gemini `labels.safety_identifier` at the root with a 63-character lowercase label limit | [Anthropic metadata](https://github.com/anthropics/anthropic-sdk-python/blob/bcd55fe1d3f0f1240765f8cef04295b67337f55a/src/anthropic/types/metadata_param.py), [Google SDK Developer/Vertex serialization](https://github.com/googleapis/python-genai/blob/1d12358a1398b9a510ae8ba25dd31e746d8e9be9/google/genai/models.py) |

## Application profiles

See [Relay's profile contract](../../../../docs/architecture/APPLICATIONS.md#application-profiles)
for projection, admission and recovery.

- **OpenCode:** [Model configuration](https://github.com/anomalyco/opencode/blob/ba06ff9e0bf2dcefbbbc3a1d6094f3572d77c84e/packages/web/src/content/docs/models.mdx)
  merges built-in variants; omit an unsupported effort and OpenCode may add it
  back. Set `variants.<name>.disabled`. `Default` is no override, not an effort.
- **Claude Desktop:** [Third-party configuration](https://claude.com/docs/third-party/claude-desktop/configuration#models)
  defines `maxEffort` as a cap, not a sparse effort list. `modelCatalogUrl`
  requires Anthropic's signed catalog (`.raw-sig.json`), regardless of the
  `thinking.effort_options` parser. `inferenceModels[].behavesAs` (4.29.0+)
  names a real Claude identity, not arbitrary capabilities. Desktop 4.4212.0.0's
  `.vite/build/index.chunk-CUttgRYM.js` forwards it as `modelPicker.options`;
  recognized version-shaped IDs retain their built-in identity.
- **Claude Code:** [Pinned-model capabilities](https://code.claude.com/docs/en/model-config#customize-pinned-model-display-and-capabilities)
  and the effort actually sent are separate from Desktop's picker. Installed
  2.1.308/2.1.309 loopback tests preserved Opus 4.6 Max and Opus 4.7 Max/XHigh;
  the 2.1.309 Opus 4.6 XHigh control sent High with or without the alias.
  The direct fixture stays on loopback; the combined fixture checks canonical
  model, effort, one upstream send and one usage record per generation through
  in-process Relay with a synthetic upstream. Both versions passed `--tool-cycle`:
  one audited MCP lookup, matching result, and next answer on Messages, Responses,
  Chat and Gemini. Chat replays original reasoning text; Gemini uses a separate
  High case and replays original thought signatures. Fixtures use synthetic keys
  without permission bypass; the observer buffers SSE and stubs counts. This
  does not qualify Desktop handoff, sparse menus, providers, timing or counting.
  Run the intended installed version via [verification](../../../../docs/CONTRIBUTING.md#verification).

## Media, discovery and accounting

| Boundary | Source and distinction |
| --- | --- |
| PDF and images | [OpenAI PDFs](https://developers.openai.com/api/docs/guides/pdf-files), [Anthropic PDFs](https://platform.claude.com/docs/en/build-with-claude/pdf-support), Gemini Part/Blob types above. Preserve PDF bytes, not extracted text; file IDs stay provider-owned. URL support and citations are endpoint-specific. Gemini `displayName` is a label, not a citation ID. [OpenAI image `detail`](https://developers.openai.com/api/docs/guides/images-vision) defaults to `auto` when omitted; supported modes depend on the model. |
| Deferred tools | The Responses tool-search guide above separates `execution: client` (object arguments and paired `tool_search_output` catalogs) from hosted execution. A past call is not a current discovery grant. |
| Gemini native state | The Generate Content reference above distinguishes candidate `CONTINUATION` and `continuationToken` (replay exact `contents`) from `cachedContent` (provider resource and expiry). Neither is portable history. |
| Input measurement | [OpenAI](https://developers.openai.com/api/docs/guides/token-counting), [Claude](https://platform.claude.com/docs/en/build-with-claude/token-counting), [Gemini](https://ai.google.dev/gemini-api/docs/tokens). Instructions, history, tools and media can count; JSON bytes are not tokens. |
| Cache reuse and retention | [OpenAI prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching), [Anthropic prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching), [Gemini cache API](https://ai.google.dev/api/caching). Applicable OpenAI 30-minute and Anthropic 5-minute/1-hour prefixes can refresh on reads without creating new writes. Gemini explicit resources use expiry updates, not sliding reuse inferred from counters. Do not collapse mixed prefix lifetimes into the longest one. |

Public API docs do not establish ChatGPT account or Excel/BPS transport behavior.
Relay-local BPS argument frames inside `run_officejs.code` are not a provider
feature. Use the [BPS](../../relay-bps-development/SKILL.md) or
[SIWC](../../relay-siwc-development/SKILL.md) references for transport observations
and [implementations.md](implementations.md) for historical comparisons.
