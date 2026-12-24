import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import {
  docOperations, duplicateExample, endpoints, errors, exampleResponses, modelFields, responseFields, responseHeaders,
  socketExample, socketFields, socketReply, statusExample, statusFields, streamFailure, type Field,
} from "@/features/public/docsContent";
import { docsBranch, docsGroups, docsHref, docsSectionAt, isImageDocs, type DocsSection } from "@/features/public/docsLinks";
import { docsTerms, isDocsTerm } from "@/features/public/docsReferences";
import { imageCatalogParams, imageExample, imageHeaders, imageModels } from "@/features/public/imageDocs";
import {
  geminiCacheExample, geminiCacheReply, geminiStreamFailure, messageThreadExample, messageThreadReply,
  messagesCacheExample, messagesCacheUsageExample,
  messagesStreamFailure, nativeReferences, nativeRequestExample, nativeResponseExample,
} from "@/features/public/nativeDocs";
import { idempotentExample, sdkRequestExample, streamingExample, terminalExample } from "@/features/connection/examples";
import { clientConfig } from "@/features/landing/clientGuides";
import english from "@/i18n/messages/en.json" with { type: "json" };

const spec = Bun.YAML.parse(readFileSync(new URL("../../../../server/inference.openapi.yaml", import.meta.url), "utf8")) as {
  openapi: string;
  servers: { url: string }[];
  paths: Record<string, Record<string, { responses: Record<string, unknown> } & Record<string, unknown>>>;
  components: {
    schemas: Record<string, unknown> & { TextReceipt: { required: string[] } };
    responses: Record<string, { description: string; headers?: Record<string, unknown> }>;
  };
};

function references(value: unknown): string[] {
  if (value === null || typeof value !== "object") return [];
  return Object.entries(value).flatMap(([key, item]) => key === "$ref" ? [item] : references(item));
}

const origin = "https://relay.example:8443";
const base = `${origin}/v1`;
const key = "example-key";
const firstId = "9747ace8-be4f-4be2-b9b4-655d25c38ede";
const secondId = "0ba2cc8c-b6a2-4452-80e2-a1e86bc48799";
const statusUrl = (id: string) => `${origin}/api/hosted/v1/requests/${id}/status`;

function runExample(source: string, mocks: Record<string, unknown>): Promise<void> {
  // Run the displayed code with stubbed imports, process and network.
  const body = source.replace(/^import .*\n/gm, "");
  return runInNewContext(`(async () => {\n${body}\n})()`, { AbortSignal, ...mocks });
}

function fetchFixture(...replies: (Response | Error)[]) {
  const calls: { url: string; init: RequestInit }[] = [];
  return {
    calls,
    async fetch(url: string, init: RequestInit) {
      calls.push({ url, init });
      const reply = replies.shift();
      if (!reply || reply instanceof Error) throw reply ?? new Error(`Unexpected fetch: ${url}`);
      return reply;
    },
  };
}

test("the downloadable schema is standalone and covers only the client API", () => {
  const methods = Object.values(endpoints);
  expect(spec.openapi).toBe("3.1.0");
  expect(spec.servers[0]?.url).toBe("/");
  expect(Object.keys(spec.paths).sort()).toEqual([...new Set(methods.map(({ path }) => path))].sort());
  for (const [path, operations] of Object.entries(spec.paths)) {
    expect(Object.keys(operations).sort()).toEqual(methods.filter(item => item.path === path)
      .map(({ method }) => method.toLowerCase()).sort());
    for (const operation of Object.values(operations)) {
      expect(Object.keys(operation.responses)).toContain("429");
    }
  }
  for (const ref of references(spec)) {
    expect(ref).toStartWith("#/");
    const found = ref.slice(2).split("/").reduce<unknown>((object, key) =>
      object !== null && typeof object === "object" ? Reflect.get(object, key) : undefined, spec);
    expect(found).toBeDefined();
  }
});

test("every public worker operation describes the edge 502", () => {
  const { responses, schemas } = spec.components;
  const noRetry = { $ref: "#/components/headers/NoRetry" };
  const edge = "#/components/schemas/EdgeFailure";
  expect(schemas.EdgeFailure).toHaveProperty("allOf.1.properties.error.properties.code.const", "relay_edge_refused");
  expect(responses.EdgeBadGateway?.headers).toEqual({ "X-Should-Retry": noRetry });
  for (const operations of Object.values(spec.paths)) for (const { responses: replies } of Object.values(operations)) {
    const reply = replies["502"] as { $ref?: string } | undefined;
    const response = reply?.$ref ? responses[reply.$ref.split("/").at(-1)!] : reply;
    expect(references(response)).toContain(edge);
    expect(response).toHaveProperty("headers.X-Should-Retry", noRetry);
  }
  const image = responses.ImageBadGateway;
  expect(image).toHaveProperty("description", expect.stringContaining("confirms the hold was released"));
  expect(image).toHaveProperty("content.application/json.schema.oneOf.1.allOf.1.properties.error.properties.code.const", "relay_image_rejected");
  expect(responses.GeminiCacheBadGateway?.description).toContain("relay_cache_unavailable");
});

test("documentation routes are unique and method badges match the downloadable schema", () => {
  const sections = new Set<DocsSection>();
  for (const { topics } of docsGroups) for (const topic of topics) {
    for (const section of typeof topic === "string" ? [topic] : topic.sections) {
      expect(sections.has(section)).toBe(false);
      sections.add(section);
      expect(docsSectionAt(new URL(docsHref(section), origin).search)).toBe(section);
      expect(docsBranch(section)).toBe(typeof topic === "string" ? undefined : topic);
    }
  }
  for (const { method, path } of Object.values(docOperations)) {
    const operation = spec.paths[path.split("?", 1)[0]!]![method === "WS" ? "get" : method.toLowerCase()];
    expect(operation).toBeDefined();
    if (method === "WS") expect(operation?.responses).toHaveProperty("101");
  }
  for (const topic of ["streaming", "messagesSse", "messagesCache", "messagesThreads", "geminiCache"] as const) {
    expect(docOperations[topic]).toBeUndefined();
  }
});

test("native counting examples match the separate methods and have no generation controls", () => {
  for (const [section, path, samplePath, field, headerName, requestFields, prefix, failure] of [
    ["responsesCount", endpoints.responsesCount.path, endpoints.responsesCount.path, "input_tokens", "Authorization", ["input", "model"], "Responses", "Failure"],
    ["messagesCount", endpoints.messagesCount.path, endpoints.messagesCount.path, "input_tokens", "x-api-key", ["messages", "model"], "Messages", "MessagesFailure"],
    ["geminiCount", endpoints.geminiCount.path, endpoints.geminiCount.path.replace("{model}", "example-gemini"), "totalTokens", "x-goog-api-key", ["contents"], "Gemini", "GeminiFailure"],
  ] as const) {
    const operation = spec.paths[path]?.post;
    const sample = nativeReferences[section]!.sample(base);
    expect(operation).toBeDefined();
    const replies = operation!.responses;
    const busy = `${prefix}CountBusy`;
    const unavailable = `${prefix}CountUnavailable`;
    const diagnostic = section === "messagesCount"
      ? { "request-id": { $ref: "#/components/headers/MessagesRequestId" } } : {};
    expect(Object.keys(replies).sort()).toEqual(["200", "400", "401", "403", "413", "429", "502", "503"]);
    expect(replies["429"]).toEqual({ $ref: `#/components/responses/${busy}` });
    expect(spec.components.responses[busy]!.headers).toEqual({
      "Retry-After": { $ref: "#/components/headers/CountRetryAfter" },
      "X-Should-Retry": { $ref: "#/components/headers/CountRetryAdvice" },
      ...diagnostic,
    });
    expect(replies["503"]).toEqual({ $ref: `#/components/responses/${unavailable}` });
    expect(spec.components.responses[unavailable]!.headers ?? {}).toEqual(diagnostic);
    expect(references(spec.components.responses[unavailable])).toContain(`#/components/schemas/${failure}`);
    expect(spec.components.responses[unavailable]!.description).toContain("relay_unavailable");
    for (const [status, code] of [
      ["400", "relay_count_rejected"], ["403", "relay_count_unavailable"],
      ["413", "relay_request_too_large"],
    ] as const) {
      expect(replies[status]).not.toHaveProperty("$ref");
      expect(replies[status]).toHaveProperty("description", expect.stringContaining(code));
      expect(replies[status]).toHaveProperty("headers", {
        "X-Should-Retry": { $ref: "#/components/headers/NoRetry" },
        ...diagnostic,
      });
      expect(references(replies[status])).toContain(`#/components/schemas/${failure}`);
    }
    expect(replies["502"]).toHaveProperty("description", expect.stringContaining("relay_count_upstream_failure"));
    expect(references(replies["502"])).toContain(`#/components/schemas/${failure}`);
    if (section === "messagesCount") {
      expect(replies["502"]).toHaveProperty("headers.request-id.schema.format", "uuid");
      expect(replies["502"]).not.toHaveProperty("headers.request-id.required", true);
      expect(replies["401"]).toHaveProperty("headers", {
        "WWW-Authenticate": { schema: { const: "Bearer" } },
        "X-Should-Retry": { $ref: "#/components/headers/NoRetry" },
        ...diagnostic,
      });
      expect(replies["200"]).toHaveProperty("headers", diagnostic);
      expect(sample.code).toContain("curl --include ");
      expect(sample.response.headers).toMatch(/^request-id: [a-f0-9-]+$/);
    } else {
      expect(sample.response.headers).toBeUndefined();
    }
    expect(sample.code).toContain(`${origin}${samplePath}`);
    expect(sample.code).toContain(`-H "${headerName}: `);
    expect(sample.code).not.toContain("Idempotency-Key");
    expect(Object.keys(JSON.parse(sample.code.match(/--data '([\s\S]+)'$/)![1]!)).sort()).toEqual([...requestFields]);
    const reply = section === "responsesCount" ? { object: "response.input_tokens", [field]: 12 } : { [field]: 12 };
    expect(JSON.parse(sample.response.body)).toEqual(reply);
    const success = replies["200"] as { content: { "application/json": { schema: { required: string[] } } } };
    expect([...success.content["application/json"].schema.required].sort()).toEqual(Object.keys(reply).sort());
  }
});

test("Claude errors expose the SDK's diagnostic ID separately from the accounting ID", () => {
  const messages = spec.paths[endpoints.messages.path]!.post!.responses;
  const diagnostic = { $ref: "#/components/headers/MessagesRequestId" };
  for (const reply of [messages["200"], messages["400"], messages["404"], spec.components.responses.MessagesRefusal]) {
    expect(reply).toHaveProperty("headers.request-id", diagnostic);
    expect(reply).toHaveProperty("headers.X-Request-Id.$ref", "#/components/headers/RequestId");
  }
  expect(spec.components.schemas.MessagesFailure).toHaveProperty("required", ["type", "error", "request_id"]);
  expect(spec.components.schemas.MessagesFailure).toHaveProperty("properties.request_id", expect.objectContaining({
    type: "string", format: "uuid",
  }));
});

test("count schemas share native input definitions without enabling generation", () => {
  const { ResponsesCountRequest, ResponsesCountTextMessage, MessagesCountRequest, MessagesRequest, MessagesHistory } = spec.components.schemas;
  expect(ResponsesCountRequest).toHaveProperty("properties.input.oneOf", [
    { type: "string", minLength: 1 },
    {
      type: "array", minItems: 1, items: { oneOf: [
        { $ref: "#/components/schemas/ResponsesCountTextMessage" },
        { $ref: "#/components/schemas/ResponsesAssistantTextItem" },
      ] },
    },
  ]);
  const part = "properties.content.oneOf.1.items";
  expect(ResponsesCountTextMessage).toHaveProperty(`${part}.additionalProperties`, false);
  expect(ResponsesCountTextMessage).not.toHaveProperty(`${part}.properties.prompt_cache_breakpoint`);
  expect(ResponsesCountTextMessage).toHaveProperty("allOf.0.then.not.required", ["phase"]);
  for (const [name, ref] of Object.entries({
    messages: "History", system: "Text", tools: "Tools", tool_choice: "ToolChoice",
    thinking: "Thinking", output_config: "OutputConfig", cache_control: "CacheControl",
  })) {
    for (const schema of [MessagesRequest, MessagesCountRequest]) {
      expect(schema).toHaveProperty(`properties.${name}.$ref`, `#/components/schemas/Messages${ref}`);
    }
  }
  expect(MessagesCountRequest).toHaveProperty("additionalProperties", false);
  for (const field of ["max_tokens", "stream", "thread", "stop_sequences", "metadata"]) {
    expect(MessagesCountRequest).not.toHaveProperty(`properties.${field}`);
  }
  expect(MessagesHistory).toHaveProperty("items.if.properties.role.const", "assistant");
  expect(MessagesHistory).toHaveProperty("items.then.properties.content.items.oneOf", [
    { $ref: "#/components/schemas/MessagesTextBlock" }, { $ref: "#/components/schemas/MessagesToolUse" },
    { $ref: "#/components/schemas/MessagesThinkingBlock" },
  ]);
  expect(MessagesHistory).toHaveProperty("items.else.properties.content.items.oneOf", [
    { $ref: "#/components/schemas/MessagesTextBlock" }, { $ref: "#/components/schemas/MessagesToolResult" },
    { $ref: "#/components/schemas/MessagesImageBlock" },
  ]);
  const { MessagesImageBlock, MessagesToolResult, MessagesOutputConfig } = spec.components.schemas;
  expect(MessagesImageBlock).toHaveProperty("properties.source.properties.type.const", "base64");
  expect(MessagesImageBlock).toHaveProperty("properties.source.properties.media_type.enum", ["image/png", "image/jpeg", "image/webp"]);
  expect(MessagesToolResult).toHaveProperty(`${part}.oneOf.1.$ref`, "#/components/schemas/MessagesImageBlock");
  expect(MessagesOutputConfig).toHaveProperty("minProperties", 1);
  expect(MessagesOutputConfig).toHaveProperty("properties.format.properties.type.const", "json_schema");
  expect(MessagesRequest).toHaveProperty("properties.metadata.properties.user_id.maxLength", 8192);
  expect(spec.paths[endpoints.geminiCount.path]!.post).toHaveProperty("description", expect.stringContaining("cachedContent, tools and media"));
  const item = "content.application/json.schema.properties.data.items";
  const models = spec.paths[endpoints.models.path]!.get!.responses["200"];
  expect(models).toHaveProperty(`${item}.properties.count_tokens`, expect.objectContaining({
    const: true, description: expect.stringContaining("Omitted when unavailable."),
  }));
  expect(models).not.toHaveProperty(`${item}.required`, expect.arrayContaining(["count_tokens"]));
});

test("Responses history preserves incomplete assistant items and refusals", () => {
  const { ResponsesAssistantTextItem, ResponsesTextInput, ResponsesWebSocketCreate } = spec.components.schemas;
  expect(ResponsesAssistantTextItem).toHaveProperty("properties.status.enum", ["completed", "incomplete"]);
  expect(ResponsesAssistantTextItem).toHaveProperty("properties.content.items.oneOf", [
    expect.objectContaining({ properties: expect.objectContaining({ type: { const: "output_text" } }) }),
    {
      type: "object", additionalProperties: false, required: ["type", "refusal"],
      properties: { type: { const: "refusal" }, refusal: { type: "string" } },
    },
  ]);
  for (const input of [ResponsesTextInput, ResponsesWebSocketCreate]) {
    expect(references(input)).toContain("#/components/schemas/ResponsesAssistantTextItem");
  }
});

test("WebSocket parent loss uses the native error and keeps Relay's receipt optional", () => {
  const { ResponsesWebSocketError } = spec.components.schemas;
  expect(ResponsesWebSocketError).toHaveProperty("required", ["type", "status", "error"]);
  expect(ResponsesWebSocketError).toHaveProperty("allOf.0.if.properties.error.properties.code.const", "previous_response_not_found");
  expect(ResponsesWebSocketError).toHaveProperty("allOf.0.then.properties.error.properties", {
    type: { const: "invalid_request_error" }, param: { const: "previous_response_id" },
  });
  expect(errors).toContainEqual(["WS 400", "previous_response_not_found", "continuationUnavailable"]);
});

test("Gemini continuations are documented on both generation transports, not token counts", () => {
  const { GeminiRequest, GeminiResult, GeminiCountRequest } = spec.components.schemas;
  expect(GeminiRequest).toHaveProperty("properties.continuationToken.minLength", 1);
  expect(GeminiRequest).toHaveProperty("properties.generationConfig.properties.maxOutputTokens.description", expect.stringContaining("across all hops"));
  expect(GeminiRequest).toHaveProperty("properties.generationConfig.properties.thinkingConfig.properties.thinkingLevel.enum",
    expect.arrayContaining(["HIGH", "high"]));
  expect(GeminiResult).toHaveProperty("properties.candidates.items.properties.continuationToken.type", "string");
  expect(GeminiCountRequest).not.toHaveProperty("oneOf.1.properties.generateContentRequest.properties.continuationToken");
  for (const section of ["gemini", "geminiSse"] as const) {
    expect(nativeReferences[section]!.details.flatMap(([, fields]) => fields.map(([name]) => name))).toContain("continuationToken");
    expect(nativeReferences[section]!.python!(base)).toContain("automatic_continuation=False");
  }
});

test("JSON replies and parsed SSE data have SDK schemas without changing SSE framing", () => {
  const { ResponsesResult, ResponsesUsage, GeminiResult, GeminiUsage, GeminiOutputPart, ResponsesWebSocketEvent } =
    spec.components.schemas;
  for (const [endpoint, jsonSchema, sseSchema] of [
    [endpoints.responses, "ResponsesResult", "ResponsesSseEvent"],
    [endpoints.messages, "MessagesResult", "MessagesSseEvent"],
    [endpoints.gemini, "GeminiResult", "GeminiSseData"],
  ] as const) {
    const result = spec.paths[endpoint.path]!.post!.responses["200"];
    expect(result).toHaveProperty("content.application/json.schema.$ref", `#/components/schemas/${jsonSchema}`);
    const streamPath = endpoint === endpoints.gemini ? endpoints.geminiStream.path : endpoint.path;
    const stream = spec.paths[streamPath]!.post!.responses["200"];
    expect(stream).toHaveProperty("content.text/event-stream.schema.type", "string");
    expect(stream).toHaveProperty("content.text/event-stream.x-sse.dataSchema.$ref", `#/components/schemas/${sseSchema}`);
  }
  expect(ResponsesResult).toHaveProperty("properties.usage.$ref", "#/components/schemas/ResponsesUsage");
  expect(ResponsesUsage).toHaveProperty("properties.input_tokens_details.properties.cached_tokens.$ref", "#/components/schemas/TokenCounter");
  expect(GeminiResult).toHaveProperty("properties.candidates.items.properties.content.properties.parts.items.$ref", "#/components/schemas/GeminiOutputPart");
  expect(GeminiOutputPart).toHaveProperty("properties.text.type", "string");
  expect(GeminiUsage).toHaveProperty("properties.thoughtsTokenCount.$ref", "#/components/schemas/TokenCounter");
  expect(references(ResponsesWebSocketEvent)).toContain("#/components/schemas/ResponsesWebSocketError");
});

test("Gemini model text can carry a signature in conversation input but not cache creation", () => {
  const schemas = spec.components.schemas;
  const history = "#/components/schemas/GeminiConversationContents";
  const modelPart = "#/components/schemas/GeminiModelTextPart";
  expect(schemas.GeminiRequest).toHaveProperty("properties.contents.$ref", history);
  expect(schemas.GeminiCountRequest).toHaveProperty("oneOf.0.properties.contents.$ref", history);
  expect(schemas.GeminiCountRequest).toHaveProperty("oneOf.1.properties.generateContentRequest.properties.contents.$ref", history);
  expect(schemas.GeminiConversationContents).toHaveProperty("items.oneOf.0.properties.parts.$ref", "#/components/schemas/GeminiTextParts");
  expect(schemas.GeminiConversationContents).toHaveProperty("items.oneOf.1.properties.role.const", "model");
  expect(schemas.GeminiConversationContents).toHaveProperty("items.oneOf.1.properties.parts.items.$ref", modelPart);
  expect(schemas.GeminiModelTextPart).toMatchObject({
    additionalProperties: false,
    anyOf: [{ required: ["text"], properties: { text: { minLength: 1 } } }, { required: ["thoughtSignature"] }],
    properties: { text: { type: "string" }, thought: { type: "boolean" }, thoughtSignature: { type: "string", minLength: 1 } },
  });
  expect(schemas.GeminiCacheCreate).toHaveProperty("properties.contents.$ref", "#/components/schemas/GeminiTextContents");
  expect(schemas.GeminiSystemInstruction).toHaveProperty("properties.parts.$ref", "#/components/schemas/GeminiTextParts");
});

test("inline documentation references resolve to one definition in the destination section", () => {
  const fields: Partial<Record<DocsSection, readonly Field[]>> = {
    status: statusFields, models: modelFields, responses: [...responseHeaders, ...responseFields], websocket: socketFields,
    imageGeneration: imageHeaders, imageModels: imageCatalogParams,
  };
  const anchors = (section: DocsSection) => section === "errors" ? errors.map(([, code]) => code)
    : [...(fields[section] ?? []), ...(nativeReferences[section]?.details.flatMap(([, entries]) => entries) ?? [])]
      .flatMap(([, , anchor, defines]) => [...(anchor ? [anchor] : []), ...(defines ?? [])].map(term => docsTerms[term][2]));
  const used = Object.entries(english).filter(([key]) => key.startsWith("docs."))
    .flatMap(([, text]) => [...text.replace(/`[^`]+`/g, "").matchAll(/\{(\w+)\}/g)].map(match => match[1]!))
    .filter(slot => slot !== "name");
  expect(new Set(used)).toEqual(new Set(Object.keys(docsTerms)));
  for (const term of used) {
    if (!isDocsTerm(term)) throw new Error(`Unknown documentation term: ${term}`);
    const [, section, fragment] = docsTerms[term];
    const link = new URL(docsHref(section, fragment), origin);
    expect(docsSectionAt(link.search)).toBe(section);
    if (fragment) {
      expect(link.hash).toBe(`#${fragment}`);
      expect(anchors(section).filter(id => id === fragment), term).toHaveLength(1);
    }
  }
});

test("image examples share the published request envelope and save the response bytes", async () => {
  const { ImageModelId, ImagePreset, ImageGenerationRequest, ImageGenerationResult, TextReceipt } = spec.components.schemas;
  // Model syntax is fixed, but access is decided by the key's live image catalog.
  expect(ImageModelId).toMatchObject({ type: "string", maxLength: 128,
    pattern: "^[a-zA-Z0-9][a-zA-Z0-9._:/-]*$", examples: Object.values(imageModels) });
  expect(ImageModelId).not.toHaveProperty("enum");
  expect(ImageModelId).toHaveProperty("description", expect.stringContaining("GET /v1/images/models"));
  for (const [schema, field] of [[ImageGenerationRequest, "model"], [spec.components.schemas.ImageEditRequest, "model"],
    [spec.components.schemas.ImageModelOffer, "id"]] as const)
    expect(schema).toHaveProperty(`properties.${field}.$ref`, "#/components/schemas/ImageModelId");
  expect(ImagePreset).toMatchObject({ enum: ["square", "landscape", "portrait", "square_2k"], default: "square" });
  expect(ImageGenerationRequest).toHaveProperty("required", ["model", "prompt"]);
  expect(ImageGenerationRequest).toHaveProperty("properties.preset.$ref", "#/components/schemas/ImagePreset");
  expect(ImageGenerationResult).toHaveProperty("properties.data.items.required", ["b64_json", "mime_type", "width", "height"]);
  expect(TextReceipt).toHaveProperty("properties.operation.enum", ["image_generation", "image_edit"]);
  expect(TextReceipt).toHaveProperty("properties.image_count.enum", [1, null]);
  for (const section of ["gptImage", "nanoBanana", "grokImagine"] as const) {
    expect(isImageDocs(docsSectionAt(new URL(docsHref(section), origin).search))).toBe(true);
    const curl = imageExample(base, section, "curl").code;
    expect(curl).toContain(`"${origin}/v1/images/generations"`);
    expect(JSON.parse(curl.match(/--data '([\s\S]+)'$/)![1]!)).toEqual({
      model: imageModels[section], prompt: expect.any(String), preset: "square",
    });
    const files: { file: string; contents: string }[] = [];
    const http = fetchFixture(Response.json({ data: [{ mime_type: "image/jpeg", b64_json: "dGVzdA==" }] }));
    await runExample(imageExample(base, section, "node").code, {
      ...http, process: { env: { RELAY_API_KEY: key, RELAY_OPERATION_ID: firstId } },
      console: { log() {} }, Buffer, writeFile: (file: string, bytes: Buffer) => {
        files.push({ file, contents: bytes.toString() });
      },
    });
    expect(http.calls[0]).toMatchObject({
      url: `${origin}/v1/images/generations`,
      init: { method: "POST", headers: { Authorization: `Bearer ${key}`, "Idempotency-Key": firstId } },
    });
    expect(JSON.parse(String(http.calls[0]?.init.body)).model).toBe(imageModels[section]);
    expect(files).toEqual([{ file: "image.jpg", contents: "test" }]);
  }
});

test("only legacy square offers may omit both measured image dimensions", () => {
  const catalog = spec.paths[endpoints.imageModels.path]!.get!.responses["200"];
  expect(catalog).toHaveProperty("content.application/json.schema.properties.data.items.$ref", "#/components/schemas/ImageModelOffer");
  expect(spec.components.schemas.ImageModelOffer).toHaveProperty("oneOf", [
    {
      type: "object", required: ["preset"],
      properties: { preset: { type: "string", const: "square" }, width: false, height: false },
    },
    {
      type: "object", required: ["preset", "width", "height"],
      properties: {
        preset: { $ref: "#/components/schemas/ImagePreset" },
        width: { $ref: "#/components/schemas/ImageDimension" },
        height: { $ref: "#/components/schemas/ImageDimension" },
      },
    },
  ]);
});

test("the edit example uploads one file and uses the separately priced edit catalog", async () => {
  const edit = spec.paths[endpoints.imageEdits.path]?.post;
  expect(edit).toHaveProperty("requestBody.content.multipart/form-data.schema.$ref", "#/components/schemas/ImageEditRequest");
  expect(spec.components.schemas.ImageEditRequest).toHaveProperty("required", ["model", "prompt", "image"]);
  expect(spec.components.schemas.ImageEditRequest).toHaveProperty("properties.preset.$ref", "#/components/schemas/ImagePreset");
  expect(spec.paths[endpoints.imageModels.path]?.get?.parameters).toEqual([
    expect.objectContaining({ name: "operation", in: "query", schema: {
      type: "string", enum: ["generate", "edit"], default: "generate",
    } }),
    expect.objectContaining({ name: "preset", in: "query", schema: {
      $ref: "#/components/schemas/ImagePreset",
    } }),
  ]);
  expect(imageExample(base, "imageModels", "curl").code).toContain("?operation=generate&preset=square");
  expect(imageExample(base, "imageEdits", "curl").code).toContain('-F "image=@input.png"');
  expect(imageExample(base, "imageEdits", "powershell").code).toContain("-Form $form");
  expect(imageExample(base, "imageEdits", "python").code).toContain("client.images.with_raw_response.edit(");
  const http = fetchFixture(Response.json({ data: [{ mime_type: "image/png", b64_json: "dGVzdA==" }] }));
  const files: { file: string; contents: string }[] = [];
  await runExample(imageExample(base, "imageEdits", "node").code, {
    ...http, Blob, FormData, Buffer,
    process: { env: { RELAY_API_KEY: key, RELAY_OPERATION_ID: firstId } },
    console: { log() {} },
    readFile: (file: string) => { expect(file).toBe("input.png"); return Buffer.from("fixture"); },
    writeFile: (file: string, bytes: Buffer) => { files.push({ file, contents: bytes.toString() }); },
  });
  expect(http.calls[0]).toMatchObject({ url: `${origin}/v1/images/edits`, init: {
    method: "POST", headers: { Authorization: `Bearer ${key}`, "Idempotency-Key": firstId }, redirect: "error",
  } });
  const form = http.calls[0]?.init.body as FormData;
  expect(Array.from(form.keys())).toEqual(["model", "prompt", "preset", "image"]);
  expect(form.get("model")).toBe(imageModels.gptImage);
  expect(form.get("preset")).toBe("square");
  expect(await (form.get("image") as File).text()).toBe("fixture");
  expect(files).toEqual([{ file: "edited.png", contents: "test" }]);
});

test("the control API references the same receipt and execution schemas", () => {
  const control = Bun.YAML.parse(readFileSync(new URL("../../../../server/openapi.yaml", import.meta.url), "utf8")) as {
    components: { schemas: Record<string, { $ref?: string }> };
  };
  for (const name of ["TextReceipt", "RequestExecution"]) {
    expect(control.components.schemas[name]?.$ref).toBe(`inference.openapi.yaml#/components/schemas/${name}`);
    expect(spec.components.schemas).toHaveProperty(name);
  }
});

test("JSON examples distinguish request IDs from provider IDs and show all receipt fields", () => {
  const model = JSON.parse(exampleResponses.models.body).data[0];
  const reply = JSON.parse(exampleResponses.responses.body);
  const receipt = JSON.parse(exampleResponses.status.body);
  expect(reply.model).toBe(model.id);
  expect(Object.keys(receipt.data).sort()).toEqual([...spec.components.schemas.TextReceipt.required].sort());
  expect(exampleResponses.responses.headers).toBe(`x-request-id: ${receipt.data.request_id}`);
  expect(duplicateExample.headers).toContain(exampleResponses.responses.headers);
  expect(receipt.meta.request_id).not.toBe(receipt.data.request_id);
  expect(reply.id).not.toBe(receipt.data.request_id);
  expect(receipt.data.charge_micro_usd).toBe("360");
  expect(JSON.parse(duplicateExample.body).error).toEqual({
    type: "relay_error", code: "relay_request_in_progress", message: "This operation is already in progress. Check its status instead of sending it again.",
  });
});

test("the model list distinguishes per-model limits from the JSON size error", () => {
  const { data } = JSON.parse(exampleResponses.models.body);
  expect(data.length).toBeGreaterThan(1);
  for (const model of data) {
    expect(model.max_input_bytes).toBeGreaterThan(64 * 1024);
    expect(model.max_input_bytes).toBeLessThanOrEqual(4 * 1024 * 1024);
    expect(model.max_output_tokens).toBeGreaterThan(128);
  }
  for (const [path, methods] of Object.entries(spec.paths)) {
    for (const [method, operation] of Object.entries(methods)) {
      if (method === "post" || method === "patch") {
        expect(operation.responses, `${method} ${path}`).toHaveProperty("413");
      }
    }
  }
});

test("SSE examples contain ordered native frames and a different shape for errors", () => {
  const frames = exampleResponses.streaming.body.trimEnd().split("\n\n").map(frame => {
    const [event, data] = frame.split("\n");
    const payload = JSON.parse(data!.slice("data: ".length));
    expect(event).toBe(`event: ${payload.type}`);
    return payload;
  });
  expect(frames.map(frame => frame.type)).toEqual(["response.created", "response.output_text.delta", "response.completed"]);
  expect(frames.map(frame => frame.sequence_number)).toEqual([0, 1, 2]);
  expect(frames[0].response.id).toBe(frames[2].response.id);
  expect(frames[1].delta).toBe(frames[2].response.output[0].content[0].text);
  expect(streamFailure.body).toStartWith("event: error\n");
  expect(JSON.parse(streamFailure.body.split("data: ")[1]!)).toEqual({
    type: "error", code: "relay_outcome_pending", message: "The request may have run. Check its status before resending it to avoid duplicate work or charges.", param: null, sequence_number: 2,
  });
});

test("the idempotency example preserves the body on a repeat and exposes response headers", () => {
  const base = "https://relay.example/v1";
  const first = terminalExample(base, "text", "Bash", { includeHeaders: true });
  const retry = idempotentExample(base);
  expect(retry).toBe(first.replace("  -H 'Content-Type", '  -H "Idempotency-Key: ${RELAY_OPERATION_ID:?}" \\\n  -H \'Content-Type'));
  expect(first).toContain("curl --include");
  expect(streamingExample(base)).toContain("curl --include -sS --no-buffer");
});

test("SDK stream readers expose the header before consuming events and require a terminal event", () => {
  const base = "https://relay.example/v1";
  const python = sdkRequestExample(base, "streaming", "python", "env");
  const node = sdkRequestExample(base, "streaming", "node", "env");
  expect(python.indexOf('reply.headers["x-request-id"]')).toBeLessThan(python.indexOf("for event in reply.parse()"));
  expect(node.indexOf('console.error("X-Request-Id:", request_id)')).toBeLessThan(node.indexOf("for await (const event of events)"));
  for (const code of [python, node]) {
    expect(code).toContain(base);
    expect(code).toContain("response.completed");
    expect(code).toContain("response.incomplete");
    expect(code).toContain("Stream ended before a terminal event");
  }
  expect(python).toContain("max_retries=0");
  expect(node).toContain("maxRetries: 0");
});

test("the copied Hosted Codex profile disables automatic generation retries", () => {
  expect(Bun.TOML.parse(clientConfig("codex", base, "Relay", "Bash"))).toMatchObject({
    model_provider: "hosted",
    model_providers: { hosted: {
      base_url: base, env_key: "RELAY_API_KEY", wire_api: "responses",
      supports_websockets: false, request_max_retries: 0, stream_max_retries: 0,
    } },
    features: { unbounded_connection_retries: false },
  });
});

test("status examples all target the Hosted origin and send the same bearer credential", () => {
  const base = "https://relay.example:8443/v1";
  for (const language of [undefined, "python", "node"] as const) {
    const code = statusExample(base, language);
    expect(code).toContain("https://relay.example:8443/api/hosted/v1/requests/REQUEST_ID/status");
    expect(code).not.toContain(`${base}/api/`);
    expect(code).toContain("Bearer ");
    expect(code).toContain("RELAY_API_KEY");
  }
});

test("the WebSocket example uses the native upgrade and continues by response ID", () => {
  const code = socketExample("https://relay.example:8443/v1");
  expect(docsHref("websocket")).toBe("/docs?section=websocket");
  expect(docsSectionAt("?section=websocket")).toBe("websocket");
  expect(code).toContain('new WebSocket("wss://relay.example:8443/v1/responses"');
  expect(code).toContain("Authorization: `Bearer ${key}`");
  expect(code).toContain('"X-Relay-Responses-Transport": "upstream"');
  expect(code).toContain("perMessageDeflate: { threshold: 4096 }");
  expect(code).toContain('type: "response.create"');
  expect(code).toContain('create("What did you just say?", event.response.id)');
  expect(code).toContain("relay_idempotency_key: randomUUID()");
  expect(code).not.toContain("stream: true");
  const upgrade = spec.paths[endpoints.websocket.path]!.get!;
  expect(upgrade.responses).toHaveProperty("101");
  expect(upgrade.parameters).toContainEqual(expect.objectContaining({
    name: "X-Relay-Responses-History", in: "header", schema: { type: "string", const: "append-only" },
  }));
  expect(upgrade["x-websocket"]).toHaveProperty("clientEvent", "response.create");
  expect(upgrade["x-websocket"]).toMatchObject({
    clientSchemas: {
      sse_bridge: { $ref: "#/components/schemas/ResponsesWebSocketBridgeCreate" },
      upstream: { $ref: "#/components/schemas/ResponsesWebSocketCreate" },
    },
    serverEventSchema: { $ref: "#/components/schemas/ResponsesWebSocketEvent" },
    relayErrorSchema: { $ref: "#/components/schemas/ResponsesWebSocketError" },
  });
  const event = JSON.parse(socketReply.body);
  expect(event.type).toBe("response.completed");
  expect(event.response.id).not.toBe(event.relay_request_id);
  expect(event.stream_id).toBe("main");
});

test("WebSocket upgrade refusals do not advertise a turn request ID", () => {
  const responses = spec.paths[endpoints.websocket.path]!;
  const name = "ResponsesWebSocketHandshakeRefusal";
  const failure = spec.components.responses[name];
  for (const status of ["400", "405", "503"]) {
    expect(responses.get!.responses[status]).toEqual({ $ref: `#/components/responses/${name}` });
  }
  expect(failure?.headers).toEqual({ "X-Should-Retry": { $ref: "#/components/headers/NoRetry" } });
  expect(references(failure)).toContain("#/components/schemas/Failure");
  const busy = "ResponsesWebSocketHandshakeBusy";
  expect(responses.get!.responses["429"]).toEqual({ $ref: `#/components/responses/${busy}` });
  expect(spec.components.responses[busy]?.headers).toEqual({
    "Retry-After": { $ref: "#/components/headers/RetryAfter" },
  });
  expect(responses.post!.responses["429"]).toEqual({ $ref: "#/components/responses/Refusal" });
});

async function socketFixture() {
  const wire = fetchFixture(Response.json({ data: { execution: "uncertain" } }));
  const listeners = new Map<string, (frame?: string) => unknown>();
  const sent: { previous_response_id: string | null }[] = [];
  const logs: unknown[][] = [];
  const process = { env: { RELAY_API_KEY: key }, stdout: { write() {} }, exitCode: 0 };
  let closed = false;
  class TestSocket {
    on(event: string, listener: (frame?: string) => unknown) { listeners.set(event, listener); }
    send(frame: string) { sent.push(JSON.parse(frame)); }
    close() { closed = true; }
  }
  await runExample(socketExample(base), {
    WebSocket: TestSocket, randomUUID: () => crypto.randomUUID(), process, fetch: wire.fetch,
    console: { error: (...args: unknown[]) => logs.push(args) },
  });
  listeners.get("open")!();
  return {
    ...wire, sent, logs, process,
    event: (frame: object) => listeners.get("message")!(JSON.stringify(frame)),
    disconnect: async () => listeners.get("close")!(),
    get closed() { return closed; },
  };
}

test.each(["missing", "known"] as const)("a broken WebSocket only checks the active turn (ID %s)", async id => {
  const known = id === "known";
  const socket = await socketFixture();
  await socket.event({ type: "response.completed", relay_request_id: firstId, response: { id: "resp_turn_one" } });
  if (known) await socket.event({ type: "response.created", relay_request_id: secondId });
  await socket.disconnect();
  expect(socket.sent.map(turn => turn.previous_response_id)).toEqual([null, "resp_turn_one"]);
  expect(socket.calls.map(call => call.url)).toEqual(known ? [statusUrl(secondId)] : []);
  if (known) expect(socket.calls[0]?.init.headers).toEqual({ Authorization: `Bearer ${key}` });
  expect(socket.process.exitCode).toBe(1);
  expect(socket.logs.flat()).toContain("Socket closed before a terminal event; outcome unknown.");
});

test.each([
  ["response.completed", secondId], ["response.incomplete", secondId],
  ["response.failed", secondId], ["error", secondId], ["error", undefined],
] as const)("a WebSocket %s terminal (ID %s) only reconciles an unsuccessful turn", async (type, id) => {
  const socket = await socketFixture();
  await socket.event({ type: "response.completed", relay_request_id: firstId, response: { id: "resp_turn_one" } });
  await socket.event({ type, relay_request_id: id, ...(type === "error" ? { error: { code: "relay_upstream_failed" } } : {}) });
  expect(socket.closed).toBe(true);
  await socket.disconnect();
  expect(socket.calls.map(call => call.url)).toEqual(type !== "response.completed" && id ? [statusUrl(id)] : []);
  expect(socket.sent.map(turn => turn.previous_response_id)).toEqual([null, "resp_turn_one"]);
  expect(socket.process.exitCode).toBe(type === "response.completed" ? 0 : 1);
  if (type === "error") expect(socket.logs.flat()).toContain("relay_upstream_failed");
  expect(socket.logs.flat()).not.toContain("Socket closed before a terminal event; outcome unknown.");
});

test("the schema distinguishes JSON prewarm from text generation", () => {
  const schemas = spec.components.schemas;
  expect(spec.paths[endpoints.responses.path]!.post).toHaveProperty(
    "requestBody.content.application/json.schema.allOf.0.then.not.required", ["max_output_tokens"],
  );
  expect(schemas.ResponsesCacheOptions).toHaveProperty("properties.prewarm.type", "boolean");
  expect(schemas.MessagesRequest).toHaveProperty("properties.max_tokens.minimum", 0);
  expect(schemas.CacheWriteTerms).toHaveProperty("properties.prewarm_json");
  expect(schemas.ResponsesWebSocketProfile).toHaveProperty("properties.features.items.enum", [
    "continuation", "function_tools", "reasoning", "warmup", "cache_prewarm",
  ]);
  expect(schemas.ResponsesWebSocketProfile).toHaveProperty("properties.cache_write_ttls.$ref", "#/components/schemas/ResponsesCacheWriteModes");
  expect(schemas.ResponsesCacheWriteModes).toHaveProperty("items.items.$ref", "#/components/schemas/ResponsesCacheTtl");
  expect(schemas.ResponsesCacheTtl).toHaveProperty("enum", ["30m", "12h"]);
});

test("prewarm schemas require real cache markers, not null placeholders", () => {
  const { ResponsesExplicitPrewarm, ResponsesMarkedParts, MessagesRequest, MessagesMarkedText } =
    spec.components.schemas;
  const request = spec.paths[endpoints.responses.path]!.post!.requestBody;
  expect(references(request)).toContain("#/components/schemas/ResponsesExplicitPrewarm");
  expect(ResponsesExplicitPrewarm).toHaveProperty("if.properties.prompt_cache_options.required", ["mode", "prewarm"]);
  expect(ResponsesExplicitPrewarm).toHaveProperty("then.properties.input.contains.anyOf", [
    { required: ["content"], properties: { content: { $ref: "#/components/schemas/ResponsesMarkedParts" } } },
    { required: ["output"], properties: { output: { $ref: "#/components/schemas/ResponsesMarkedParts" } } },
  ]);
  expect(ResponsesMarkedParts).toHaveProperty("contains.properties.prompt_cache_breakpoint.type", "object");
  expect(MessagesMarkedText).toHaveProperty("contains.properties.cache_control.type", "object");
  expect(MessagesRequest).toHaveProperty("allOf.0.then.anyOf", [
    { required: ["cache_control"], properties: { cache_control: { type: "object" } } },
    { required: ["system"], properties: { system: { $ref: "#/components/schemas/MessagesMarkedText" } } },
    {
      properties: { messages: { contains: {
        type: "object", required: ["content"],
        properties: { content: { $ref: "#/components/schemas/MessagesMarkedText" } },
      } } },
    },
  ]);
});

test("native WebSocket prewarm, tool choice and null cache options use distinct conditions", () => {
  const schemas = spec.components.schemas;
  expect(schemas.ResponsesWebSocketCreate).toMatchObject({
    allOf: [
      {
        if: {
          required: ["prompt_cache_options"],
          properties: { prompt_cache_options: { type: "object", required: ["prewarm"], properties: { prewarm: { const: true } } } },
        },
        then: {
          required: ["input"],
          properties: { generate: { const: false }, input: { minItems: 1 } },
          not: { required: ["max_output_tokens"] },
        },
      },
      {
        if: { required: ["tool_choice"], properties: { tool_choice: { anyOf: [{ const: "required" }, { type: "object" }] } } },
        then: { required: ["tools"], properties: { tools: { minItems: 1 } } },
      },
      { $ref: "#/components/schemas/ResponsesExplicitPrewarm" },
    ],
  });
  expect(schemas.ResponsesWebSocketCreate).toHaveProperty("allOf.0.else.else.then", {});
  for (const [field, name] of [
    ["prompt_cache_options", "ResponsesCacheOptions"], ["prompt_cache_key", "ResponsesCacheKey"],
  ]) {
    expect(schemas.ResponsesWebSocketCreate).toHaveProperty(`properties.${field}.anyOf`, [
      { $ref: `#/components/schemas/${name}` }, { type: "null" },
    ]);
  }
  expect(schemas.ResponsesFunctionTool).toHaveProperty("properties.parameters.additionalProperties", true);
});

test("native WebSocket function results preserve the call ID and accept ordered text parts", () => {
  const { ResponsesFunctionCall, ResponsesFunctionCallOutput, ResponsesDirectCaller } = spec.components.schemas;
  expect(ResponsesFunctionCallOutput).toMatchObject({
    additionalProperties: false,
    required: ["type", "call_id", "output"],
    properties: { output: { oneOf: [
      { type: "string" },
      { type: "array", minItems: 1, items: { $ref: "#/components/schemas/ResponsesInputTextPart" } },
    ] } },
  });
  for (const schema of [ResponsesFunctionCall, ResponsesFunctionCallOutput]) {
    expect(schema).toHaveProperty("properties.caller.$ref", "#/components/schemas/ResponsesDirectCaller");
  }
  expect(ResponsesDirectCaller).toHaveProperty("properties.type.const", "direct");
  expect(ResponsesFunctionCall).toHaveProperty("properties.async.const", false);
});

test("read overload advertises a retry; Gemini mutation overload does not", () => {
  const components = spec.components.responses;
  for (const [endpoint, prefix, payload] of [
    [endpoints.models, "", "Failure"],
    [endpoints.status, "", "Failure"],
    [endpoints.geminiCacheList, "Gemini", "GeminiFailure"],
    [endpoints.geminiCacheGet, "Gemini", "GeminiFailure"],
  ] as const) {
    const operation = spec.paths[endpoint.path]!.get!;
    const busy = `${prefix}ReadBusy`;
    const unavailable = `${prefix}ReadUnavailable`;
    expect(operation.responses["429"]).toEqual({ $ref: `#/components/responses/${busy}` });
    expect(Object.keys(components[busy]!.headers ?? {})).toEqual(["Retry-After"]);
    expect(operation.responses["503"]).toEqual({ $ref: `#/components/responses/${unavailable}` });
    expect(components[unavailable]).not.toHaveProperty("headers");
    expect(references(components[unavailable])).toEqual([`#/components/schemas/${payload}`]);
  }
  expect(references(spec.paths[endpoints.status.path]!.get!.responses["404"])).toContain("#/components/schemas/Failure");
  const writeBusy = components.GeminiWriteBusy!.headers;
  expect(Object.keys(writeBusy ?? {})).toEqual(["X-Should-Retry"]);
});

test("cache labels exclude both control ranges without an end-of-line assertion", () => {
  const { ResponsesCacheKey, GeminiCacheCreate } = spec.components.schemas;
  const displayName = (GeminiCacheCreate as { properties: { displayName: unknown } }).properties.displayName;
  for (const [field, maxLength] of [[ResponsesCacheKey, 64], [displayName, 128]] as const) {
    expect(field).toMatchObject({ minLength: 1, maxLength });
    const prohibited = new RegExp((field as { not: { pattern: string } }).not.pattern, "u");
    expect(prohibited.test("Контекст / 你好 🪻")).toBe(false);
    for (const code of [0, 9, 10, 13, 31, 127, 133, 159]) {
      expect(prohibited.test(`Label${String.fromCharCode(code)}`)).toBe(true);
    }
  }
});

test("Gemini cache schema keeps duration, identity and money unambiguous", () => {
  const schemas = spec.components.schemas;
  const pattern = (name: string) => new RegExp((schemas[name] as { pattern: string }).pattern);
  expect(pattern("GeminiCacheUuid").test(firstId)).toBe(true);
  expect(pattern("GeminiCacheUuid").test(firstId.toUpperCase())).toBe(false);
  expect(pattern("GeminiCacheName").test(`cachedContents/${firstId}`)).toBe(true);
  expect(pattern("GeminiCacheName").test(`cachedContents/${firstId.toUpperCase()}`)).toBe(false);
  for (const ttl of ["15s", "15.000001s", "3600.000000s", "7200s"]) {
    expect(pattern("GeminiTTL").test(ttl)).toBe(true);
  }
  for (const ttl of ["0s", "00015s", "60.s", "-15s", "60.000000001s", "15s\n"]) {
    expect(pattern("GeminiTTL").test(ttl)).toBe(false);
  }
  for (const name of ["TextReceipt", "CacheWriteTerms", "GeminiCacheTerms"]) {
    expect(schemas[name]).toHaveProperty("properties.tariff_revision.$ref", "#/components/schemas/PositiveAmount");
  }
  expect(pattern("PositiveAmount").test("0")).toBe(false);
  expect(pattern("Amount").test("0")).toBe(true);
  const page = spec.paths[endpoints.geminiCacheList.path]!.get!;
  expect(page.parameters).toContainEqual(expect.objectContaining({
    name: "pageSize", schema: { type: "integer", minimum: 0, maximum: 1000, default: 16 },
  }));
  const cursor = { $ref: "#/components/schemas/GeminiCachePageToken" };
  expect(page.parameters).toContainEqual(expect.objectContaining({ name: "pageToken", schema: cursor }));
  expect(page.responses["200"]).toHaveProperty("content.application/json.schema.properties.nextPageToken", cursor);
  expect(schemas.GeminiCachePageToken).toMatchObject({ type: "string", minLength: 1 });
  expect(schemas.GeminiCachePageToken).not.toHaveProperty("format");
  expect(schemas.GeminiCachePageToken).not.toHaveProperty("pattern");
  for (const method of ["get", "patch", "delete"]) {
    expect(spec.paths[endpoints.geminiCacheGet.path]![method]!.responses["404"]).toEqual({
      $ref: "#/components/responses/GeminiCacheNotFound",
    });
  }
});

test("native examples send the right REST request and keep native JSON and SSE shapes", () => {
  const base = "https://relay.example:8443/v1";
  for (const stream of [false, true]) {
    const claude = nativeRequestExample(base, "messages", stream);
    expect(claude).toContain("https://relay.example:8443/v1/messages");
    expect(claude).toContain('Authorization: Bearer ${RELAY_API_KEY:?}');
    expect(claude).toContain("anthropic-version: 2026-10-21");
    const claudeBody = JSON.parse(claude.split("--data '")[1]!.slice(0, -1));
    expect(claudeBody.messages).toEqual([{ role: "user", content: "Write OK followed by <END>." }]);
    expect(claudeBody.stop_sequences).toEqual(["<END>"]);
    expect(claudeBody.stream ?? false).toBe(stream);
    const gemini = nativeRequestExample(base, "gemini", stream);
    expect(gemini).toContain(`https://relay.example:8443/v1beta/models/YOUR_MODEL_ID:${stream ? "streamGenerateContent?alt=sse" : "generateContent"}`);
    expect(gemini).toContain('x-goog-api-key: ${RELAY_API_KEY:?}');
    expect(gemini).not.toContain("Authorization:");
    const geminiBody = JSON.parse(gemini.split("--data '")[1]!.slice(0, -1));
    expect(geminiBody.generationConfig.maxOutputTokens).toBeGreaterThan(0);
    expect(geminiBody.generationConfig.stopSequences).toEqual(["<END>"]);
    expect(geminiBody).not.toHaveProperty("model");
    expect(geminiBody).not.toHaveProperty("stream");
  }
  const claude = nativeResponseExample("messages", true);
  expect(claude.body).toContain('event: ping\ndata: {"type":"ping"}');
  expect(claude.body.trimEnd()).toEndWith('event: message_stop\ndata: {"type":"message_stop"}');
  const tail = claude.body.split("\n\n").find(frame => frame.startsWith("event: message_delta\n"))!;
  expect(JSON.parse(tail.split("data: ")[1]!).delta).toEqual({ stop_reason: "stop_sequence", stop_sequence: "<END>" });
  expect(JSON.parse(nativeResponseExample("messages", false).body)).toMatchObject({
    stop_reason: "stop_sequence", stop_sequence: "<END>",
    content: [{ type: "text", text: "OK", citations: null }],
  });
  expect(messagesStreamFailure.status ?? "200 OK").toBe("200 OK");
  expect(messagesStreamFailure.headers).toBe(claude.headers);
  expect(messagesStreamFailure.body).toStartWith("event: error\n");
  const failure = JSON.parse(messagesStreamFailure.body.split("data: ")[1]!);
  expect(failure.error).toEqual({ type: "overloaded_error", message: "Overloaded" });
  expect(claude.headers).toContain(`x-request-id: ${failure.request_id}`);
  const gemini = nativeResponseExample("gemini", true);
  const frames = gemini.body.trimEnd().split("\n\n").map(frame => JSON.parse(frame.slice("data: ".length)));
  expect(frames[1].candidates[0].finishReason).toBe("STOP");
  expect(frames[2].usageMetadata.thoughtsTokenCount).toBe(4);
  expect(claude.headers).toContain("x-request-id:");
  expect(gemini.headers).toContain("x-request-id:");
  expect(geminiStreamFailure.status ?? "200 OK").toBe("200 OK");
  expect(geminiStreamFailure.headers).toBe(gemini.headers);
  expect(geminiStreamFailure.body).toStartWith("data: ");
  expect(JSON.parse(geminiStreamFailure.body.slice("data: ".length))).toEqual({
    error: { code: 503, message: "relay_outcome_pending", status: "UNAVAILABLE" },
  });
});

test("native Python SDK examples use the origin and the qualified protocol methods", () => {
  const base = "https://relay.example:8443/v1";
  for (const [section, sdk, method] of [
    ["messages", "anthropic", "client.messages.create"],
    ["messagesSse", "anthropic", "client.messages.stream"],
    ["messagesCount", "anthropic", "client.messages.count_tokens"],
    ["gemini", "google-genai", "client.models.generate_content("],
    ["geminiSse", "google-genai", "client.models.generate_content_stream"],
    ["geminiCount", "google-genai", "client.models.count_tokens"],
  ] as const) {
    const code = nativeReferences[section]!.python!(base);
    expect(code).toContain(`pip install ${sdk}==`);
    expect(code).toContain(method);
    expect(code).toContain('base_url="https://relay.example:8443",');
    expect(code).toContain('api_key=os.environ["RELAY_API_KEY"]');
    expect(code).toContain('model = os.environ["RELAY_MODEL_ID"]');
    if (sdk === "anthropic") {
      expect(code).toContain('"anthropic-version": "2026-10-21"');
      expect(code).toContain("max_retries=0");
    } else {
      expect(code).toContain('api_version="v1beta"');
      expect(code).toContain("HttpRetryOptions(attempts=1)");
    }
    if (section.endsWith("Count")) {
      expect(code).not.toContain("Idempotency-Key");
      expect(code).not.toContain("max_tokens");
      expect(code).not.toContain("max_output_tokens");
    } else {
      expect(code).toContain("Idempotency-Key");
      expect(code).toContain("X-Request-Id");
    }
  }
  expect(nativeReferences.messagesSse!.python!(base)).toContain('event.type == "message_stop"');
  expect(nativeReferences.geminiSse!.python!(base)).toContain("if not finished:");
  expect(nativeReferences.geminiSse!.python!(base)).not.toContain("break");
});

test("native request schemas describe stop markers and replayable text block metadata", () => {
  const { MessagesCacheControl, MessagesRequest, MessagesTextBlock, GeminiRequest } = spec.components.schemas;
  expect(MessagesCacheControl).toHaveProperty("type", ["object", "null"]);
  expect(MessagesTextBlock).toHaveProperty("properties.citations.anyOf", [
    { $ref: "#/components/schemas/EmptyArray" }, { type: "null" },
  ]);
  expect(MessagesRequest).toHaveProperty("properties.stop_sequences", expect.objectContaining({
    type: "array", items: { type: "string", minLength: 1 }, maxItems: 65536,
  }));
  expect(GeminiRequest).toHaveProperty("properties.generationConfig.properties.stopSequences", expect.objectContaining({
    type: "array", items: { type: "string", minLength: 1 }, maxItems: 5,
  }));
});

test("the Claude cache example repeats only the unchanged prefix and reads native usage", async () => {
  const expected = JSON.parse(messagesCacheUsageExample.body);
  const wire = fetchFixture(Response.json({ usage: expected.first }), Response.json({ usage: expected.second }));
  const printed: string[] = [];
  await runExample(messagesCacheExample(base), {
    fetch: wire.fetch,
    readFile: async () => "Synthetic prefix",
    console: { log(value: string) { printed.push(value); } },
    process: { env: { RELAY_API_KEY: key, RELAY_MODEL_ID: "example-claude" } },
  });
  const [first, second] = wire.calls.map(({ url, init }) => {
    expect(url).toBe(`${base}/messages`);
    expect(init.headers).toMatchObject({ Authorization: `Bearer ${key}`, "anthropic-version": "2026-10-21" });
    return JSON.parse(init.body as string);
  });
  expect(first.system).toEqual([{ type: "text", text: "Synthetic prefix", cache_control: { type: "ephemeral", ttl: "5m" } }]);
  expect(second.system).toEqual(first.system);
  expect(second.messages).not.toEqual(first.messages);
  expect(JSON.parse(printed[0]!)).toEqual(expected);
  expect(expected.second.cache_read_input_tokens).toBe(expected.first.cache_creation_input_tokens);
});

test("the Hosted schema accepts the native beta Messages thread shape", () => {
  expect(spec.components.schemas.MessagesRequest).toHaveProperty("additionalProperties", false);
  expect(spec.components.schemas.MessagesRequest).toHaveProperty("properties.thread.$ref", "#/components/schemas/MessagesThread");
  expect(spec.components.schemas.MessagesRequest).toHaveProperty("allOf.0.then.not.anyOf", [
    { required: ["tools"] }, { required: ["tool_choice"] }, { required: ["thinking"] }, { required: ["output_config"] },
  ]);
  expect(spec.components.schemas.MessagesRequest).toHaveProperty("allOf.2.then.not.anyOf", [
    { required: ["system"] }, { required: ["tools"] },
  ]);
  expect(spec.components.schemas.MessagesPlainText).toHaveProperty("items.properties.cache_control.type", "null");
  expect(spec.components.schemas.MessagesSseEvent).toHaveProperty(
    "oneOf.2.properties.delta.properties.partial_json.type", "string",
  );
  expect(spec.components).toHaveProperty("parameters.MessagesVersion.schema.enum", ["2023-06-01", "2026-10-21"]);
  const messages = spec.paths[endpoints.messages.path]!.post!;
  const count = spec.paths[endpoints.messagesCount.path]!.post!;
  for (const endpoint of [messages, count]) {
    expect(endpoint.parameters).toContainEqual({ $ref: "#/components/parameters/MessagesVersion" });
  }
  const countBeta = (count.parameters as { in: string; name: string; schema: { pattern: string } }[])
    .find(p => p.in === "header" && p.name === "anthropic-beta")!;
  const countFlags = new RegExp(countBeta.schema.pattern);
  const counting = "token-counting-2024-11-01";
  expect(counting).toMatch(countFlags);
  expect(`effort-2025-11-24, ${counting},structured-outputs-2025-12-15`).toMatch(countFlags);
  for (const invalid of [`${counting},${counting}`, `${counting},oauth-2025-04-20`, "effort-2025-11-24"]) {
    expect(invalid).not.toMatch(countFlags);
  }
  expect(messages.parameters).toContainEqual(expect.objectContaining({
    in: "header", name: "anthropic-beta",
    schema: { oneOf: [{ const: "message-threads-2026-08-12" }, expect.objectContaining({ type: "string" })] },
  }));
  expect(messages.parameters).toContainEqual(expect.objectContaining({
    in: "query", name: "beta", schema: { type: "boolean", const: true },
  }));
  const threadErrors = nativeReferences.messagesThreads!.details.find(([key]) => key === "docs.errorHttp")![1];
  const groups = {
    "404": ["thread_not_found"],
    "400": ["thread_unsupported_request", "thread_fingerprint_mismatch", "thread_continue_in_flight", "thread_already_continued"],
  };
  for (const [status, codes] of Object.entries(groups)) {
    expect(messages.responses[status]).toHaveProperty("content.application/json.schema.$ref", "#/components/schemas/MessagesFailure");
    for (const code of codes) {
      expect(messages.responses[status]).toHaveProperty("description", expect.stringContaining(code));
      expect(threadErrors.map(([label]) => label)).toContain(`${status} ${code}`);
    }
  }
  expect(spec.components.schemas.MessagesFailure).toHaveProperty(
    "properties.error.properties.details.properties.error_code.enum",
    expect.arrayContaining(Object.values(groups).flat()),
  );
});

test("the Hosted thread example continues from the message ID, not the request ID", async () => {
  const second = JSON.parse(messageThreadReply.body);
  const first = { ...second, id: "msg_thread_first" };
  const wire = fetchFixture(Response.json(first, { headers: { "X-Request-Id": firstId } }), Response.json(second));
  await runExample(messageThreadExample(base), {
    fetch: wire.fetch,
    console: { log() {} },
    process: { env: { RELAY_API_KEY: key, RELAY_MODEL_ID: "example-claude" } },
  });
  expect(wire.calls).toHaveLength(2);
  for (const { url, init } of wire.calls) {
    expect(url).toBe(`${base}/messages?beta=true`);
    expect(init.headers).toMatchObject({
      "x-api-key": key, "anthropic-version": "2026-10-21", "anthropic-beta": "message-threads-2026-08-12",
    });
  }
  const firstRequest = JSON.parse(wire.calls[0]!.init.body as string);
  const nextRequest = JSON.parse(wire.calls[1]!.init.body as string);
  expect(firstRequest.thread).toEqual({ type: "create" });
  expect(nextRequest.thread).toEqual({ type: "continue", previous_message_id: first.id });
  expect(nextRequest).not.toHaveProperty("system");
  expect(nextRequest.messages).toEqual([{ role: "user", content: "Which word?" }]);
  expect(nextRequest.model).toBe(firstRequest.model);
});

const cacheName = `cachedContents/${firstId}`;
const createUrl = `${origin}/v1beta/cachedContents`;
const generateUrl = `${origin}/v1beta/models/example-gemini:generateContent`;

function cacheFixture(...replies: (Response | Error)[]) {
  const wire = fetchFixture(...replies);
  return {
    ...wire,
    run: () => runExample(geminiCacheExample(base), {
      fetch: wire.fetch, readFile: async () => "Synthetic context", console: { log() {} },
      process: { env: { RELAY_API_KEY: key, RELAY_MODEL_ID: "example-gemini", RELAY_CACHE_OPERATION_ID: "operation-1" } },
    }),
  };
}

const duplicateCache = () => Response.json(
  { error: { code: 409, status: "ABORTED", message: "relay_request_result_unavailable" } },
  { status: 409, headers: { "X-Request-Id": firstId } },
);
const cacheStatus = (execution: string) => Response.json({
  data: { execution, cache_storage: { action: "create", name: cacheName } },
});
const generated = () => Response.json(JSON.parse(geminiCacheReply.body));

test("the Gemini cache example sends the context once and uses the returned resource name", async () => {
  const cache = cacheFixture(Response.json({ name: cacheName }), generated());
  await cache.run();
  expect(cache.calls.map(call => call.url)).toEqual([createUrl, generateUrl]);
  expect(cache.calls[0]?.init.headers).toMatchObject({ "x-goog-api-key": key, "Idempotency-Key": "operation-1" });
  expect(JSON.parse(cache.calls[0]?.init.body as string).systemInstruction.parts[0].text).toBe("Synthetic context");
  const generation = JSON.parse(cache.calls[1]?.init.body as string);
  expect(generation.cachedContent).toBe(cacheName);
  expect(generation).not.toHaveProperty("systemInstruction");
  expect(JSON.parse(geminiCacheReply.body).usageMetadata.cachedContentTokenCount).toBeGreaterThan(0);
  expect(spec.components.schemas.GeminiRequest).toHaveProperty("not.required", ["systemInstruction", "cachedContent"]);
  for (const endpoint of [endpoints.geminiCacheCreate, endpoints.geminiCacheUpdate, endpoints.geminiCacheDelete]) {
    const operation = spec.paths[endpoint.path]![endpoint.method.toLowerCase()]!;
    expect(references(operation)).toContain("#/components/parameters/CacheOperation");
    expect(operation.responses["409"]).toEqual({ $ref: "#/components/responses/GeminiCacheConflict" });
  }
});

test.each(["connection lost", "pending without ID"] as const)("the Gemini example recovers the same operation: %s", async reason => {
  const interrupted = reason === "connection lost" ? new Error("Connection lost") : Response.json(
    { error: { code: 503, status: "UNAVAILABLE", message: "relay_outcome_pending" } }, { status: 503 },
  );
  const cache = cacheFixture(interrupted, duplicateCache(), cacheStatus("completed"), generated());
  await cache.run();
  expect(cache.calls.map(call => call.url)).toEqual([createUrl, createUrl, statusUrl(firstId), generateUrl]);
  expect(cache.calls[1]).toEqual(cache.calls[0]);
  expect(cache.calls[2]?.init.headers).toEqual({ Authorization: `Bearer ${key}` });
  expect(JSON.parse(cache.calls[3]?.init.body as string).cachedContent).toBe(cacheName);
});

test("the Gemini example does not use or recreate a reserved cache when creation is unconfirmed", async () => {
  const cache = cacheFixture(duplicateCache(), cacheStatus("dispatched"));
  await expect(cache.run()).rejects.toThrow("Cache creation not confirmed (dispatched)");
  expect(cache.calls.map(call => call.url)).toEqual([createUrl, statusUrl(firstId)]);
});

test("a Gemini operation conflict without a request ID is not a recovered cache", async () => {
  const cache = cacheFixture(Response.json(
    { error: { code: 409, status: "ABORTED", message: "relay_idempotency_conflict" } }, { status: 409 },
  ));
  await expect(cache.run()).rejects.toThrow("relay_idempotency_conflict");
  expect(cache.calls.map(call => call.url)).toEqual([createUrl]);
});
