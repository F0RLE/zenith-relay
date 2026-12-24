import type { MessageKey } from "@/i18n/types";
import { exampleModel } from "../connection/examples";
import { bearerHeader, docOperations, endpoints, geminiSsePath, requestId, requestIdHeader, responseHeaders, type ExampleOutput, type Field } from "./docsContent";
import { isImageDocs, type DocsSection } from "./docsLinks";
import { anthropicVersion, nativePythonExample, type NativeProtocol } from "./nativePythonDocs";

const threadsBeta = "message-threads-2026-08-12";
const messageThreadPath = `${endpoints.messages.path}?beta=true`;
const commonHeaders: readonly Field[] = [
  ["Content-Type: application/json", "docs.native.contentType"],
  ["Idempotency-Key", "docs.field.idempotency"],
];
const requestIdField: Field = ["X-Request-Id", "docs.field.responseRequestId"];
const commonResult: readonly Field[] = [
  requestIdField,
  ["error.message", "docs.native.error"],
];
const claudeRequestId: Field = ["request-id", "docs.native.claudeRequestId"];

const nativeDocs = {
  messages: {
    headers: [
      ["Authorization: Bearer … / x-api-key", "docs.native.claudeAuth"],
      [`anthropic-version: ${anthropicVersion}`, "docs.native.claudeVersion"],
      ...commonHeaders,
    ],
    parameters: [
      ["model", "docs.native.claudeModel"],
      ["messages", "docs.native.claudeHistory"],
      ["system", "docs.native.claudeSystem"],
      ["cache_control", "docs.native.claudeCache"],
      ["thread", "docs.native.claudeThreadOption"],
      ["max_tokens", "docs.native.claudeLimit"],
      ["stop_sequences", "docs.native.claudeStops"],
      ["stream", "docs.param.stream"],
    ],
    result: [
      ["content[].text, stop_reason, usage", "docs.native.claudeResult"],
      claudeRequestId,
      ...commonResult,
    ],
  },
  gemini: {
    headers: [
      ["x-goog-api-key", "docs.native.geminiAuth"],
      ...commonHeaders,
    ],
    parameters: [
      ["{model}", "docs.native.geminiModel"],
      ["contents", "docs.native.geminiHistory"],
      ["systemInstruction", "docs.native.geminiSystem"],
      ["cachedContent", "docs.native.geminiCacheRef"],
      ["continuationToken", "docs.native.geminiContinuation"],
      ["generationConfig.maxOutputTokens", "docs.native.geminiLimit"],
      ["generationConfig.thinkingConfig.thinkingLevel", "docs.native.geminiThinkingLevel"],
      ["generationConfig.stopSequences", "docs.native.geminiStops"],
      ["generationConfig.candidateCount", "docs.native.geminiCount"],
      ["generationConfig.responseModalities", "docs.native.geminiModalities"],
    ],
    result: [
      ["candidates[0], usageMetadata", "docs.native.geminiResult"],
      ["usageMetadata.cachedContentTokenCount", "docs.native.geminiCache"],
      ...commonResult,
    ],
  },
} as const satisfies Record<NativeProtocol, Record<"headers" | "parameters" | "result", readonly Field[]>>;

const geminiCacheFields: readonly Field[] = [
  [`POST ${endpoints.geminiCacheCreate.path}`, "docs.native.geminiCacheCreate"],
  [`GET ${endpoints.geminiCacheList.path}`, "docs.native.geminiCacheList"],
  [`GET ${endpoints.geminiCacheGet.path}`, "docs.native.geminiCacheGet"],
  [`PATCH ${endpoints.geminiCacheUpdate.path}`, "docs.native.geminiCacheUpdate"],
  [`DELETE ${endpoints.geminiCacheDelete.path}`, "docs.native.geminiCacheDelete"],
  ["Idempotency-Key", "docs.native.geminiCacheOperation", "geminiCacheKey"],
];

const messagesCacheFields: readonly Field[] = [
  ["usage.input_tokens", "docs.native.claudeUncached"],
  ["usage.cache_creation_input_tokens", "docs.native.claudeCacheWrite"],
  ["usage.cache_read_input_tokens", "docs.native.claudeCacheRead"],
];

const messageThreadFields: readonly Field[] = [
  ["thread", "docs.native.claudeThreadOption"],
  [`anthropic-beta: ${threadsBeta}`, "docs.native.claudeThreadHeader"],
  ["thread.type: create → continue", "docs.native.claudeThreadContinue"],
  ["cache_control", "docs.native.claudeThreadCache"],
];

const messageThreadErrors: readonly Field[] = [
  ["404 thread_not_found", "docs.native.claudeThreadMissing"],
  ["400 thread_unsupported_request", "docs.native.claudeThreadUnsupported"],
  ["400 thread_fingerprint_mismatch", "docs.native.claudeThreadMismatch"],
  ["400 thread_continue_in_flight", "docs.native.claudeThreadInFlight"],
  ["400 thread_already_continued", "docs.native.claudeThreadContinued"],
];

function nativePath(protocol: NativeProtocol, stream: boolean) {
  return stream && protocol === "gemini" ? geminiSsePath : endpoints[protocol].path;
}

const json = (value: unknown) => JSON.stringify(value, null, 2);
const stopMarker = "<END>";

export function nativeRequestExample(base: string, protocol: NativeProtocol, stream: boolean) {
  const url = new URL(nativePath(protocol, stream).replace("{model}", exampleModel), base).href;
  const headers = protocol === "messages"
    ? ['-H "Authorization: Bearer ${RELAY_API_KEY:?}"', `-H 'anthropic-version: ${anthropicVersion}'`]
    : ['-H "x-goog-api-key: ${RELAY_API_KEY:?}"'];
  const prompt = `Write OK followed by ${stopMarker}.`;
  const body = protocol === "messages"
    ? { model: exampleModel, messages: [{ role: "user", content: prompt }], max_tokens: 256, stop_sequences: [stopMarker], ...(stream ? { stream: true } : {}) }
    : { contents: [{ role: "user", parts: [{ text: prompt }] }], generationConfig: { maxOutputTokens: 512, stopSequences: [stopMarker] } };
  return [`curl --include -sS${stream ? " --no-buffer" : ""} '${url}'`,
    ...headers, "-H 'Content-Type: application/json'", `--data '${json(body)}'`].join(" \\\n  ");
}

export function messagesCacheExample(base: string) {
  const url = new URL(endpoints.messages.path, base).href;
  return `import { readFile } from "node:fs/promises";

const { RELAY_API_KEY, RELAY_MODEL_ID } = process.env;
if (!RELAY_API_KEY || !RELAY_MODEL_ID) throw new Error("Set RELAY_API_KEY and RELAY_MODEL_ID.");

const system = [{
  type: "text",
  text: await readFile("context.txt", "utf8"),
  cache_control: { type: "ephemeral", ttl: "5m" },
}];

async function ask(content) {
  const reply = await fetch(${json(url)}, {
    method: "POST",
    headers: {
      Authorization: \`Bearer \${RELAY_API_KEY}\`,
      "anthropic-version": "${anthropicVersion}",
      "Content-Type": "application/json",
    },
    body: JSON.stringify({
      model: RELAY_MODEL_ID, max_tokens: 256, system,
      messages: [{ role: "user", content }],
    }),
    redirect: "error",
  });
  const message = await reply.json();
  if (!reply.ok) {
    throw new Error(\`HTTP \${reply.status}: \${message.error?.message} [\${reply.headers.get("request-id")}]\`);
  }
  return message.usage;
}

const first = await ask("Summarize the context.");
const second = await ask("List the terms defined in the context.");
console.log(JSON.stringify({ first, second }, null, 2));`;
}

export const messagesCacheUsageExample: ExampleOutput = {
  status: "JSON",
  body: json({
    first: { input_tokens: 14, cache_creation_input_tokens: 4096, cache_read_input_tokens: 0, output_tokens: 80 },
    second: { input_tokens: 17, cache_creation_input_tokens: 0, cache_read_input_tokens: 4096, output_tokens: 126 },
  }),
};

export function messageThreadExample(base: string) {
  const url = new URL(messageThreadPath, base).href;
  return `const { RELAY_API_KEY, RELAY_MODEL_ID } = process.env;
if (!RELAY_API_KEY || !RELAY_MODEL_ID) throw new Error("Set RELAY_API_KEY and RELAY_MODEL_ID.");

async function turn(thread, content, system) {
  const reply = await fetch(${json(url)}, {
    method: "POST",
    headers: {
      "x-api-key": RELAY_API_KEY,
      "anthropic-version": "${anthropicVersion}",
      "anthropic-beta": "${threadsBeta}",
      "Content-Type": "application/json",
    },
    body: JSON.stringify({
      model: RELAY_MODEL_ID, max_tokens: 256, system, thread,
      messages: [{ role: "user", content }],
    }),
    redirect: "error",
  });
  const message = await reply.json();
  if (!reply.ok) {
    throw new Error(\`HTTP \${reply.status}: \${message.error?.message} [\${reply.headers.get("request-id")}]\`);
  }
  if (!["end_turn", "stop_sequence"].includes(message.stop_reason)) {
    throw new Error(\`Stopped: \${message.stop_reason}\`);
  }
  return message;
}

const first = await turn({ type: "create" }, "Remember the word cedar.", "Be brief.");
const second = await turn({ type: "continue", previous_message_id: first.id }, "Which word?");
console.log(second);`;
}

export function geminiCacheExample(base: string) {
  const statusPath = endpoints.status.path.replace("{id}", "${encodeURIComponent(requestId)}");
  return `import { readFile } from "node:fs/promises";

const { RELAY_API_KEY, RELAY_MODEL_ID, RELAY_CACHE_OPERATION_ID } = process.env;
if (!RELAY_API_KEY || !RELAY_MODEL_ID || !RELAY_CACHE_OPERATION_ID) {
  throw new Error("Set RELAY_API_KEY, RELAY_MODEL_ID and RELAY_CACHE_OPERATION_ID.");
}
const origin = ${json(new URL(base).origin)};
const headers = {
  "x-goog-api-key": RELAY_API_KEY,
  "Content-Type": "application/json",
};

async function post(path, body, operation) {
  const reply = await fetch(origin + path, {
    method: "POST",
    headers: operation ? { ...headers, "Idempotency-Key": operation } : headers,
    body: JSON.stringify(body),
    redirect: "error",
  });
  return { reply, data: await reply.json().catch(() => null) };
}

function failure(reply, data) {
  return new Error(\`HTTP \${reply.status}: \${data?.error?.message ?? "Invalid response"} [\${reply.headers.get("x-request-id")}]\`);
}

async function createCache(body) {
  const create = () => post("${endpoints.geminiCacheCreate.path}", body, RELAY_CACHE_OPERATION_ID);
  let result = await create().catch(() => null);
  if (!result || (result.data?.error?.message === "relay_outcome_pending" && !result.reply.headers.has("x-request-id"))) {
    result = await create(); // Recover the request ID with the same key and body.
  }
  const { reply, data } = result;
  if (reply.ok && data?.name) return data.name;

  const requestId = reply.headers.get("x-request-id");
  const recoverable = reply.ok || [
    "relay_request_in_progress", "relay_request_result_unavailable", "relay_outcome_pending",
  ].includes(data?.error?.message);
  if (!requestId || !recoverable) throw failure(reply, data);

  const status = await fetch(origin + \`${statusPath}\`, {
    headers: { Authorization: \`Bearer \${RELAY_API_KEY}\` },
    redirect: "error",
    signal: AbortSignal.timeout(10_000),
  });
  if (!status.ok) throw new Error(\`Cache status: HTTP \${status.status} [\${requestId}]\`);
  const { data: receipt } = await status.json();
  const cache = receipt.cache_storage;
  if (receipt.execution !== "completed" || cache?.action !== "create" || !cache.name) {
    throw new Error(\`Cache creation not confirmed (\${receipt.execution}) [\${requestId}]. Check status before creating another cache.\`);
  }
  return cache.name;
}

const name = await createCache({
  model: \`models/\${RELAY_MODEL_ID}\`,
  ttl: "300s",
  systemInstruction: { parts: [{ text: await readFile("context.txt", "utf8") }] },
});
const { reply, data: answer } = await post(\`/v1beta/models/\${RELAY_MODEL_ID}:generateContent\`, {
  cachedContent: name,
  contents: [{ role: "user", parts: [{ text: "Summarize the context." }] }],
  generationConfig: { maxOutputTokens: 512 },
});
if (!reply.ok || !answer) throw failure(reply, answer);
console.log(answer);`;
}

const message = {
  id: "msg_example",
  type: "message",
  role: "assistant",
  model: "example-claude",
  content: [{ type: "text", text: "OK", citations: null }],
  stop_reason: "end_turn",
  stop_sequence: null,
  usage: { input_tokens: 12, output_tokens: 2 },
};
export const messageThreadReply: ExampleOutput = {
  headers: `${requestIdHeader}\nrequest-id: ${requestId}`,
  body: json({
    ...message,
    id: "msg_thread_second",
    content: [{ type: "text", text: "Cedar." }],
    usage: { input_tokens: 25, output_tokens: 3 },
  }),
};
const candidate = { index: 0, content: { role: "model", parts: [{ text: "OK" }] } };
const usageMetadata = { promptTokenCount: 12, candidatesTokenCount: 2, thoughtsTokenCount: 4, totalTokenCount: 18 };

export const geminiCacheReply: ExampleOutput = {
  headers: requestIdHeader,
  body: json({
    candidates: [{ ...candidate, finishReason: "STOP" }],
    usageMetadata: { promptTokenCount: 4108, cachedContentTokenCount: 4096, candidatesTokenCount: 2, totalTokenCount: 4110 },
  }),
};

const data = (value: object) => `data: ${JSON.stringify(value)}\n\n`;
const event = (type: string, fields: object = {}) => `event: ${type}\n${data({ type, ...fields })}`;

export const messagesStreamFailure: ExampleOutput = {
  headers: `content-type: text/event-stream\n${requestIdHeader}\nrequest-id: ${requestId}`,
  body: event("error", { error: { type: "overloaded_error", message: "Overloaded" }, request_id: requestId }),
};

export const geminiStreamFailure: ExampleOutput = {
  headers: `content-type: text/event-stream\n${requestIdHeader}`,
  body: data({ error: { code: 503, message: "relay_outcome_pending", status: "UNAVAILABLE" } }),
};

export function nativeResponseExample(protocol: NativeProtocol, stream: boolean): ExampleOutput {
  const headers = `${stream ? "content-type: text/event-stream\n" : ""}${requestIdHeader}`;
  if (protocol === "messages") {
    const stop = { stop_reason: "stop_sequence", stop_sequence: stopMarker };
    return {
      headers: `${headers}\nrequest-id: ${requestId}`,
      body: stream
        ? event("message_start", { message: { ...message, content: [], stop_reason: null, usage: { ...message.usage, output_tokens: 0 } } })
          + event("ping")
          + event("content_block_start", { index: 0, content_block: { type: "text", text: "" } })
          + event("content_block_delta", { index: 0, delta: { type: "text_delta", text: "OK" } })
          + event("content_block_stop", { index: 0 })
          + event("message_delta", { delta: stop, usage: { output_tokens: 2 } })
          + event("message_stop")
        : json({ ...message, ...stop }),
    };
  }
  return {
    headers,
    body: stream
      ? data({ candidates: [candidate] })
        + data({ candidates: [{ index: 0, finishReason: "STOP" }] })
        + data({ usageMetadata })
      : json({ candidates: [{ ...candidate, finishReason: "STOP" }], usageMetadata }),
  };
}

type NativeSample = {
  format: "curl" | "node";
  code: string;
  response: ExampleOutput;
  label?: MessageKey;
  failure?: ExampleOutput;
};
type NativeReference = {
  endpoint?: { method: "POST"; path: string };
  alternatePaths?: readonly string[];
  details: readonly (readonly [MessageKey, readonly Field[]])[];
  sample: (base: string) => NativeSample;
  python?: (base: string) => string;
};

function generationReference(protocol: NativeProtocol, stream = false): NativeReference {
  const { headers, parameters, result } = nativeDocs[protocol];
  const messages = protocol === "messages";
  return {
    endpoint: { method: "POST", path: nativePath(protocol, stream) },
    details: [
      ["docs.headers", headers],
      ["docs.parameters", stream && messages
        ? parameters.filter(([name]) => name !== "stream").map(field => field[0] === "max_tokens"
          ? ["max_tokens", "docs.native.claudeStreamLimit"] : field)
        : parameters],
      [stream ? "docs.events" : "docs.result", !stream ? result : messages ? [
        ["content_block_delta", "docs.native.claudeSse"],
        ["message_start / message_delta", "docs.native.claudeStreamUsage"],
        ["message_stop", "docs.native.claudeStreamEnd", "messageStop"],
        ["event: error / EOF", "docs.native.claudeStreamRecovery"],
        claudeRequestId,
        ...commonResult,
      ] : [
        ["candidates[0], usageMetadata", "docs.native.geminiResult"],
        ["finishReason", "docs.native.geminiSse"],
        ["usageMetadata.cachedContentTokenCount", "docs.native.geminiCache"],
        ...commonResult,
      ]],
    ],
    sample: base => ({
      format: "curl",
      code: nativeRequestExample(base, protocol, stream),
      response: nativeResponseExample(protocol, stream),
      ...(stream ? { failure: messages ? messagesStreamFailure : geminiStreamFailure } : {}),
    }),
    python: base => nativePythonExample(base, protocol, stream ? "sse" : "json"),
  };
}

function countReference(protocol: NativeProtocol | "responses"): NativeReference {
  const responses = protocol === "responses";
  const messages = protocol === "messages";
  const endpoint = endpoints[`${protocol}Count`];
  const result = protocol === "gemini" ? "totalTokens" : "input_tokens";
  const model = responses ? "example-model" : messages ? "example-claude" : "example-gemini";
  const headers = responses ? responseHeaders : nativeDocs[protocol].headers;
  return {
    endpoint,
    details: [
      ["docs.headers", headers.filter(([name]) => name !== "Idempotency-Key")],
      ["docs.parameters", responses ? [
        ["model", "docs.param.model"],
        ["input", "docs.param.input"],
        ["instructions", "docs.param.instructions"],
      ] : messages ? [
        ["model", "docs.native.claudeModel"],
        ["messages", "docs.native.claudeHistory"],
        ["system", "docs.native.claudeSystem"],
      ] : [
        ["{model}", "docs.native.geminiModel"],
        ["contents", "docs.native.geminiHistory"],
        ["generateContentRequest", "docs.native.geminiCountRequest"],
      ]],
      ["docs.result", [
        [result, "docs.native.countResult"],
        ...(messages ? [claudeRequestId] : []),
        ["Retry-After", "docs.native.countRetry"],
      ]],
      ["docs.errorHttp", [
        ["502 relay_count_upstream_failure", "docs.error.countFailed"],
        ["503 relay_unavailable", "docs.native.countRetryUnavailable"],
      ]],
    ],
    sample: base => {
      const url = new URL(endpoint.path.replace("{model}", model), base).href;
      const auth = responses ? ['-H "Authorization: Bearer ${RELAY_API_KEY:?}"']
        : messages ? ['-H "x-api-key: ${RELAY_API_KEY:?}"', `-H 'anthropic-version: ${anthropicVersion}'`]
        : ['-H "x-goog-api-key: ${RELAY_API_KEY:?}"'];
      const body = responses ? { model, input: "Hello" }
        : messages ? { model, messages: [{ role: "user", content: "Hello" }] }
        : { contents: [{ role: "user", parts: [{ text: "Hello" }] }] };
      return {
        format: "curl",
        code: [`curl${messages ? " --include" : ""} -sS '${url}'`, ...auth, "-H 'Content-Type: application/json'", `--data '${json(body)}'`].join(" \\\n  "),
        response: {
          ...(messages ? { headers: `request-id: ${requestId}` } : {}),
          body: json(responses ? { object: "response.input_tokens", input_tokens: 12 } : { [result]: 12 }),
        },
      };
    },
    ...(protocol !== "responses" ? { python: (base: string) => nativePythonExample(base, protocol, "count") } : {}),
  };
}

function historyExample(base: string, operation: "chatCompletions" | "geminiInteractions"): NativeSample {
  const chat = operation === "chatCompletions";
  const url = new URL(endpoints[operation].path, base).href;
  const auth = chat ? "Authorization: Bearer" : "x-goog-api-key:";
  const body = chat
    ? { model: exampleModel, messages: [{ role: "user", content: "Reply OK." }], max_completion_tokens: 256 }
    : { model: exampleModel, input: "Reply OK.", generation_config: { max_output_tokens: 256 }, store: false };
  return {
    format: "curl",
    code: [`curl --include -sS '${url}'`, `-H "${auth} \${RELAY_API_KEY:?}"`,
      "-H 'Content-Type: application/json'", `--data '${json(body)}'`].join(" \\\n  "),
    response: { headers: requestIdHeader, body: json(chat ? {
      id: "chatcmpl_example", object: "chat.completion", model: "example-chat",
      choices: [{ index: 0, message: { role: "assistant", content: "OK" }, finish_reason: "stop" }],
      usage: { prompt_tokens: 8, completion_tokens: 2, total_tokens: 10 },
    } : {
      id: "interaction_example", object: "interaction", model: "example-interactions", status: "completed",
      steps: [{ type: "model_output", content: [{ type: "text", text: "OK" }] }],
      usage: { total_input_tokens: 8, total_output_tokens: 2, total_tokens: 10 },
    }) },
  };
}

export const nativeReferences: Partial<Record<DocsSection, NativeReference>> = {
  responsesCount: countReference("responses"),
  chatCompletions: {
    details: [
      ["docs.headers", [bearerHeader, ...commonHeaders]],
      ["docs.parameters", [
        ["model", "docs.param.model"], ["messages", "docs.native.chatHistory"],
        ["max_completion_tokens", "docs.native.chatLimit"], ["stream", "docs.param.stream"],
      ]],
      ["docs.result", [["choices[0].message.content", "docs.native.chatReply"], requestIdField]],
    ],
    sample: base => historyExample(base, "chatCompletions"),
  },
  messages: generationReference("messages"),
  messagesSse: generationReference("messages", true),
  messagesCount: countReference("messages"),
  messagesCache: {
    endpoint: endpoints.messages,
    details: [
      ["docs.parameters", [
        ["cache_control", "docs.native.claudeCache"],
        ["max_tokens: 0", "docs.native.claudePrewarm"],
        ["system, messages", "docs.native.claudeCachePrefix"],
      ]],
      ["docs.native.claudeUsage", messagesCacheFields],
    ],
    sample: base => ({
      format: "node", code: messagesCacheExample(base), response: messagesCacheUsageExample,
      label: "docs.native.claudeCacheOutput",
    }),
  },
  messagesThreads: {
    endpoint: { method: "POST", path: messageThreadPath },
    details: [["docs.parameters", messageThreadFields], ["docs.errorHttp", messageThreadErrors]],
    sample: base => ({ format: "node", code: messageThreadExample(base), response: messageThreadReply }),
  },
  gemini: generationReference("gemini"),
  geminiInteractions: {
    alternatePaths: [endpoints.geminiBetaInteractions.path],
    details: [
      ["docs.headers", nativeDocs.gemini.headers],
      ["docs.parameters", [
        ["model", "docs.param.model"], ["input", "docs.native.interactionHistory"],
        ["generation_config.max_output_tokens", "docs.native.interactionLimit"], ["stream", "docs.param.stream"],
      ]],
      ["docs.result", [["steps[].content", "docs.native.interactionReply"], requestIdField]],
    ],
    sample: base => historyExample(base, "geminiInteractions"),
  },
  geminiSse: generationReference("gemini", true),
  geminiCount: countReference("gemini"),
  geminiCache: {
    alternatePaths: geminiCacheFields.map(([operation]) => operation),
    details: [
      ["docs.operations", geminiCacheFields],
      ["docs.parameters", [["cachedContent", "docs.native.geminiCacheRef"]]],
    ],
    sample: base => ({ format: "node", code: geminiCacheExample(base), response: geminiCacheReply }),
  },
};

export function sectionEndpoint(section: DocsSection) {
  return docOperations[section] ?? nativeReferences[section]?.endpoint ??
    (isImageDocs(section) ? endpoints.imageGeneration : section === "streaming" ? endpoints.responses : undefined);
}
