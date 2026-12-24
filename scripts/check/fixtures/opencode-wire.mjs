// Invoked only by the opt-in Rust test with its own synthetic loopback gateway.
import { createServer } from "node:http";
import { isAbsolute, join } from "node:path";
import { isolatedClientEnvironment, loopbackOrigin, runClient, withWireFixture } from "../../diagnostics/fixtures/client-wire-runtime.mjs";

const [cliPath, gateway, wire] = process.argv.slice(2);
const packages = new Map([
  ["ChatCompletions", { provider: "openai-compatible" }],
  ["Responses", { provider: "openai-compatible/responses", transport: "http" }],
  ["ResponsesWebSocket", { provider: "openai/responses", transport: "websocket" }],
  ["Messages", { provider: "anthropic-compatible" }],
]);
if (!isAbsolute(cliPath) || !packages.has(wire)) throw new Error("Select an installed OpenCode CLI and a fixture wire");
const { provider, transport } = packages.get(wire);
const baseURL = `${loopbackOrigin(gateway)}/v1`;
let blocked = 0;
const proxy = createServer((_, response) => {
  blocked++;
  response.writeHead(403);
  response.end();
});
proxy.on("connect", (_, socket) => { blocked++; socket.destroy(); });

await withWireFixture("opencode", proxy, async (root, origin) => {
  const model = "relay/fixture";
  const config = {
    update: "disable", model,
    providers: { relay: {
      package: `@opencode/ai/providers/${provider}`,
      settings: { baseURL, apiKey: "synthetic-local-secret", transport },
      models: { fixture: { name: "Synthetic" } },
    } },
    policies: [
      { action: "provider.use", resource: "*", effect: "deny" },
      { action: "provider.use", resource: "relay", effect: "allow" },
      { action: "tool.use", resource: "*", effect: "deny" },
    ],
  };
  const env = {
    ...isolatedClientEnvironment(root, origin),
    XDG_CONFIG_HOME: join(root, "config"), XDG_DATA_HOME: join(root, "data"),
    XDG_STATE_HOME: join(root, "state"), XDG_CACHE_HOME: join(root, "cache"),
    OPENCODE_TEST_HOME: root, OPENCODE_DISABLE_PROJECT_CONFIG: "1", OPENCODE_DISABLE_AUTOUPDATE: "1",
    OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_DEFAULT_PLUGINS: "1", OPENCODE_DISABLE_CLAUDE_CODE: "1",
    OPENCODE_DISABLE_EXTERNAL_SKILLS: "1", OPENCODE_MODELS_URL: origin, OPENCODE_DISABLE_FREE_MODELS: "1",
    OPENCODE_CONFIG_CONTENT: JSON.stringify(config),
  };
  const run = args => runClient({ cliPath, args, cwd: root, env, timeoutMs: 12000 });
  const help = await run(["run", "--help"]);
  if (blocked || help.failure || help.code || !(help.stdout + help.stderr).includes("--standalone")) {
    throw new Error("OpenCode must support a private standalone server");
  }
  const result = await run(["run", "--standalone", "--title", "Synthetic check", "--format", "json",
    "--model", model, "Reply with OK"]);
  const events = result.stdout.split("\n").filter(Boolean).map(line => JSON.parse(line));
  if (blocked || result.failure || result.code !== 0 || events.some(e => !["step_start", "text", "step_finish"].includes(e.type))
    || events.filter(e => e.type === "text").map(e => e.part.text).join("") !== "OK"
    || events.filter(e => e.type === "step_finish").length !== 1) {
    throw new Error(`OpenCode ${wire}: exit=${result.code}, blocked=${blocked}, events=${events.map(e => e.type).join(",")}`);
  }
});
