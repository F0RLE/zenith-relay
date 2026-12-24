import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const FETCH_TIMEOUT_MS = 20_000;

async function fetchText(url, accept = "*/*") {
  let lastError;
  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      const response = await fetch(url, {
        headers: { accept, "user-agent": "zenith-relay-client-version-check" },
        signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
      });
      if (!response.ok) throw new Error(`HTTP ${response.status} from ${new URL(url).host}`);
      return await response.text();
    } catch (error) {
      lastError = error;
      if (attempt === 0) await new Promise((resolve) => setTimeout(resolve, 250));
    }
  }
  throw lastError;
}

async function fetchJson(url) {
  return JSON.parse(await fetchText(url, "application/json"));
}

function requireVersion(value, label) {
  if (typeof value !== "string" || !value.trim()) throw new Error(`${label} has no version`);
  return value.trim();
}

async function npmLatest(name) {
  const data = await fetchJson(`https://registry.npmjs.org/${name}/latest`);
  return requireVersion(data.version, `${name} latest`);
}

export const CLIENT_VERSION_CHECKS = [
  {
    id: "claude",
    name: "Claude Code",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const CLAUDE_CLI_VERSION: &str = "([^"]+)";/,
    upstream: () => npmLatest("@anthropic-ai/claude-code"),
  },
  {
    id: "codex",
    name: "Codex",
    file: "crates/relay-core/src/providers/chatgpt/codex_identity.rs",
    pattern: /pub const CODEX_STABLE_FALLBACK_VERSION: &str = "([^"]+)";/,
    upstream: () => npmLatest("@openai/codex"),
  },
  {
    id: "copilot",
    name: "Copilot CLI",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const COPILOT_CLI_VERSION: &str = "([^"]+)";/,
    upstream: () => npmLatest("@github/copilot"),
  },
  {
    id: "grok",
    name: "Grok CLI",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const GROK_CLI_VERSION: &str = "([^"]+)";/,
    upstream: () => npmLatest("@xai-official/grok"),
  },
  {
    id: "antigravity",
    name: "Antigravity Hub",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const ANTIGRAVITY_HUB_VERSION: &str = "([^"]+)";/,
    upstream: async () => {
      const data = await fetchJson("https://antigravity.google/api/releases.json");
      return requireVersion(data.latest?.hub?.version, "Antigravity latest Hub release");
    },
  },
  {
    id: "kimi",
    name: "Kimi Code CLI",
    file: "crates/relay-core/src/providers/partner/kimi.rs",
    pattern: /const KIMI_CLI_VERSION: &str = "([^"]+)";/,
    upstream: async () => {
      const text = await fetchText("https://code.kimi.com/kimi-code/latest", "text/plain");
      return requireVersion(text, "Kimi latest release");
    },
  },
  {
    id: "muse",
    name: "Muse Code",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const MUSE_CLI_VERSION: &str = "([^"]+)";/,
    upstream: async () => {
      const data = await fetchJson("https://api.meta.ai/muse-code/channels/muse-stable");
      return requireVersion(data.version, "Muse stable channel");
    },
    normalize: (version) => version.split("-")[0].trim(),
  },
  {
    id: "devin",
    name: "Devin CLI",
    file: "crates/relay-core/src/providers/partner/client.rs",
    pattern: /const DEVIN_CHAT_CLIENT_VERSION: &str = "([^"]+)";/,
    upstream: async () => {
      const data = await fetchJson("https://static.devin.ai/cli/current/manifest.json");
      return requireVersion(data.version, "Devin CLI manifest");
    },
  },
];

export async function readPinnedVersion(check, base = root) {
  const source = await readFile(resolve(base, check.file), "utf8");
  const match = check.pattern.exec(source);
  if (!match) throw new Error(`pinned version not found in ${check.file}`);
  return match[1];
}

export async function checkClientVersions({ clients = CLIENT_VERSION_CHECKS, fetchUpstream } = {}) {
  return Promise.all(
    clients.map(async (check) => {
      try {
        const pinned = await readPinnedVersion(check);
        const raw = String(
          fetchUpstream ? await fetchUpstream(check) : await check.upstream(),
        ).trim();
        const comparison = check.normalize ? check.normalize(raw) : raw;
        return {
          id: check.id,
          name: check.name,
          pinned,
          upstream: raw,
          comparison,
          status: comparison === pinned ? "up-to-date" : "outdated",
        };
      } catch (error) {
        return {
          id: check.id,
          name: check.name,
          status: "error",
          error: error instanceof Error ? error.message : String(error),
        };
      }
    }),
  );
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) {
    console.log("Usage: bun scripts/check/check-client-versions.mjs [--fail-on-outdated]");
    console.log("Reports newer upstream releases for pinned client envelopes; never edits files.");
    return;
  }
  const results = await checkClientVersions();
  for (const result of results) {
    if (result.status === "error") {
      console.log(`${result.name}: error: ${result.error}`);
      continue;
    }
    const upstream =
      result.upstream === result.comparison
        ? result.upstream
        : `${result.upstream} (release ${result.comparison})`;
    const status = result.status === "outdated" ? "update available" : "up to date";
    console.log(`${result.name}: pinned ${result.pinned}, upstream ${upstream} - ${status}`);
  }
  const outdated = results.filter((result) => result.status === "outdated").length;
  const errors = results.filter((result) => result.status === "error").length;
  console.log(
    `\n${results.length} clients checked: ${outdated} update(s), ${errors} upstream error(s). No files were changed.`,
  );
  if (args.includes("--fail-on-outdated") && (outdated > 0 || errors > 0)) {
    process.exitCode = 1;
  }
}

const invokedPath = process.argv[1] ? resolve(process.argv[1]).toLowerCase() : "";
if (invokedPath && invokedPath === resolve(fileURLToPath(import.meta.url)).toLowerCase()) {
  await main();
}
