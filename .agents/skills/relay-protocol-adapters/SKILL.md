---
name: relay-protocol-adapters
description: Review or repair Relay native forwarding, API conversion, or conversation continuation. Excludes UI-only changes and production Zenith routing.
---

# Relay protocol adapters

Preserve the client contract at the selected upstream. For changes to
conversation conversion, qualify text, tool call, tool result, and the next
assistant response. For a native read, image or stream change, test the
affected operation and transport instead.

Follow the official provider contract workflow in
[CONTRIBUTING.md](../../../docs/CONTRIBUTING.md#api-and-protocol-references).
Use the affected [PLANNING.md](../../../docs/project/PLANNING.md) contract;
consult [ROADMAP.md](../../../docs/project/ROADMAP.md) when the task concerns
unfinished capability or acceptance, not as a prerequisite for every fix.

## Trace the failing contract

- Identify the ingress (Desktop or Hosted), operation, selected upstream,
  requested features, and JSON, SSE or WebSocket behavior. Endpoint support
  requires route evidence; model groups supply preferences.
- Follow source resolution, request preparation, response conversion, and the
  next request containing tool results. For Desktop API sources, start with
  [wire capabilities](../../../crates/relay-core/src/sources/wire.rs) and
  [dispatch](../../../crates/relay-core/src/protocol/adapter/contracts/source.rs).
  Preserve native extensions on native routes; use the shared
  [portable model](../../../crates/relay-core/src/protocol/adapter/translation/model.rs)
  on converted routes. Derive coverage from dispatch and tests, not a fixed count.
- For Hosted, compare the
  [inference OpenAPI](../../../hosted/server/inference.openapi.yaml) with
  [native preparation and stream readers](../../../crates/relay-core/src/gateway/hosted/)
  and the [server inference handlers](../../../hosted/server/src/inference/).
  Check each operation's admission, public errors and terminal capture before
  borrowing defaults from Desktop or another endpoint.
- Read the exact endpoint's [official contract](references/contracts.md) first.
  For undocumented account transports, mark observed behavior explicitly.
  OpenAI model upgrades also use the maintained
  [migration contract](references/contracts.md#openai-model-migrations), including
  endpoint-specific tools, append-only updates, reasoning and cache-write usage.
  Use [implementations.md](references/implementations.md) only for a targeted
  implementation comparison; record its inspected SHA and file paths if used.
  For BPS-specific source discovery, use
  [BPS development](../relay-bps-development/SKILL.md); public Responses docs
  alone do not specify that account transport.

## Adapt in the owning layer

Reuse Relay's existing adapter contracts, continuation store, and stream state
machines. Consolidate conflicting rules at their owner instead of adding a
third conversion engine or a repair branch keyed by a harness or model name.

Keep these distinctions explicit:

- A response item ID and its tool `call_id` are different identities. Preserve
  call/result associations, tool kind, namespace, declared name, and argument
  fragments. If names require aliases, make the mapping reversible and reject
  collisions. Do not invent a missing name or turn an orphan result into text.
- Preserve schema constraints, tool-choice semantics, and parallel-call policy.
  A conversion that cannot preserve a requested feature needs a specific error,
  not a silent switch to `auto`, disabled thinking, or a weaker schema.
- Provider ciphertext and signatures remain opaque. Decode only a
  Relay-owned carrier, if one is used, and unwrap it before native forwarding.
  Decoding a carrier is not decrypting OpenAI reasoning. Never translate a
  foreign blob into an Anthropic or Gemini signature.
- Replay native blocks in order with the original route and credential identity.
  For shared conversion, trace
  [bridge](../../../crates/relay-core/src/protocol/adapter/contracts/bridge.rs),
  [volatile store](../../../crates/relay-core/src/protocol/adapter/store.rs), and
  [continuation](../../../crates/relay-core/src/protocol/adapter/translation/continuation.rs).
  Distinguish saved native state from supplied history and foreign opaque data.
  Keep the shared `AdapterContinuationState` and `AdapterContinuationStore`;
  do not reintroduce protocol-specific aliases or stores for the same state.
- Hosted [Gemini continuation](../../../hosted/server/README.md#gemini-text-continuation)
  persists a bounded, keyed binding in PostgreSQL, not the token or request body.
  Resume only on its eligible original route; this is not WebSocket recovery.
  [Responses cache affinity](../../../hosted/server/src/inference/cache_affinity.rs)
  is only a worker-local preference among eligible routes, not continuation
  ownership. Do not use it to repair a missing owner.
- Use documented synthetic-history sentinels only for synthetic history. Real
  response roundtrips require their original native state.
- Distinguish completed, incomplete, and invalid streams. Preserve known usage
  after interruption and avoid duplicate output or tool calls. Continuation
  replay does not make an unknown execution safe to retry.

Use native forwarding when the selected route supports the requested contract.
For converted routes, retain the original provider state separately from the
portable text/tool representation.

## Establish acceptance

Use [acceptance.md](references/acceptance.md) for the affected protocol pair.
Inspect existing coverage first; run or extend checks only within task and
harness permissions. Use synthetic conversations and signatures, never real
prompts, credentials, or captured provider bodies.

Report the reference revisions, adopted behavior, intentional differences,
and checks actually performed. Distinguish static review, automated checks,
and live provider acceptance. Preserve source attribution and applicable
license notices when copying or adapting code.
