import { useCallback, useState, type Dispatch, type SetStateAction } from "react";
import { flushSync } from "react-dom";
import { useThemeTransition } from "@shared/hooks/useThemeTransition";
import {
  RELAY_STORAGE_KEYS,
  readAccountValueVisibility,
  readCodexPoolOauthSelection,
  readLaunchApplicationAfterConnect,
  readRelayPreference,
  writeAccountValueVisibility,
  writeCodexPoolOauthSelection,
  writeLaunchApplicationAfterConnect,
  writeRelayPreference,
} from "./relayPreferences";

/** Own persisted UI preferences so the runtime provider only coordinates data. */
export function useRelayPreferences(setRevealedAccountIdentities: Dispatch<SetStateAction<Record<string, string>>>) {
  const [theme, setThemeState] = useState<"system" | "light" | "dark">(
    () => readRelayPreference(RELAY_STORAGE_KEYS.theme, "system") as "system" | "light" | "dark",
  );
  const [profileSwitchBackupPrompt, setProfileSwitchBackupPromptState] = useState(
    () => readRelayPreference(RELAY_STORAGE_KEYS.profileSwitchBackupPrompt, "0") === "1",
  );
  const [launchApplicationAfterConnect, setLaunchApplicationAfterConnectState] = useState(readLaunchApplicationAfterConnect);
  const [codexPoolOauthSelection, setCodexPoolOauthSelectionState] = useState(
    readCodexPoolOauthSelection,
  );
  const [accountIdentitiesVisible, setAccountIdentitiesVisibleState] = useState(
    () => readRelayPreference(RELAY_STORAGE_KEYS.accountIdentitiesVisible, "0") === "1",
  );
  const [accountValueVisible, setAccountValueVisibleState] = useState(readAccountValueVisibility);

  const transition = useThemeTransition();
  const setTheme = useCallback((next: typeof theme, origin?: Element) => {
    const system = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    const palette = (choice: typeof theme) => choice === "system" ? system : choice;
    transition({
      origin,
      immediate: !origin || palette(theme) === palette(next),
      apply() {
        writeRelayPreference(RELAY_STORAGE_KEYS.theme, next);
        flushSync(() => setThemeState(next));
      },
    });
  }, [theme, transition]);

  const setProfileSwitchBackupPrompt = useCallback((enabled: boolean) => {
    writeRelayPreference(RELAY_STORAGE_KEYS.profileSwitchBackupPrompt, enabled ? "1" : "0");
    setProfileSwitchBackupPromptState(enabled);
  }, []);

  const setLaunchApplicationAfterConnect = useCallback((enabled: boolean) => {
    writeLaunchApplicationAfterConnect(enabled);
    setLaunchApplicationAfterConnectState(enabled);
  }, []);

  const setCodexPoolOauthSelection = useCallback((selection: string) => {
    writeCodexPoolOauthSelection(selection);
    setCodexPoolOauthSelectionState(selection);
  }, []);

  const setAccountIdentitiesVisible = useCallback((visible: boolean) => {
    writeRelayPreference(RELAY_STORAGE_KEYS.accountIdentitiesVisible, visible ? "1" : "0");
    setAccountIdentitiesVisibleState(visible);
    if (!visible) setRevealedAccountIdentities({});
  }, [setRevealedAccountIdentities]);

  const setAccountValueVisible = useCallback((visible: boolean) => {
    writeAccountValueVisibility(visible);
    setAccountValueVisibleState(visible);
  }, []);

  return {
    theme,
    setTheme,
    profileSwitchBackupPrompt,
    setProfileSwitchBackupPrompt,
    launchApplicationAfterConnect,
    setLaunchApplicationAfterConnect,
    codexPoolOauthSelection,
    setCodexPoolOauthSelection,
    accountIdentitiesVisible,
    setAccountIdentitiesVisible,
    accountValueVisible,
    setAccountValueVisible,
  };
}
