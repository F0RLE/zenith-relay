import { exampleModel, type Terminal } from "../connection/examples";

// Native URLs and keys come from the user's connection, never the Hosted Responses endpoint.
const nativeApis = {
  claude: { protocol: "Anthropic Messages", url: "MESSAGES_BASE_URL", key: "MESSAGES_API_KEY", version: "/v1" },
  gemini: { protocol: "Gemini API", url: "GEMINI_GATEWAY_URL", key: "GEMINI_GATEWAY_KEY", version: "/v1beta" },
} as const;

const anthropicVersion = "2026-10-21";

export function nativeTerminalExample(client: keyof typeof nativeApis, part: "models" | "text", shell: Terminal) {
  const { protocol, url, key, version } = nativeApis[client];
  const claude = client === "claude";
  const models = part === "models";
  const path = version + (models ? "/models" : claude ? "/messages" : `/models/${exampleModel}:generateContent`);
  const body = JSON.stringify(claude
    ? { model: exampleModel, max_tokens: 128, messages: [{ role: "user", content: "Hello" }] }
    : { contents: [{ role: "user", parts: [{ text: "Hello" }] }] });

  if (shell === "Bash") {
    const setup = models ? `read -rp '${protocol} base URL: ' ${url}\nread -rsp 'API key: ' ${key}; printf '\\n'\n` : "";
    const headers = claude
      ? [`-H "Authorization: Bearer \${${key}:?}"`, `-H 'anthropic-version: ${anthropicVersion}'`]
      : [`-H "x-goog-api-key: \${${key}:?}"`];
    if (!models) headers.push("-H 'Content-Type: application/json'", `-d '${body}'`);
    return setup + [`curl -fsS "\${${url}%/}${path}"`, ...headers].join(" \\\n  ");
  }

  const setup = models ? `$env:${url} = (Read-Host '${protocol} base URL').TrimEnd('/')\n$key = Read-Host 'API key' -AsSecureString\n$env:${key} = [Net.NetworkCredential]::new('', $key).Password\n` : "";
  const headers = claude
    ? `Authorization = "Bearer $env:${key}"; 'anthropic-version' = '${anthropicVersion}'`
    : `'x-goog-api-key' = $env:${key}`;
  const request = `Invoke-RestMethod -Uri "$env:${url}${path}" -Headers $headers`;
  return setup + `$headers = @{ ${headers} }\n` +
    (models ? request : `${request} -Method Post \`\n  -ContentType 'application/json' -Body '${body}'`) + " | ConvertTo-Json -Depth 10";
}

export function nativeProtocol(client: keyof typeof nativeApis) {
  return nativeApis[client].protocol;
}
