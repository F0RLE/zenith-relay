import { acquireActivity } from "../lib/activity.mjs";
import { rustFormatSteps } from "../check/steps.mjs";
import { runVerification } from "../check/verify.mjs";

const usage = "Usage: bun run fmt [--write]\nCheck all Rust workspaces. Only --write applies formatting.";

export function formatSteps(args) {
  if (!args.length) return rustFormatSteps();
  if (args.length === 1 && args[0] === "--write") return rustFormatSteps({ write: true });
  throw Error(usage);
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) console.log(usage);
  else {
    try {
      const steps = formatSteps(args);
      const release = acquireActivity("fmt");
      try { process.exitCode = await runVerification(steps, { jobs: 1 }); }
      finally { release(); }
    } catch (error) { console.error(error.message); process.exitCode = 2; }
  }
}
