import type { ExampleFormat } from "../connection/examples";

export const connectionMethods = ["sdk", "relay", "codex", "claude", "claude-desktop", "opencode", "kilocode", "gemini", "images", "trae"] as const;
export type ConnectionMethod = (typeof connectionMethods)[number];

export function connectionClient(search: string) {
  const client = new URLSearchParams(search).get("client");
  return connectionMethods.find(method => method === client);
}

export const exampleFormats = [
  { id: "responses", label: "cURL" },
  { id: "node", label: "Node.js" },
  { id: "python", label: "Python" },
] as const satisfies readonly { id: ExampleFormat; label: string }[];
