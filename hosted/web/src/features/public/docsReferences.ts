import type { DocsSection } from "./docsLinks";

const cacheWrite = ["models", "cache-write"] as const;

// Placeholders in localized docs keep wire names and destinations shared across languages.
export const docsTerms = {
  accounting: ["accounting", "status", "accounting"],
  held: ["held", "status", "accounting-held"],
  pending: ["pending", "status", "accounting-pending"],
  settled: ["settled", "status", "accounting-settled"],
  released: ["released", "status", "accounting-released"],
  notSent: ["basis: not_sent", "status", "basis"],
  requestId: ["X-Request-Id", "status", "request-id"],
  cacheStorageName: ["data.cache_storage.name", "status", "cache-storage"],
  operationKey: ["Idempotency-Key", "responses", "idempotency-key"],
  geminiCacheKey: ["Idempotency-Key", "geminiCache", "idempotency-key"],
  imageOperationKey: ["Idempotency-Key", "imageGeneration", "idempotency-key"],
  imageModelList: ["GET /v1/images/models", "imageModels"],
  imageEditModels: ["GET /v1/images/models?operation=edit", "imageModels", "operation"],
  streamTrue: ["stream: true", "responses", "stream"],
  streamId: ["stream_id", "websocket", "stream-id"],
  previousResponseId: ["previous_response_id", "websocket", "previous-response-id"],
  socketRequestId: ["relay_request_id", "websocket", "relay-request-id"],
  modelList: ["GET /v1/models", "models"],
  wireApi: ["wire_api", "models", "wire-api"],
  claudeWire: ["wire_api: messages", "models", "wire-api"],
  geminiWire: ["wire_api: gemini", "models", "wire-api"],
  inputLimit: ["max_input_bytes", "models", "max-input-bytes"],
  outputLimit: ["max_output_tokens", "models", "max-output-tokens"],
  cacheWrite: ["cache_write", ...cacheWrite],
  cacheWritePrewarm: ["cache_write.prewarm_json", ...cacheWrite],
  cacheWritePrice: ["cache_write.usd_per_million", ...cacheWrite],
  geminiCacheTerms: ["cached_contents", "models", "cached-contents"],
  websocketProfiles: ["websocket", "models", "websocket"],
  messageStop: ["message_stop", "messagesSse", "message-stop"],
  upstreamFailed: ["relay_upstream_failed", "errors", "relay_upstream_failed"],
  outcomePending: ["relay_outcome_pending", "errors", "relay_outcome_pending"],
  notDispatched: ["relay_not_dispatched", "errors", "relay_not_dispatched"],
} as const satisfies Record<string, readonly [label: string, section: DocsSection, fragment?: string]>;

export type DocsTerm = keyof typeof docsTerms;

export function isDocsTerm(value: string): value is DocsTerm {
  return Object.hasOwn(docsTerms, value);
}
