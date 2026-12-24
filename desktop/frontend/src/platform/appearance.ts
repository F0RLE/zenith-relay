// Mirror only display choices. Account IDs, addresses, in-progress operations
// and cached reports stay in their original stores.
const fields = [
  "relay.theme", "relay.language", "relay.mode", "relay.sidebarCollapsed", "relay.firstSetup",
  "relay.accountsGroupByPlan", "relay.launchApplicationAfterConnect",
  "relay.profileSwitchBackupPrompt", "relay.usageRequestTableLayout",
];

type Values = Record<string, string>;
type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;
type Save = (values: Values) => Promise<void>;

function local(): Store | undefined {
  try { return globalThis.localStorage; } catch { return undefined; }
}

export function appearanceStore(saved: Values, save: Save, browser?: Store): Store {
  const values = { ...saved };
  let pending: Values = {};
  let writing = false;
  const flush = async () => {
    if (writing) return;
    writing = true;
    try {
      while (Object.keys(pending).length) {
        const patch = pending;
        pending = {};
        try { await save(patch); }
        catch {
          // A newer selection may already be waiting. Otherwise retry
          // on the next change, not on a timer or in a busy loop.
          const queued = Object.keys(pending).length;
          pending = { ...patch, ...pending };
          if (!queued) break;
        }
      }
    } finally { writing = false; }
  };
  for (const key of fields) {
    try {
      const previous = browser?.getItem(key);
      const value = saved[key];
      if (value === undefined && previous && previous.length <= 1024) {
        pending[key] = values[key] = previous;
      } else if (value && value !== previous) browser?.setItem(key, value);
    } catch { /* Native values remain usable without a browser cache. */ }
  }
  void flush();
  return {
    getItem(key) {
      return values[key] ?? browser?.getItem(key) ?? null;
    },
    setItem(key, value) {
      if (!fields.includes(key)) {
        if (!browser) throw new Error();
        return browser.setItem(key, value);
      }
      if (values[key] === value) return;
      pending[key] = values[key] = value;
      void flush();
      try { browser?.setItem(key, value); } catch { /* Native storage is authoritative. */ }
    },
    removeItem(key) { browser?.removeItem(key); },
  };
}

let preferences: Store | undefined;
export const preferenceStorage = () => preferences ?? local();

export async function restoreAppearance(read: () => Promise<Values>, save: Save) {
  // A missing or older host must not block the first render indefinitely.
  let timeout: ReturnType<typeof setTimeout> | undefined;
  try {
    const saved = await Promise.race([
      read(),
      new Promise<null>(resolve => { timeout = setTimeout(() => resolve(null), 500); }),
    ]);
    if (saved) preferences = appearanceStore(saved, save, local());
  } catch { /* An unreadable file must not be overwritten with defaults. */ }
  finally { clearTimeout(timeout); }
}
