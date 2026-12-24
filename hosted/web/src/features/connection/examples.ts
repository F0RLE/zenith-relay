import type { MessageKey } from "@/i18n/types";

export type SdkLanguage = "node" | "python";
export type ExampleFormat = "responses" | SdkLanguage;
export const exampleLanguageLabels = {
  curl: "docs.language.curl", powershell: "docs.language.powershell",
  python: "docs.language.python", node: "docs.language.node", bash: "docs.language.bash",
} as const satisfies Record<string, MessageKey>;

export const sdkInstall = { node: "npm install openai", python: "pip install openai" };
const exampleApiKey = "YOUR_API_KEY";
export const exampleModel = "YOUR_MODEL_ID";

const shellQuote = (url: string) => `'${url.replaceAll("'", "'\\''")}'`;

const requestBody = { model: exampleModel, input: "Reply exactly: ok", max_output_tokens: 128 };
const body = JSON.stringify(requestBody, null, 2);
const envAuthorization = '"Authorization: Bearer ${RELAY_API_KEY:?}"';
const shellRequest = (base: string, authorization: string, {
  stream = false, includeHeaders = false, operation = false,
} = {}) => `curl ${includeHeaders ? "--include -sS " : ""}${stream ? "--no-buffer " : ""}${shellQuote(`${base}/responses`)} \\
  -H ${authorization} \\${operation ? '\n  -H "Idempotency-Key: ${RELAY_OPERATION_ID:?}" \\' : ""}
  -H 'Content-Type: application/json' \\
  --data-binary @- <<'JSON'
${stream ? JSON.stringify({ ...requestBody, stream }, null, 2) : body}
JSON`;

export const streamingExample = (base: string) => shellRequest(base, envAuthorization, { stream: true, includeHeaders: true });
export const idempotentExample = (base: string) => shellRequest(base, envAuthorization, { operation: true, includeHeaders: true });

export type Terminal = "Bash" | "PowerShell";
export function terminalExample(base: string, part: "models" | "text", shell: Terminal, { includeHeaders = false } = {}) {
  if (shell === "Bash") return part === "text" ? shellRequest(base, envAuthorization, { includeHeaders }) :
    `read -rsp 'API key: ' RELAY_API_KEY; printf '\\n'
export RELAY_API_KEY
curl ${includeHeaders ? "--include -sS" : "-fsS"} ${shellQuote(`${base}/models`)} -H ${envAuthorization}`;
  const url = `'${base.replaceAll("'", "''")}/${part === "models" ? "models" : "responses"}'`;
  const headers = '$headers = @{ Authorization = "Bearer $env:RELAY_API_KEY" }';
  return part === "models" ? `$key = Read-Host 'API key' -AsSecureString
$env:RELAY_API_KEY = [Net.NetworkCredential]::new('', $key).Password
${headers}
Invoke-RestMethod -Uri ${url} -Headers $headers | ConvertTo-Json -Depth 4` :
    `if (-not $env:RELAY_API_KEY) { throw 'Set RELAY_API_KEY first.' }
$uri = ${url}
${headers}
$body = @'
${body}
'@
${includeHeaders ? `$reply = Invoke-WebRequest -UseBasicParsing -Method Post -Uri $uri -Headers $headers \`
  -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($body))
"x-request-id: $($reply.Headers['x-request-id'])"
$reply.Content` : `Invoke-RestMethod -Method Post -Uri $uri -Headers $headers \`
  -ContentType 'application/json' -Body $body | ConvertTo-Json -Depth 8`}`;
}

type SdkRequest = "models" | "text" | "streaming";

function nodeOperation(part: SdkRequest, includeRequestId: boolean) {
  if (part === "models") return `const { data } = await client.models.list();
console.log(data.map(({ id }) => id));`;
  const fields = Object.entries(requestBody).map(([key, value]) => `${key}: ${JSON.stringify(value)},`);
  if (part === "text") return `const reply = await client.responses.create({
${fields.map(field => `  ${field}`).join("\n")}
});
console.log(reply.output_text);${includeRequestId ? '\nconsole.log("x-request-id:", reply._request_id);' : ""}`;
  return `const { data: events, request_id } = await client.responses
  .create({
${fields.map(field => `    ${field}`).join("\n")}
    stream: true,
  })
  .withResponse();
console.error("X-Request-Id:", request_id);

let terminal;
for await (const event of events) {
  if (event.type === "response.output_text.delta") process.stdout.write(event.delta);
  if (event.type === "error") throw new Error(event.code ?? event.message);
  if (event.type === "response.completed" || event.type === "response.incomplete") {
    terminal = event.type;
    break;
  }
}
if (!terminal) throw new Error("Stream ended before a terminal event");
process.stdout.write("\\n");
console.error(terminal);`;
}

function pythonOperation(part: SdkRequest, includeRequestId: boolean) {
  if (part === "models") return "print([model.id for model in client.models.list().data])";
  const fields = Object.entries(requestBody).map(([key, value]) => `    ${key}=${JSON.stringify(value)},`).join("\n");
  if (part === "text") return `reply = client.responses.create(
${fields}
)
print(reply.output_text)${includeRequestId ? '\nprint("x-request-id:", reply._request_id)' : ""}`;
  return `with client.responses.with_streaming_response.create(
${fields}
    stream=True,
) as reply:
    print("X-Request-Id:", reply.headers["x-request-id"], file=sys.stderr, flush=True)
    for event in reply.parse():
        if event.type == "response.output_text.delta":
            print(event.delta, end="", flush=True)
        if event.type == "error":
            raise RuntimeError(event.code or event.message)
        if event.type in ("response.completed", "response.incomplete"):
            print()
            print(event.type, file=sys.stderr)
            break
    else:
        raise RuntimeError("Stream ended before a terminal event")`;
}

export function sdkRequestExample(baseUrl: string, part: SdkRequest, language: SdkLanguage,
  credentials: "env" | "placeholder", { includeRequestId = false } = {}) {
  const base = JSON.stringify(baseUrl);
  const env = credentials === "env";
  if (language === "node") return `// ${sdkInstall.node}
import OpenAI from "openai";
${env ? `
const apiKey = process.env.RELAY_API_KEY;
if (!apiKey) throw new Error("Set RELAY_API_KEY first.");
` : ""}
const client = new OpenAI({
  ${env ? "apiKey" : `apiKey: "${exampleApiKey}"`},
  baseURL: ${base},
  maxRetries: 0,
});

${nodeOperation(part, includeRequestId)}`;

  return `# ${sdkInstall.python}
${env ? "import os\n" : ""}${part === "streaming" ? "import sys\n" : ""}from openai import OpenAI

client = OpenAI(
    base_url=${base},
    api_key=${env ? 'os.environ["RELAY_API_KEY"]' : `"${exampleApiKey}"`},
    max_retries=0,
)

${pythonOperation(part, includeRequestId)}`;
}

export function connectionExamples(baseUrl: string): Record<ExampleFormat, string> {
  return {
    responses: shellRequest(baseUrl, `'Authorization: Bearer ${exampleApiKey}'`),
    node: sdkRequestExample(baseUrl, "text", "node", "placeholder"),
    python: sdkRequestExample(baseUrl, "text", "python", "placeholder"),
  };
}
