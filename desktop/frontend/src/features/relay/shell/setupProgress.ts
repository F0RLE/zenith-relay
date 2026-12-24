import type { ApplicationProtocolSetting, LaunchApplication, RuntimeSnapshot } from "../api/types";
import { canAccountJoinPool } from "../poolMembership";
import type { SetupTarget } from "./setupNavigation";

type Inventory = { accounts: readonly { id: string }[]; sources: readonly unknown[] };

export function shouldGuide(runtime: Inventory, saved: string, legacy: string) {
  if (saved === "active" || saved === "off") return saved === "active";
  if (legacy === "off") return false;
  if (!runtime.accounts.length && !runtime.sources.length) return true;
  // Recognize an interrupted old guide, but never migrate an account ID or select it for the user.
  return runtime.accounts.some(({ id }) => legacy === `connect:${id}` || legacy === `check:${id}`);
}

export function nextSetupAction({ accounts, sources, gateway }: RuntimeSnapshot): SetupTarget["action"] {
  if (!accounts.length && !sources.length) return "connection";
  const review = !accounts.length ? "review-source" : "review";
  const usable = accounts.filter(item => !item.routeInactive && item.proxyAvailable !== false &&
    item.authState.state === "active" && canAccountJoinPool(item) &&
    (item.oauthClientKind !== "codex" || gateway.codexTextModelsEnabled));
  const available = [...usable, ...sources].filter(item => item.enabled && item.secretAvailable && !item.draining);
  const members = available.filter(item => item.inPool);
  if (!members.length) return available.length ? "pool-add" : review;
  // Connecting starts the API; live route and catalog checks only make sense afterwards.
  if (!gateway.running) return "pool-connect";
  if (!members.some(item => item.operationalStatus === "rotation")) return review;
  return gateway.visibleModelIds.length ? "pool-connect" : "models";
}

/** The native reader checks the application's actual pool key and compatible text routes. */
export async function checkApplications(
  read: (app: LaunchApplication) => Promise<ApplicationProtocolSetting>, signal: AbortSignal,
) {
  let failed = false;
  let attached = false;
  for (const app of ["chatgpt", "claude-desktop", "opencode"] as const) {
    if (signal.aborted) return;
    try {
      const profile = await read(app);
      if (profile.reconnectRequired !== false) continue;
      attached = true;
      if (profile.available.some(value => value !== "auto" && (profile.policy === "auto" || value === profile.policy))) {
        return "ready";
      }
    } catch {
      // One unreadable profile must not prevent checking another installed client.
      failed = true;
    }
  }
  return failed ? "retry" : attached ? "models" : "connect";
}
