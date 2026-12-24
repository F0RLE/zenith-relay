# Protocol acceptance

Apply these cases to the affected ingress, operation and client/upstream pair.
Distinguish native forwarding from conversion, and JSON, SSE and WebSocket
where applicable. Desktop and Hosted advertise different operations; use the
actual route matrix, not a list of protocol names.

## Minimum conversation cycle

| Case | Required observable behavior |
| --- | --- |
| Plain text | Preserve instructions, roles, text, and the request's supported generation options. |
| One function call | Return the declared tool name, stable call ID, kind/namespace, and complete arguments. |
| Tool result and next turn | Associate the result with its original call and return the next assistant response without losing provider state. |
| Two parallel calls | Keep both calls and results distinct, preserving their grouping and metadata. Respect the requested parallel-call policy. |
| Mixed text, reasoning, and calls | Preserve block order and opaque state; do not reconstruct signed blocks from a summary. |

Exercise `previous_response_id` or `previous_interaction_id` and full-history
replay where supported. Omitting a response ID must not silently discard state
or duplicate historical calls.

## Tool and streaming boundaries

- Validate roles using the incoming protocol, including Gemini's omitted-role
  default. Initial system attachments after the first user message must reach
  the target's system field in instruction order, with user-content order intact,
  and survive JSON/SSE tool continuations. Do not reinterpret a foreign role or
  move an instruction past an earlier assistant turn into the initial prompt.
- With explicit Messages `interleaved_system` support, retain system groups at
  their original positions through JSON/SSE tool continuations. Check leading
  instructions, consecutive groups, after-tool-result placement, missing/negative
  route evidence, and reference exclusions. Invalid placement and nonleading
  developer roles must not be repaired by hoisting or ordinary user text.
- Nullable or alternate token-limit fields must not erase an explicit limit.
  Conflicting non-null limits need a named error instead of an arbitrary winner.
- Gemini Parts retain one data payload. Reject conflicting content, malformed
  supplied call IDs/arguments, and unrepresentable function-name restrictions;
  preserve documented defaults for omitted calling modes and empty name sets.
- Replay Chat refusals through the next user turn, covering both the top-level
  field and content parts, duplicate/conflicting representations, and assistant
  role restrictions. Unrepresentable participant names must not disappear.
- Separate a Responses output item ID from `call_id`. Verify result matching
  after aliasing, namespace conversion, and any required provider-ID mapping.
- Cover repeated identity fields, late ID/name metadata, fragmented arguments,
  interleaved calls, and a call with no final name. A completed call cannot be
  dispatched with an invented name, conflicting identity, or malformed arguments.
- Preserve function/custom-tool semantics and schema constraints. Unsupported
  hosted tools, structured outputs, or tool-choice modes need a named error
  rather than removal or weakening.
- Cover custom results as text and typed content lists, including media and
  literal JSON-looking text. Reject unrepresentable content without removing it.
- Preserve execution semantics: unexpected async/program callers or namespaces
  cannot become direct calls during conversion, including late stream metadata.
  Matching native Responses must retain those fields without this conversion guard.
- Require consistent event/block/item order and one terminal outcome. An EOF,
  error, or output limit is not successful completion. Preserve reported usage
  even when output is partial.
- Converted Chat/Messages tool stop reasons require a call; their ordinary
  stop reasons cannot turn a tool invocation into a successful text-only turn.
  Check JSON and SSE, retaining the native routes' original wire contract.
- Required/named tool choices reject a normal text-only completion, not a valid
  refusal or output limit. Cover positive calls and negative JSON/SSE responses
  for the affected conversion directions; never regenerate automatically.
- Removing a deferred tool from client-search results prevents another call,
  including after historical use. Keep the old call/result replayable; only
  current discovery or explicit tool choice can expose it again.
- Check that duplicate terminal events and reconnect/replay handling do not
  execute a tool or emit its result twice.
- Native JSON preserves ordered schema properties, annotated union branches,
  unknown extension objects, and arbitrary-precision numbers through actual
  parsing/preparation/serialization. Body whitespace is not an invariant.
- Native HTTP and WebSocket requests retain all permitted repeated list-header
  values, but never local credentials or Connection-nominated extensions.
  Ambiguous session/state singleton headers must not reach the upstream.
  For successful SSE/WebSocket forwarding, compare original payload bytes,
  including CRLF, comments, event/id/retry fields, text/binary frames, unknown
  valid events, exact numbers, and split UTF-8/chunk boundaries. Where a complete
  event is terminal, do not wait for a trailing [DONE], transport EOF, or an
  optional LF after the terminal CR blank line. Keep Gemini's late-usage and
  continuation handling distinct from those termination rules.
- Root-session hints can share soft account affinity across child threads;
  thread contexts remain distinct. Malformed/oversized metadata must not
  override a valid fallback. Explicit cache keys remain stronger, scoped by
  local key and model. None of these hints grants opaque continuation ownership.

## Reasoning and route ownership

- Messages thinking display: JSON/SSE `omitted` hides only public summaries,
  keeps effort/budget and usage, preserves contiguous visible block indices,
  and replays original opaque state after tool results. `summarized` keeps the
  ordinary visible representation; malformed controls and foreign signatures
  fail. Exact keep-all context edits retain history without enabling pruning.
  Include Chat's `reasoning_content` / `reasoning` aliases through the next tool
  result: both JSON and fragmented SSE preserve private portable reasoning in
  the scoped checkpoint even though the client never receives its thinking text.
- Gemini thought inclusion: cover true/false/null and malformed booleans, flag-only
  requests, exact effort/budget, disabled and known non-reasoning models. Run both
  visible and hidden JSON/SSE tool cycles on the supported targets, checking original
  signatures, result contents, next answer and usage. Display-only omission must
  not enable thinking; unsupported summary generation needs the Gemini parameter.
- PDF input: preserve base64 bytes and representable labels, reject a filename
  when converting to Interactions, and
  retain PDF tool-result IDs on Responses/Messages. Keep supported HTTPS URLs
  unchanged without Relay downloads. Native file IDs, citations/context and
  rendering controls must never silently degrade during conversion.
- Client tool search: query, native client call, paired catalog result, loaded
  function call/result, then final answer in JSON/SSE. Cover namespaces, deferred
  schemas, forced choice, both continuation modes, wrong result kinds and no
  duplicate schema text in the foreign model's conversation.
- Native Gemini continuation: JSON/SSE preserve supported candidate tokens
  (multiple on Desktop, one candidate on Hosted text) and late usage without
  fabricating success, repeating a hop or warming health. Resume only with the
  recorded owner/local key/model and identical original contents; reject unknown,
  changed and expired bindings. Cache references and hosted service tools retain
  their native request fields. Hosted
  [cross-worker tests](../../../../hosted/server/tests/request_selection/native_text_cases/gemini_continuations.rs)
  cover the next hop on a second worker, the same supplier, and no extra dispatch.
- Hosted HTTP Responses cache affinity: use the
  [selection tests](../../../../hosted/server/tests/request_selection/responses_cache_affinity.rs)
  to distinguish successful, scoped hints from hard continuation ownership.
  A cache hint cannot bypass key scope, price, model, or capacity checks.
- Interactions: cover `steps` and legacy `outputs`, fragmented calls, summary
  items, late usage, incomplete streams and conflicting terminal snapshots.
  Check text, typed parts and object function results; `store: false` must not
  establish a reusable ID. Replay signed steps only to the original upstream;
  unsupported tool modes and hosted tools fail explicitly on converted paths.

| State | Required behavior |
| --- | --- |
| Native OpenAI encrypted reasoning | Return it unchanged to its originating compatible route; never reinterpret it as another provider's signature. |
| Anthropic thinking/redacted thinking | Replay the original blocks, signatures/data, and order with the associated tool turn. |
| Gemini thought signatures | Keep signatures on their original parts, including parallel groups where only one call carries a signature. |
| Relay-owned carrier | Validate its version, bounds, and ownership; unwrap it before native forwarding. |
| Missing, expired, or foreign state | Return a specific continuation/unsupported error. Do not disable reasoning or insert a dummy signature to conceal lost state. |
| Conflicting state under one key | Reject the conflict without overwriting valid state. |

Inspect replay isolation with different conversations, route destinations,
credential incarnations, models, and protocols. Cover expiry and count/byte
bounds when changing the store. Synthetic identities are enough for local
coverage.

Source capabilities and endpoint configuration determine the upstream contract.
Group preferences do not establish support for tools, reasoning, caching, or a
particular endpoint. A change of route or credential must not reuse incompatible
state. Retry policy still requires a known not-sent or pre-execution rejection.

## OpenAI migration acceptance

Use the [current migration contract](contracts.md#openai-model-migrations), not
model naming or a successful text request, to qualify a route:

- Test the tool call, result and next turn in JSON/SSE for the exact endpoint.
  GPT-6.2 tools require Responses. Neither a group name nor a Chat text reply
  establishes tool support for another model or transport.
- For GPT-6.3 Astra, check a supported fixed effort and an explicit Fast request.
  Pro and Ultrafast must surface as incompatibilities, not silent substitutions.
  For persistent requests, check the deadline, hosted `clock` and absence of
  injected effort; reject a conflicting fixed effort. Check audio and video
  separately when affected, including routes that cannot carry the input or tool.
- Check supported effort and unsupported sampling/logprob options without
  silent downgrades; preserve model-specific catalog and explicit exclusions.
- Replay `configuration_update`, `additional_tools`, original tool results and
  encrypted reasoning in order. Exercise changed effort/schema/tools, stateless
  continuation, compaction, and forbidden cross-owner/model/organization reuse.
- Verify implicit/explicit cache policy, no-breakpoint explicit mode, mixed TTL
  writes, read-versus-write lifetime renewal and missing counters. Do not
  double-count reads/writes or turn unknown cost into zero. Compare cache hits,
  write cost, latency and final total cost.
- Distinguish provider cache comparisons and `input_transformations` from local
  structural fingerprints. Use synthetic fixtures; live generation still needs
  authorization and exact endpoint/grant evidence.

## Evidence

Reuse the owning checks from CONTRIBUTING within current permissions. Record
which cases were reviewed or run and which remain unknown. Compilation,
fixture checks, and live provider/harness acceptance are different evidence.
Keep raw prompts, arguments, signatures, and provider bodies out of diagnostics.
