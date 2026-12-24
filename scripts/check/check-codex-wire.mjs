// Stable entry point used by the opt-in Desktop integration test.
import { main } from "../diagnostics/check-codex-wire.mjs";
export * from "../diagnostics/check-codex-wire.mjs";
if (import.meta.main) await main();
