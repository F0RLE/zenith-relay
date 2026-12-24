import type { MessageKey } from "@/i18n/types";
import type { SdkLanguage } from "../connection/examples";
import type { DocsSection } from "./docsLinks";
import type { DocsTerm } from "./docsReferences";

export const endpoints = {
  models: { method: "GET", path: "/v1/models" },
  imageModels: { method: "GET", path: "/v1/images/models" },
  imageGeneration: { method: "POST", path: "/v1/images/generations" },
  imageEdits: { method: "POST", path: "/v1/images/edits" },
  responses: { method: "POST", path: "/v1/responses" },
  responsesCount: { method: "POST", path: "/v1/responses/input_tokens" },
  websocket: { method: "GET", path: "/v1/responses" },
  chatCompletions: { method: "POST", path: "/v1/chat/completions" },
  messages: { method: "POST", path: "/v1/messages" },
  messagesCount: { method: "POST", path: "/v1/messages/count_tokens" },
  geminiInteractions: { method: "POST", path: "/v1/interactions" },
  geminiBetaInteractions: { method: "POST", path: "/v1beta/interactions" },
  gemini: { method: "POST", path: "/v1beta/models/{model}:generateContent" },
  geminiStream: { method: "POST", path: "/v1beta/models/{model}:streamGenerateContent" },
  geminiCount: { method: "POST", path: "/v1beta/models/{model}:countTokens" },
  geminiCacheList: { method: "GET", path: "/v1beta/cachedContents" },
  geminiCacheCreate: { method: "POST", path: "/v1beta/cachedContents" },
  geminiCacheGet: { method: "GET", path: "/v1beta/cachedContents/{id}" },
  geminiCacheUpdate: { method: "PATCH", path: "/v1beta/cachedContents/{id}" },
  geminiCacheDelete: { method: "DELETE", path: "/v1beta/cachedContents/{id}" },
  status: { method: "GET", path: "/api/hosted/v1/requests/{id}/status" },
} as const;

export const geminiSsePath = `${endpoints.geminiStream.path}?alt=sse`;

type Endpoint = { method: "GET" | "POST" | "WS"; path: string };
export const docOperations: Partial<Record<DocsSection, Endpoint>> = {
  models: endpoints.models,
  imageModels: endpoints.imageModels,
  imageGeneration: endpoints.imageGeneration,
  imageEdits: endpoints.imageEdits,
  responses: endpoints.responses,
  chatCompletions: endpoints.chatCompletions,
  responsesCount: endpoints.responsesCount,
  websocket: { ...endpoints.websocket, method: "WS" },
  messages: endpoints.messages,
  messagesCount: endpoints.messagesCount,
  gemini: endpoints.gemini,
  geminiInteractions: endpoints.geminiInteractions,
  geminiSse: { ...endpoints.geminiStream, path: geminiSsePath },
  geminiCount: endpoints.geminiCount,
  status: endpoints.status,
};

export type Field = readonly [name: string, description: MessageKey, anchor?: DocsTerm, defines?: readonly DocsTerm[]];
export const modelFields: readonly Field[] = [
  ["object", "docs.field.modelList"],
  ["adaptive_output_tokens", "docs.field.adaptiveOutput"],
  ["data[].id", "docs.field.modelId"],
  ["data[].object", "docs.field.modelObject"],
  ["data[].wire_api", "docs.field.modelWire", "wireApi"],
  ["data[].formats", "docs.field.formats"],
  ["data[].relay_http_features", "docs.field.httpFeatures"],
  ["data[].count_tokens", "docs.field.modelCount"],
  ["data[].message_threads", "docs.native.claudeThreadOption"],
  ["data[].max_input_bytes", "docs.field.modelInputLimit", "inputLimit"],
  ["data[].max_output_tokens", "docs.field.modelOutputLimit", "outputLimit"],
  ["data[].cache_write", "docs.field.cacheTerms", "cacheWrite"],
  ["data[].cached_contents", "docs.field.geminiCacheTerms", "geminiCacheTerms"],
  ["data[].websocket", "docs.field.socketProfiles", "websocketProfiles"],
];
export const bearerHeader: Field = ["Authorization: Bearer …", "docs.field.authorization"];
export const responseHeaders: readonly Field[] = [
  bearerHeader,
  ["Content-Type: application/json", "docs.field.contentType"],
  ["Idempotency-Key", "docs.field.idempotency", "operationKey"],
];
export const responseFields: readonly Field[] = [
  ["model", "docs.param.model"], ["input", "docs.param.responsesInput"], ["instructions", "docs.param.instructions"],
  ["input_image", "docs.param.inlineImage"],
  ["tools", "docs.param.functions"],
  ["reasoning.effort", "docs.param.effort"],
  ["max_output_tokens", "docs.param.maxOutputTokens"],
  ["stream", "docs.param.stream", "streamTrue"], ["store", "docs.param.store"],
  ["previous_response_id", "docs.param.previousResponseId"],
  ["prompt_cache_options", "docs.param.cacheOptions"],
  ["prompt_cache_breakpoint", "docs.param.cacheBreakpoint"],
  ["prompt_cache_key", "docs.param.cacheKey"],
];
export const responseResultFields: readonly Field[] = [
  ["X-Request-Id", "docs.field.responseRequestId"],
  ["status", "docs.field.responseStatus"],
  ["output[].content[]", "docs.field.responseText"],
];
export const socketFields: readonly Field[] = [
  ["Authorization: Bearer …", "docs.field.authorization"],
  ["X-Relay-Responses-Transport: upstream", "docs.socket.transport"],
  ["X-Relay-Responses-History: append-only", "docs.socket.appendOnly"],
  ["permessage-deflate", "docs.socket.compression"],
  ["response.create", "docs.socket.create"],
  ["previous_response_id", "docs.socket.parent", "previousResponseId"],
  ["stream_id", "docs.socket.streamId", "streamId"],
  ["generate: false", "docs.socket.warmup"],
  ["prompt_cache_options.prewarm: true", "docs.socket.prewarm"],
  ["tools, reasoning, include", "docs.socket.features"],
  ["relay_idempotency_key", "docs.socket.operation"],
  ["relay_request_id", "docs.socket.requestId", "socketRequestId"],
];
export const statusFields: readonly Field[] = [
  ["request_id", "docs.field.statusRequestId", "requestId"],
  ["key_id, model, tariff_revision", "docs.field.statusModel"],
  ["started_at_s", "docs.field.startedAt"],
  ["execution", "docs.field.execution"],
  ["accounting", "docs.field.accounting", "accounting", ["held", "pending", "settled", "released"]],
  ["basis", "docs.field.basis", "notSent"],
  ["input_tokens, cached_tokens, output_tokens, total_tokens", "docs.field.tokens"],
  ["cache_write_usage", "docs.field.cacheWriteUsage"],
  ["cache_storage", "docs.field.cacheStorage", "cacheStorageName"],
  ["operation, image_count", "docs.image.receipt"],
  ["hold_micro_usd, charge_micro_usd", "docs.field.charge"],
  ["currency, precision", "docs.field.currency"],
  ["wallet_receipt_id, credit", "docs.field.credit"],
];

export const errors = [
  [400, "relay_invalid_request", "invalidRequest"],
  [400, "relay_idempotency_key_required", "cacheOperationRequired"],
  [400, "relay_cache_rejected", "cacheRejected"],
  [400, "relay_count_rejected", "countRejected"],
  ["400 / 403 / 502", "relay_cache_unavailable", "cacheUnavailable"],
  ["WS 400", "previous_response_not_found", "continuationUnavailable"],
  ["400", "relay_continuation_unavailable", "geminiContinuationUnavailable"],
  [401, "relay_invalid_key", "invalidKey"],
  [402, "relay_insufficient_balance", "insufficientBalance"], [402, "relay_balance_reserved", "balanceReserved"],
  [402, "relay_key_budget_exceeded", "keyBudget"],
  [403, "relay_model_unavailable", "modelUnavailable"],
  [403, "relay_count_unavailable", "countUnavailable"],
  ["WS 403", "relay_websocket_unavailable", "socketUnavailable"],
  [404, "not_found", "notFound"], [404, "relay_cache_not_found", "cacheNotFound"],
  [405, "relay_websocket_upgrade_required", "socketUpgradeRequired"],
  [409, "relay_request_in_progress", "alreadyRunning"],
  [409, "relay_request_result_unavailable", "alreadyFinished"], [409, "relay_idempotency_conflict", "operationConflict"],
  [413, "relay_request_too_large", "requestTooLarge"],
  [429, "relay_capacity", "capacity"], [503, "relay_not_dispatched", "notDispatched"],
  [502, "relay_count_upstream_failure", "countFailed"],
  [502, "relay_image_rejected", "imageRejected"],
  ["503 / SSE / WS", "relay_outcome_pending", "outcomePending"], [503, "relay_unavailable", "unavailable"],
  ["SSE / WS", "relay_upstream_failed", "upstreamFailed"],
  ["SSE", "overloaded_error", "claudeOverloaded"],
  ["HTTP", "relay_edge_refused", "edgeRefused"],
] as const;

type Note = readonly [title: MessageKey, body: MessageKey, example?: string];
export const guideNotes: Partial<Record<DocsSection, readonly Note[]>> = {
  keys: [
    ["docs.note.createKey", "docs.note.createKeyText"],
    ["docs.note.sendKey", "docs.note.sendKeyText", "Authorization: Bearer YOUR_API_KEY"],
    ["docs.note.manageKeys", "docs.note.manageKeysText"],
  ],
  streaming: [
    ["docs.note.streamRead", "docs.note.streamReadText"],
    ["docs.note.streamEnd", "docs.note.streamEndText"],
    ["docs.note.streamError", "docs.note.streamErrorText"],
  ],
  limits: [
    ["docs.note.requestSize", "docs.note.requestSizeText"],
    ["docs.note.contextLimit", "docs.note.contextLimitText"],
    ["docs.note.outputLimit", "docs.note.outputLimitText"],
    ["docs.note.concurrent", "docs.note.concurrentText"],
  ],
  billing: [
    ["docs.note.reserve", "docs.note.reserveText"],
    ["docs.note.charge", "docs.note.chargeText"],
    ["docs.note.cachePrice", "docs.note.cachePriceText"],
  ],
  status: [["docs.note.poll", "docs.note.pollText"]],
  errors: [["docs.note.errorDetails", "docs.note.errorDetailsText"]],
  retries: [
    ["docs.note.operationId", "docs.note.operationIdText"],
    ["docs.note.duplicate", "docs.note.duplicateText"],
    ["docs.note.recovery", "docs.note.recoveryText"],
    ["docs.note.retry", "docs.note.retryText"],
  ],
};

export const relatedSections: Record<DocsSection, readonly DocsSection[]> = {
  quick: ["responses", "messages", "gemini"],
  imageModels: ["imageGeneration", "imageEdits", "gptImage", "nanoBanana", "grokImagine"],
  imageGeneration: ["imageModels", "imageEdits", "status", "errors"],
  imageEdits: ["imageModels", "imageGeneration", "status", "errors"],
  gptImage: ["imageGeneration", "imageEdits", "imageModels"],
  nanoBanana: ["imageGeneration", "imageEdits", "imageModels"],
  grokImagine: ["imageGeneration", "imageEdits", "imageModels"],
  keys: ["quick", "models"],
  sdk: ["responses", "streaming", "models", "messages", "gemini"],
  models: ["responses", "chatCompletions", "messages", "gemini", "geminiInteractions"],
  chatCompletions: ["models", "responses", "status", "errors"],
  responses: ["streaming", "websocket", "responsesCount", "status"],
  responsesCount: ["responses", "models", "errors"],
  streaming: ["responses", "websocket", "status"],
  websocket: ["responses", "streaming", "status"],
  messages: ["messagesSse", "messagesCount", "messagesCache", "messagesThreads", "models"],
  messagesSse: ["messages", "messagesCache", "status", "retries"],
  messagesCount: ["messages", "models", "errors"],
  messagesCache: ["messages", "models", "billing"],
  messagesThreads: ["messages", "messagesSse", "models"],
  gemini: ["geminiSse", "geminiInteractions", "geminiCount", "geminiCache", "models"],
  geminiInteractions: ["models", "gemini", "status", "errors"],
  geminiSse: ["gemini", "geminiCache", "status"],
  geminiCount: ["gemini", "models", "errors"],
  geminiCache: ["gemini", "status", "billing"],
  limits: ["models", "billing", "errors"],
  billing: ["status"],
  status: ["billing", "errors", "retries"],
  errors: ["status", "retries"],
  retries: ["status", "errors"],
};

export type ExampleOutput = { body: string; headers?: string; status?: string };

const model = "example-model";
export const requestId = "83e48673-1081-4eb7-8894-79a7907362ef";
export const requestIdHeader = `x-request-id: ${requestId}`;
const messageId = "msg_example";
const response = {
  id: "resp_example",
  object: "response",
  model,
  status: "completed",
  output: [{
    id: messageId, type: "message", role: "assistant", status: "completed",
    content: [{ type: "output_text", text: "ok", annotations: [] }],
  }],
  usage: { input_tokens: 120, input_tokens_details: { cached_tokens: 0 }, output_tokens: 2, total_tokens: 122 },
};
const json = (value: unknown) => JSON.stringify(value, null, 2);
const event = (type: string, sequence_number: number, data: Record<string, unknown>) =>
  `event: ${type}\ndata: ${JSON.stringify({ type, sequence_number, ...data })}\n\n`;

export const exampleResponses = {
  models: { body: json({ object: "list", data: [
    { id: model, object: "model", count_tokens: true, max_input_bytes: 1048576, max_output_tokens: 32768 },
    { id: "example-chat", object: "model", wire_api: "chat_completions", max_input_bytes: 1048576, max_output_tokens: 32768 },
    { id: "example-claude", object: "model", wire_api: "messages", count_tokens: true, max_input_bytes: 2097152, max_output_tokens: 32768 },
    { id: "example-gemini", object: "model", wire_api: "gemini", count_tokens: true, max_input_bytes: 4194304, max_output_tokens: 65536 },
    { id: "example-interactions", object: "model", wire_api: "gemini_interactions", max_input_bytes: 4194304, max_output_tokens: 65536 },
  ].map(row => ({
    ...row, supported_endpoint_types: [row.wire_api ?? "responses"], service_tiers: [],
    formats: { input: row.wire_api ? ["text"] : ["text", "image"], output: ["text"] },
    relay_http_features: row.wire_api ? [] : ["images", "function_tools", "reasoning"],
    context_tariff: { revision: "1", usd_per_million: { input: "1", cached: "0", output: "2" } },
  })) }) },
  responses: { body: json(response), headers: requestIdHeader },
  streaming: {
    headers: `content-type: text/event-stream\n${requestIdHeader}`,
    body: event("response.created", 0, { response: { ...response, status: "in_progress", output: [], usage: null } })
      + event("response.output_text.delta", 1, { item_id: messageId, output_index: 0, content_index: 0, delta: "ok", logprobs: [] })
      + event("response.completed", 2, { response }),
  },
  status: {
    body: json({
      data: {
        request_id: requestId,
        key_id: "04ed5dc8-58db-4641-83d9-b55ac4e3e022",
        model,
        tariff_revision: "7",
        started_at_s: 1795680000,
        execution: "completed",
        accounting: "settled",
        basis: "provider_final",
        input_tokens: "120",
        cached_tokens: "0",
        output_tokens: "2",
        total_tokens: "122",
        currency: "USD",
        precision: 6,
        hold_micro_usd: "600",
        charge_micro_usd: "360",
        wallet_receipt_id: "8c93872f-e18c-4e2e-8b4f-cb5ce3a98ebf",
        credit: null,
      },
      meta: { api_version: "1", request_id: "66706c8f-f471-4b74-9bf0-6cfacb676f60" },
    }),
  },
} satisfies Record<string, ExampleOutput>;

const duplicate = "relay_request_in_progress";
const pending = "relay_outcome_pending";
export const duplicateExample = {
  status: "409 Conflict",
  headers: `x-should-retry: false\n${requestIdHeader}`,
  body: json({ error: { type: "relay_error", code: duplicate, message: "This operation is already in progress. Check its status instead of sending it again." } }),
} satisfies ExampleOutput;
export const streamFailure = {
  headers: `content-type: text/event-stream\n${requestIdHeader}`,
  body: event("error", 2, { code: pending, message: "The request may have run. Check its status before resending it to avoid duplicate work or charges.", param: null }),
} satisfies ExampleOutput;

export const socketReply = {
  status: "101 Switching Protocols",
  body: json({
    type: "response.completed",
    sequence_number: 2,
    stream_id: "main",
    relay_request_id: requestId,
    response: { ...response, usage: { ...response.usage, output_tokens_details: { reasoning_tokens: 0 } } },
  }),
} satisfies ExampleOutput;

export function socketExample(base: string) {
  const url = new URL(endpoints.websocket.path, base);
  const origin = url.origin;
  const statusPath = endpoints.status.path.replace("{id}", "${encodeURIComponent(id)}");
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  return `import { randomUUID } from "node:crypto";
import WebSocket from "ws"; // npm install ws

const key = process.env.RELAY_API_KEY;
if (!key) throw new Error("Set RELAY_API_KEY first.");
const socket = new WebSocket(${JSON.stringify(url.href)}, {
  perMessageDeflate: { threshold: 4096 },
  headers: {
    Authorization: \`Bearer \${key}\`,
    "X-Relay-Responses-Transport": "upstream",
  },
});

let active = false;
let requestId;
let continued = false;

function create(input, previous_response_id = null) {
  active = true;
  requestId = undefined;
  socket.send(JSON.stringify({
    type: "response.create",
    model: "YOUR_MODEL_ID",
    input,
    max_output_tokens: 256,
    previous_response_id,
    stream_id: "main",
    relay_idempotency_key: randomUUID(),
  }));
}

async function checkStatus(id) {
  if (!id) return;
  try {
    const reply = await fetch(${JSON.stringify(origin)} + \`${statusPath}\`, {
      headers: { Authorization: \`Bearer \${key}\` },
      redirect: "error",
      signal: AbortSignal.timeout(10_000),
    });
    if (!reply.ok) throw new Error(\`Status lookup: HTTP \${reply.status}\`);
    console.error(await reply.json());
  } catch (error) {
    console.error(error.message);
  }
}

socket.on("open", () => create("Reply with OK."));
socket.on("message", async raw => {
  const event = JSON.parse(raw.toString());
  if (event.relay_request_id) {
    requestId = event.relay_request_id;
    console.error("relay_request_id:", requestId);
  }
  if (event.type === "response.output_text.delta") process.stdout.write(event.delta);
  if (!["response.completed", "response.incomplete", "response.failed", "error"].includes(event.type)) return;

  active = false;
  if (event.type === "response.completed" && !continued) {
    continued = true;
    create("What did you just say?", event.response.id);
    return;
  }
  socket.close();
  if (event.type !== "response.completed") {
    process.exitCode = 1;
    console.error(event.error?.code ?? event.response?.error?.code ?? event.type);
    await checkStatus(requestId);
  }
});
socket.on("error", error => {
  process.exitCode = 1;
  console.error(error.message);
});
socket.on("close", async () => {
  if (!active) return;
  process.exitCode = 1;
  console.error("Socket closed before a terminal event; outcome unknown.");
  await checkStatus(requestId);
  // No automatic replay: the turn may already have executed.
});`;
}

export function statusExample(base: string, language?: SdkLanguage) {
  const url = new URL(endpoints.status.path.replace("{id}", "REQUEST_ID"), base).href;
  if (language === "node") return `const apiKey = process.env.RELAY_API_KEY;
if (!apiKey) throw new Error("Set RELAY_API_KEY first.");

const reply = await fetch(${JSON.stringify(url)}, {
  headers: { Authorization: \`Bearer \${apiKey}\` },
  redirect: "error",
  signal: AbortSignal.timeout(10_000),
});
if (!reply.ok) throw new Error(\`HTTP \${reply.status}: \${await reply.text()}\`);
console.log(JSON.stringify(await reply.json(), null, 2));`;
  if (language === "python") return `import json
import os
from urllib.request import Request, urlopen

request = Request(${JSON.stringify(url)})
request.add_unredirected_header("Authorization", "Bearer " + os.environ["RELAY_API_KEY"])
with urlopen(request, timeout=10) as reply:
    print(json.dumps(json.load(reply), indent=2))`;
  return `curl --include -sS '${url}' \\
  -H "Authorization: Bearer \${RELAY_API_KEY:?}"`;
}
