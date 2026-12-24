// Stable entry point used by the opt-in Desktop integration test.
import { main } from "../diagnostics/check-claude-effort-wire.mjs";
export * from "../diagnostics/check-claude-effort-wire.mjs";
if (import.meta.main) await main();
