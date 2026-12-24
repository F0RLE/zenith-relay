# Adapter implementation references

Start with [official contracts](contracts.md), then choose a comparison:

- Conversion and tool discovery: [CLIProxyAPI](#cliproxyapi) or [other converters](#other-converters-and-client-sdks).
- Admission, timing and quota: [Sub2API](#sub2api) or [Codex Proxy RS](#codex-proxy-rs).
- Native Codex/SIWC state: [OpenAI Codex](#openai-codex).
- Excel transport, stream limits or metadata: [BPS snapshots](#bps-transport-comparisons).

These pins, release labels and licenses record past reviews, not current versions,
provider guarantees or model-quality evidence. Relay's changes were independent;
check file-specific licensing and attribution before reusing anything. A client
serializer's omissions or a proxy's retry policy do not define Relay behavior.

Use the [Relay contract](../../../../docs/architecture/PROTOCOLS.md#protocol-adapters)
and [acceptance matrix](acceptance.md). Keep the shared codecs and volatile
conversion store; Hosted native bindings have their own
[server contract](../../../../hosted/server/EXECUTION.md#gemini-text-continuation).
Do not chase parity with paid external judging, identity or TLS spoofing,
credential mixing, or replay after unknown execution.

## CLIProxyAPI

`router-for-me/CLIProxyAPI` (MIT).

- **Translator registry (2026-10-23):** `d946c4fba6fc9a5cfbca1f3d85184d62ad2fb683`
  (earlier `091ff27f31285ec4fd1dd5823b44f7f51fb8f48b`), `sdk/translator/registry.go`.
- **Dispatch and Interactions (2026-10-24):** `8289ec4c71ad914d0612c2776352b76ba3d355a6`,
  `internal/translator/`, `sdk/cliproxy/session/`,
  `sdk/api/handlers/gemini/interactions_handlers.go`, `sdk/cliproxy/{service_executors,watcher}.go`.
  Compare translator fixtures, soft opening-prefix affinity and native Interactions.
  Keep runtime publication and metadata-only foreign connectors, not a separate
  LCP/Merkle store or plugin loader.
- **Tool identity, usage and compression (2026-10-31):** `v8.0.48` and main
  `dbb706215a3afd2f0ea3c96482d4233856466caa`. Legacy search IDs:
  `90c447d3a8727d115aa7552ec93ce023736ed492`, `internal/runtime/executor/helps/codex_input_ids.go`,
  `internal/translator/gemini/openai/responses/gemini_openai-responses_tool_search.go`.
  Inline Messages tools: `12d97cfe196be266b45f4f7e0cc394c9fdc2e099`,
  `internal/translator/{codex,openai}/claude/*_claude_request.go`; usage: PR #7074.
  The `16c6b4bd8c033b770ebd432d1b39fe53e61d1ee2` compression-context comparison
  (`internal/api/response_compression.go`) did not justify changing Relay's bounds.
- **Generation versus compaction limits (2026-11-04):** `v8.0.53` at
  `01b24f1f95dc9b309765212c52b25b25e005ff01`, `internal/runtime/executor/codex_executor_request.go`,
  `internal/translator/codex/openai/responses/codex_openai-responses_request.go`.
  Preserve native HTTP/WS generation limits without changing legacy compact fields;
  synthetic cases cover refusal without replay and terminal refresh fencing.
- **Deferred tools and cooldown (2026-11-10):** `v8.0.64` and
  `374056f28bfaa6b7582a82cba9f8ca84868f642e`, `internal/translator/codex/claude/codex_claude_request.go`.
  Append developer `additional_tools`, including in SIWC, without rewriting the initial catalog.
  `098af7d54309c488d9e1a7c5a1c807302df8f131`, `sdk/cliproxy/auth/conductor_cooldown.go`,
  informed canonical-model cooldown checks after alias resolution.
- **Weighted routing and first WebSocket heartbeat (2026-11-11):** `v8.0.66`,
  main `fa11a573b252b30256bef4de952a95feee3c8c9d` and heartbeat
  `46d48eb5af062dda4e2d79ceeefedfde3f6917ba`; `sdk/cliproxy/auth/selector_weighted.go`,
  `internal/runtime/executor/codex_executor_request.go`,
  `internal/runtime/executor/helps/{cache_helpers,derived_session}.go`.
  Relay bounds eligible-pool debt to 32 rounds and starts heartbeats before
  the first request. Anthropic fallback/iteration evidence informs serving-model
  diagnostics, not fallback injection or replay. Scoped cache keys and affinity
  are not cache-residency evidence. Do not derive a global provider key from an
  API credential or infer SIWC retention from Meta transport.

## Sub2API

`ranxi2001/sub2api` (LGPL-3.0).

- **Quota, HTTP/2 and buffering (2026-11-15):** through `v2.21.2` and later
  `production` `e90811e27bc442763a496027f935a7bb1fb4396b`;
  `backend/internal/service/openai_disable_scheduling_429.go`,
  `backend/internal/service/openai_stream_read_error.go`,
  `backend/internal/pkg/httputil/body_budget.go`. Isolate malformed quota windows
  and retain typed HTTP/2 reasons. Bound reads before buffering, not model context;
  do not adopt lossy history recovery, account search or unsupported service tiers.
- **Page context and stream closure (2026-11-10):** `v2.20.3` at
  `d42bb4fc4b3eef9821994b4ad170d4eb881eca95`,
  `backend/internal/handler/openai_codex_page_context.go`,
  `backend/internal/service/{openai_sticky_compat,openai_ws_sse_incomplete}.go`,
  `backend/internal/service/basispoints/function_code_transport.go`,
  `docs/openai-agent-continuation.md`. Narrow page envelope, revision-fenced
  affinity writes, branched BPS arguments, and control-only close without losing
  native continuation ownership.
- **Renewal, catalog and image wait (2026-11-08):** `v2.20.0` at
  `6df0cd5bb0ce4d774d34004008f9dd661d236468`,
  `backend/internal/service/{oauth_refresh_api,token_refresh_service,gateway_forward_as_chat_completions}.go`,
  `frontend/src/composables/useModelWhitelist.ts`. Preserve rotated credentials
  at expiry, fence catalog deltas and keep extended image header waits opt-in.
- **BPS adapter and Codex handoff (2026-10-23 baseline):** `v2.17.0` at
  `7c6851cae25518f6e8e2541fc5394aad7c3c426c` (earlier `05fa22f8f977b3c591712a2cecec09e42308f724`);
  `backend/internal/service/basispoints/{tool_images,history_messages,stream,structured_output}.go`,
  `backend/internal/service/basispoints/{history_messages,request,tools}.go`,
  `openai_request_scoped_403.go`, `ratelimit_service.go`. Compare narrow handoff
  fields, internal WS refusal and Cloudflare 1010; echoed input is not evidence.
- **Observable timings and identities (2026-10-30):** `production`
  `ec007920de042797299fc7cf2c034ad24c136462`, `backend/internal/pkg/requesttiming/{http,account_connection}.go`,
  `backend/internal/service/{openai_codex_snapshot_contract,session_id}.go`,
  `openai_ws_forwarder_ingress.go`. Record decoded-body, SSE JSON and meaningful
  output offsets without inventing decompression/DNS/TLS phases or adding probes.
- **Capacity and refresh precedence (2026-10-29):** `production`
  `12a49ef4ef6a2f116389701ac8f1fe620f27bbf5`,
  `backend/internal/service/{openai_gateway_upstream_errors,credential_operation_failure,priority_observation}.go`.
  Compare typed rejection, refresh errors and latency without changing retry or EWMA policy.
- **Header wait and declarations:** `production` `974a47f2ed722798566727a342df1eab3140dc94`,
  under `backend/internal/service/`: `openai_gateway_chat_completions.go`,
  `openai_upstream_session_error.go`, `openai_http_phase_guard.go`, `basispoints/unknown_tool_repair.go`.
  Bound declarations and opt-in header wait; do not infer network upload completion
  from reqwest or repair results by replaying executable tools.
- **Route health:** `v2.16.0` at `5f779474d89a37953bda6e15f3df5a59921a0f21`,
  `backend/internal/service/priority_error_rate.go`. Compare account/model/endpoint
  isolation and peer cancellation, not another scoring engine.
- **Quota owner and ciphertext:** `v2.15.0` at `8b36fe7d647c28e8189147c6bfce52a41b6e26db`,
  `backend/internal/service/{ratelimit_service,openai_siwc_errors,openai_encrypted_content_locator}.go`.
  Compare forwarded quota ownership, typed eligibility and unique ciphertext locators.
- **Error scope and keepalive:** `v2.14.0` at `f3f72fa9893b7cc7ba76b32a59748ef84ee1004c`,
  `backend/internal/service/{openai_gateway_upstream_errors,openai_upstream_session_error,openai_siwc}.go`,
  `backend/internal/service/basispoints/structured_output.go`, `docs/responses-stream-keepalive.md`.
  Compare opaque metadata, schema checks and waiting-stage heartbeats; prompt-only
  validation is not native strict output.
- **Transport and schema diagnostics:** `v2.12.3` at `7cf8892c1d20cab786736e524cba983d80938fe8`,
  `docs/gateway-transport-diagnostics.md`, `backend/internal/service/basispoints/tool_schema_diagnostics.go`.
  Separate ingress/egress observations and redact schema errors.
- **Compact tool catalog:** `production` `6bc2eb2ffe858c60f1bd600c53683b66ae3cc1c6`,
  `backend/internal/service/basispoints/catalog.go`, `docs/bps-{compact,dynamic}-tool-catalog.md`.
  Prefer current definitions over history; local discovery is not native deferred search.

## OpenAI Codex

`openai/codex` (Apache-2.0).

- **Payload and persistence (2026-10-23 main):** `970111f6cb62cc02fe36a82ea7d71b37a2889c97`;
  `codex-rs/core/src/context/world_state/top_level_tools.rs`, `codex-rs/codex-api/src/common.rs`,
  [client](https://github.com/openai/codex/blob/970111f6cb62cc02fe36a82ea7d71b37a2889c97/codex-rs/core/src/client.rs),
  `codex-rs/core/tests/suite/request_compression.rs`. Incremental tools are
  Responses-Lite-specific; compression is Codex-backend-specific.
  Also compare acknowledged recording (`codex-rs/rollout/src/recorder.rs`),
  prepared images (`codex-rs/utils/image/src/lib.rs`), catalog signals
  (`codex-rs/models-manager/src/manager.rs`, `codex-rs/codex-api/src/sse/responses.rs`)
  and backend timings (`codex-rs/otel/src/events/session_telemetry.rs`).
  Relay keeps its SQLite and refresh owners and caches attachment digests/IDs, not image bytes.
- **Post-dispatch context and diagnostics (2026-10-31 main):** `67f0994b532b8740f14b5b738af7b7b2a915b1d6`.
  Released output retention `d93071fae87f73ba1d251ebb3808773f18f0b77a` and prompt
  lifetime `04e365c698b94651b6ea7e3b3af5c1dd697bd30c` informed BPS response context.
  Cancellation `f276b82185f021e7b8d532a3851413bc79a67594` was main-only at review.
  Network diagnostics stay read-only (`939f5decb264`) and redacted
  (`b538d2b340aee571fa1a81989cafb41f9d35b013`).
- **Session budget and auth changes (2026-11-04 main):** `3abe09d017c0f68df363bcbd19d49fa0278c3588`.
  `0ed9d6fa4bc10607fed02295d788f45005d5b20d` (`codex-rs/codex-api/src/error.rs`,
  `codex-rs/codex-api/src/sse/responses.rs`) and `dec38fc9bb8304f3e34d00d7cee77f5c0488584f`
  informed structured refusal and scoped authorization diagnostics. HTTP-to-WS
  recovery was reverted (`44604499214999fd863013ab85947a6cb9283391`) and is not adopted.
- **SIWC replay (2026-11-11 and 2026-11-12):** `340a18ed7cd0aea3bc218838d9ac1f0f30efb1ac`,
  `codex-rs/protocol/src/models.rs::ResponseItem::Reasoning` and
  `should_serialize_reasoning_content`. Compare omitted completed status and
  absent/`null` reasoning content without rewriting the wire or relaxing
  ciphertext, identity or other fields. Synthetic WS checks cover idle frames,
  lifecycle bounds and tool continuation, not upstream retention.

## Codex Proxy RS

`zyycn/codex-proxy-rs` (Apache-2.0).

- **Identity and headers (2026-10-23):** `e033e21994d08e86d4df71cf5c72e374a7a09987`
  (earlier `1280c437b4376518130455bcc63e844c845f8852`),
  `backend/crates/providers/openai/src/{request_identity.rs,transport/headers.rs}`.
- **Image quota, catalog and renewal (2026-11-10):** stable `v3.44.0`
  (`c622f08`, released 2026-11-09) and unreleased main `e079ba6e4bb1786f5d38dac4d095588d74f53c8c`,
  `backend/crates/providers/openai/src/credential/catalog.rs`, provider
  `{execution,failure,live,observation}.rs`, PRs #657, #667, #669.
  Separate image headers from text quota and record observed failures. Fence
  catalogs by credential/plan/inventory, retain fresh reauthorization quota,
  and keep weekly resets opt-in. Private consume selects credits; keep reserve
  and principal checks and bounded, non-replayable redemption.
- **Native search and interrupt (2026-11-03):** `v3.39.1` at
  `12c32fcdecb29da4e44a21bb33fbbf2aaf6a166d`,
  `backend/crates/providers/openai/src/compat/search_tools.rs`,
  `backend/crates/gateway-api/src/openai/responses/websocket/interrupt.rs`.
  Keep error-response turn-state provenance and initial WS search declarations;
  reject unsupported interrupt without cancelling an HTTP fallback.
- **Desktop diagnostics and WS setup:** `v3.30.2` at `76291f448cdf1d1da2027da32b7c949deb998c7a`,
  `frontend/src/views/usage/components/DiagnosticsDownloadButton.vue`,
  `backend/crates/gateway-host/src/retention.rs`,
  `backend/crates/gateway-host/src/outbound/websocket.rs`. Bound report retention
  and protect report privacy; fallback is restricted to proven pre-execution failure.

## BPS transport comparisons

Default-branch snapshots inspected on 2026-11-01 unless noted:

- [ranxi2001/sub2api](https://github.com/ranxi2001/sub2api/tree/3c88bd92e569bd697e8ee77b4315f17d4f24e3fb),
  LGPL-3.0 `LICENSE` and adapter `NOTICE.md`; `backend/internal/service/basispoints/{stream,progress_timeout}.go`,
  `docs/bps-stream-progress-timeout.md`. Upstream read progress is not a comment
  or downstream wait; Relay does not regenerate to correct a tool call.
- [2han9wen71an/cpr-plugin-oai-basispoints](https://github.com/2han9wen71an/cpr-plugin-oai-basispoints/tree/bdb5302beacbe09c227bcc978ae56809e02beaf9),
  MIT `LICENSE`; `backend/src/upstream.rs`. Body bounds exposed Relay cases for
  coalesced tails, partial usage and resumed fragmented SSE scans.
- [hloolx/codex2api](https://github.com/hloolx/codex2api/tree/2caf579bc1e47905f5260ccfa3982b586a6d76a0),
  `proxy/basispoints_transport.go`, `README.md` (declares MIT; no root license text
  found). Do not adopt disabled timeouts.
- [zhu961212/sub2api-oai-basispoints](https://github.com/zhu961212/sub2api-oai-basispoints/tree/7c6a0132d94301778d8fe4e87dad5dff919f0c53),
  `docs/CACHE-PREFIX-2026-09-30.md` (no license found for fork code). Stable
  prefixes and replay do not override current permissions or justify unbounded storage.
- [JaxsonWang/cpa-plugin-oai-basispoints](https://github.com/JaxsonWang/cpa-plugin-oai-basispoints/tree/a5f698da41ed4d33eb1fe532116a96383e1df821),
  MIT `LICENSE`; `docs/credentials-and-protocol.md`, `internal/basispoints/protocol.go`.
  Compare metadata and fixed encoding without treating its format choices as BPS limits.
- **Historical asset:** `assets/x-square-CXmFY5vk.js`, SHA-256
  `87e120bee63d76f1204afd0a1b28b0e22adf6859aca716ecd917df2707b35fe8`;
  observed transport-owned metadata, not a public endpoint contract.

Synthetic BPS terminal/budget regressions cover both model-guard settings;
transport comparisons do not qualify authenticated generation.

## Other converters and client SDKs

Baseline revisions and licenses were checked on 2026-10-23; earlier pins and
additional New API revisions identify prior comparisons.

| Source | Inspected revisions and files | Comparison |
| --- | --- | --- |
| QuantumNous/new-api (AGPL-3.0) | `33c61a24234aa20cb10e8a644304322c476361de`, earlier `ba0e478e061ee0c824922d89c05620de878103cf`; `relaykit/relayconvert/{request_registry,response_registry}.go`, `relaykit/dto/reasoning_state.go` | Conversion registry and reasoning state |
| New API | `09109ec315a5086366f94bcce00f177ec831dbe1`; `relay/channel/openai/relay_responses.go`, `relay/helper/stream_scanner.go` | Terminal and usage observation |
| New API | `d032204733db31208f10bac118b6e683aab3bf29`; `relaykit/relayconvert/internal/claude_messages/to_oai_responses_req.go`, `relaykit/dto/claude.go`, Responses-to-Messages JSON/SSE converters | History, metadata, thinking and deferred tools |
| router-for-me/EasyCLIProxyAPI (MIT) | `1d5198eb672a0e0e3257a275bd2b9e42951dbdeb`, earlier `74ef3e16ab347161c7dbb7bddb531b0a3b950770`; `src-tauri/src/core_runtime.rs` | Desktop runtime wrapper |
| lidge-jun/opencodex (MIT) | `3d9ba72aa5b04b4bbea5a2871a181942afa720e7`, earlier `33b321853aff76045617824793cc7cbc1d4084e7`; `src/responses/reasoning-envelope.ts`, `src/adapters/openai-chat/tool-name-registry.ts` | Reasoning carrier and reversible tool identity |
| vercel/ai (Apache-2.0) | `1bf6d85bfc0b395194e1a7aa79d0057b0c74a75a`, earlier `ba05943b69ad070558bb5bc912da99ec66d7d263`; `packages/openai/src/responses/convert-to-openai-responses-input.ts` | Responses input serializer |
| IuCC123/CLIProxyAPI-Rust (Unlicense) | `b07936ba6b1a9faf557af44575f7d982f38636b0`, earlier `7a3c8c2e017fafe9a3dc9a72dba5697feffcb992`; `src/{ir,sse}.rs`, `src/formats/claude.rs` | Portable IR and framing |
| jeremychone/rust-genai (MIT OR Apache-2.0 in `Cargo.toml`) | `7f221f150bcf4d8063f654e70ecf64cb5fbfe13a`, earlier `092bc0ff53c203454f23393cac5825cfb1943a06`; `src/chat/{tool/tool_call,chat_request}.rs` | Outbound tool-call and request types |
