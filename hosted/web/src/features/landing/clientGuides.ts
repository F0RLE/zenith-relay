import { exampleModel, type Terminal } from "../connection/examples";
import { imageExample } from "../public/imageDocs";
import type { ConnectionMethod } from "./connectionOptions";

type Client = Exclude<ConnectionMethod, "sdk" | "relay" | "claude-desktop">;
export type GuidePart = "config" | "models" | "text";

// Native clients use credentials for their own API, not the Hosted Responses key.
export const clientGuides = {
  codex: { label: "Codex CLI", parts: ["config", "models", "text"] },
  opencode: { label: "opencode.jsonc", parts: ["config", "models", "text"] },
  kilocode: { label: "Kilo Code", parts: ["config", "models", "text"] },
  claude: { label: "CLI", parts: ["config", "models", "text"] },
  gemini: { label: "CLI", parts: ["config", "models", "text"] },
  images: { label: "Images API", parts: ["config"] },
  trae: { label: "Responses", parts: ["config", "models", "text"] },
} as const satisfies Record<Client, { label: string; parts: readonly GuidePart[] }>;

export function clientConfig(client: Client, base: string, name: string, shell: Terminal): string {
  switch (client) {
    case "codex": return `model_provider = "hosted"
model = "${exampleModel}"

[model_providers.hosted]
name = ${JSON.stringify(name)}
base_url = ${JSON.stringify(base)}
env_key = "RELAY_API_KEY"
wire_api = "responses"
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[features]
unbounded_connection_retries = false`;
    case "opencode": return `{
  "providers": {
    "hosted": {
      "name": ${JSON.stringify(name)}, "env": ["RELAY_API_KEY"],
      "package": "@opencode/ai/providers/openai-compatible/responses",
      "settings": { "baseURL": ${JSON.stringify(base)} },
      "models": { "${exampleModel}": {} }
    }
  }
}`;
    case "kilocode": case "trae": return base;
    case "claude": return shell === "PowerShell" ? `$env:ANTHROPIC_BASE_URL = $env:MESSAGES_BASE_URL
$env:ANTHROPIC_API_KEY = $env:MESSAGES_API_KEY
claude --model ${exampleModel}` : `ANTHROPIC_BASE_URL="\${MESSAGES_BASE_URL:?}" \\
ANTHROPIC_API_KEY="\${MESSAGES_API_KEY:?}" \\
claude --model ${exampleModel}`;
    case "gemini": return shell === "PowerShell" ? `$env:GOOGLE_GEMINI_BASE_URL = $env:GEMINI_GATEWAY_URL
$env:GEMINI_API_KEY = $env:GEMINI_GATEWAY_KEY
agy` : `GOOGLE_GEMINI_BASE_URL="\${GEMINI_GATEWAY_URL:?}" \\
GEMINI_API_KEY="\${GEMINI_GATEWAY_KEY:?}" \\
agy`;
    case "images": return imageExample(base, "imageGeneration", "python").code;
  }
}
