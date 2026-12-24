export type NativeProtocol = "messages" | "gemini";
type Operation = "json" | "sse" | "count";

export const anthropicVersion = "2026-10-21";

function claudeOperation(operation: Operation) {
  if (operation === "count") return `    result = client.messages.count_tokens(model=model, messages=messages)
    print(result.input_tokens)`;
  const request = `        model=model,
        messages=messages,
        max_tokens=256,
        stop_sequences=["<END>"],
        extra_headers={"Idempotency-Key": operation},`;
  if (operation === "json") return `    reply = client.messages.create(
${request}
    )
    print("X-Request-Id:", reply._request_id, file=sys.stderr)
    print("".join(block.text for block in reply.content if block.type == "text"))`;
  return `    with client.messages.stream(
${request}
    ) as stream:
        print("X-Request-Id:", stream.request_id, file=sys.stderr, flush=True)
        for event in stream:
            if event.type == "text":
                print(event.text, end="", flush=True)
            elif event.type == "message_stop":
                print()
                break
        else:
            raise RuntimeError("Stream ended before message_stop")`;
}

function geminiOperation(operation: Operation) {
  if (operation === "count") return `    result = client.models.count_tokens(model=model, contents=prompt)
    print(result.total_tokens)`;
  const config = `    config = types.GenerateContentConfig(
        max_output_tokens=512,
        stop_sequences=["<END>"],
        automatic_continuation=False,
        http_options=types.HttpOptions(headers={"Idempotency-Key": operation}),
    )`;
  if (operation === "json") return `${config}
    reply = client.models.generate_content(model=model, contents=prompt, config=config)
    print("X-Request-Id:", reply.sdk_http_response.headers["x-request-id"], file=sys.stderr)
    print(reply.text or "")`;
  return `${config}
    request_id = None
    finished = False
    for chunk in client.models.generate_content_stream(
        model=model, contents=prompt, config=config,
    ):
        if request_id is None:
            request_id = chunk.sdk_http_response.headers["x-request-id"]
            print("X-Request-Id:", request_id, file=sys.stderr, flush=True)
        if chunk.text:
            print(chunk.text, end="", flush=True)
        for candidate in chunk.candidates or []:
            if candidate.finish_reason not in (None, "FINISH_REASON_UNSPECIFIED"):
                finished = True
        if chunk.prompt_feedback and chunk.prompt_feedback.block_reason not in (
            None, "BLOCK_REASON_UNSPECIFIED",
        ):
            finished = True
    if not finished:
        raise RuntimeError("Stream ended before a finish or block reason")
    print()`;
}

export function nativePythonExample(base: string, protocol: NativeProtocol, operation: Operation) {
  const origin = JSON.stringify(new URL(base).origin);
  const count = operation === "count";
  const model = 'model = os.environ["RELAY_MODEL_ID"]';
  const prompt = count ? "Hello" : "Write OK followed by <END>.";
  const imports = count ? "import os" : "import os\nimport sys\nfrom uuid import uuid4";
  const key = '    api_key=os.environ["RELAY_API_KEY"],';
  const idempotency = count ? "" : '\noperation = os.getenv("RELAY_OPERATION_ID") or str(uuid4())';
  if (protocol === "messages") return `# python -m pip install anthropic==2.14.0
${imports}
from anthropic import Anthropic

${model}
messages = [{"role": "user", "content": "${prompt}"}]${idempotency}

with Anthropic(
${key}
    base_url=${origin},
    default_headers={"anthropic-version": "${anthropicVersion}"},
    max_retries=0,
) as client:
${claudeOperation(operation)}`;

  return `# python -m pip install google-genai==3.6.1
${imports}
from google import genai
from google.genai import types

${model}
prompt = "${prompt}"${idempotency}

with genai.Client(
${key}
    enterprise=False,
    http_options=types.HttpOptions(
        base_url=${origin},
        api_version="v1beta",
        retry_options=types.HttpRetryOptions(attempts=1),
    ),
) as client:
${geminiOperation(operation)}`;
}
