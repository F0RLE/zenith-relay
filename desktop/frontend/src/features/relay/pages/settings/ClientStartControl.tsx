import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { getPlatform } from "@/platform/desktop";
import { settingsCommands } from "@/features/relay/api/settings";
import type { LaunchApplication } from "@/features/relay/api/types";
import { Button, SettingToggle } from "@/features/relay/components/Ui";
import { readRelayPreference, RELAY_STORAGE_KEYS, writeRelayPreference } from "@/features/relay/state/relayPreferences";

const clients = [
  { id: "chatgpt", label: "Codex" },
  { id: "claude-desktop", label: "Claude Desktop" },
  { id: "opencode", label: "OpenCode" },
] as const;
const all = clients.map(({ id }) => id);

// Only remember which boxes to restore on explicit opt-in. Windows owns the
// enabled state, including after the user removes the startup registration.
function lastSelection() {
  const stored = readRelayPreference(RELAY_STORAGE_KEYS.lastClientStartSelection, "").split(",");
  const selected = all.filter((id) => stored.includes(id));
  return selected.length ? selected : all;
}

export function ClientStartControl() {
  const { t } = useTranslation();
  const [windows, setWindows] = useState(false);
  const [selected, setSelected] = useState<LaunchApplication[] | null>(null);
  const [pending, setPending] = useState<LaunchApplication[] | null>(null);
  const [failure, setFailure] = useState<"load" | "save" | "other" | null>(null);
  const [reload, setReload] = useState(0);
  const saving = useRef(false);
  const group = useRef<HTMLDivElement>(null);
  const restoreFocus = useRef<HTMLElement | null>(null);

  useEffect(() => {
    let active = true;
    void getPlatform().then(async (platform) => {
      if (!active || platform !== "windows") return;
      setWindows(true);
      try {
        const value = await settingsCommands.clientStart();
        if (active) setSelected(value);
      } catch (error) {
        if (active) setFailure((error as { code?: string } | null)?.code === "client_start_other_copy" ? "other" : "load");
      }
    }).catch(() => undefined);
    return () => { active = false; };
  }, [reload]);

  // Windows can take long enough for the disabled control to lose focus.
  useLayoutEffect(() => {
    const previous = restoreFocus.current;
    if (!previous || pending || (!selected && !failure)) return;
    restoreFocus.current = null;
    if (document.activeElement !== document.body) return;
    const target = previous.isConnected && previous.matches(":enabled")
      ? previous : group.current?.querySelector<HTMLElement>(".relay-switch:enabled, button");
    target?.focus();
  }, [pending, selected, failure]);

  async function save(next: LaunchApplication[]) {
    if (saving.current || !selected) return;
    saving.current = true;
    restoreFocus.current = group.current?.querySelector<HTMLInputElement>("input:focus") ?? null;
    setPending(next);
    setFailure(null);
    try {
      const saved = await settingsCommands.setClientStart(next, selected);
      setSelected(saved);
      writeRelayPreference(RELAY_STORAGE_KEYS.lastClientStartSelection, (saved.length ? saved : selected).join(","));
    } catch (error) {
      setFailure((error as { code?: string } | null)?.code === "client_start_other_copy" ? "other" : "save");
    } finally {
      saving.current = false;
      setPending(null);
    }
  }

  if (!windows) return null;
  const disabled = !!pending || !selected || !!failure;
  const visible = pending ?? selected;
  const title = t("settings.clientStart");
  return <div className="settings-client-start" ref={group} aria-busy={!!pending}>
    <SettingToggle label={title} description={t("settings.clientStartHint")}
      checked={!!visible?.length} disabled={disabled}
      onChange={(enabled) => void save(enabled ? lastSelection() : [])} />
    {visible?.length ? <div role="group" aria-label={title} className="settings-client-options">
      {clients.map(({ id, label }) => <label key={id}>
        <img className={`application-picker-logo ${id}`} src={`/icons/${id}.svg`} alt="" draggable={false} />
        {label}
        <input type="checkbox" checked={visible.includes(id)} disabled={disabled}
          onChange={(event) => void save(all.filter((key) => key === id ? event.target.checked : visible.includes(key)))} />
      </label>)}
    </div> : null}
    {failure ? <FailureNotice message={t(failure === "other" ? "settings.clientStartOtherCopy"
        : failure === "save" ? "settings.clientStartSaveFailed" : "settings.clientStartLoadFailed")}>
      <Button variant="secondary" onClick={(event) => {
        restoreFocus.current = event.currentTarget;
        setSelected(null);
        setFailure(null);
        setReload((value) => value + 1);
      }}>{t("common.refresh")}</Button>
    </FailureNotice> : null}
  </div>;
}
