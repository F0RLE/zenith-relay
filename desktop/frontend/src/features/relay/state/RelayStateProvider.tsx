import { useCallback, useEffect, useLayoutEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { applyLanguagePresentation, synchronizeNativeLanguage } from "@/i18n/presentation";
import { setWindowBackgroundColor } from "@/platform/desktop";
import { relayCommands } from "../api/commands";
import { useConfirm } from "../components/ui/confirm";
import { buildAccountIdentityIndex, displayAccountIdentity } from "./accountIdentity";
import { useAccountIdentityReveal } from "./useAccountIdentityReveal";
import { useRelayOperations } from "./useRelayOperations";
import { useRelayPreferences } from "./useRelayPreferences";
import { useRelayRuntime } from "./useRelayRuntime";
import { useRelayUsage } from "./useRelayUsage";
import { RelayStateContexts, type PerformOptions, type RelayContextValue, type RelayUsageContextValue } from "./relayStateContext";
import { createRuntimeAccountLabelProjector } from "./runtimeDisplay";

export { useRelayState } from "./relayStateContext";
export type { Feedback } from "./relayStateContext";

export function RelayStateProvider({ children }: { children: ReactNode }) {
  const { i18n, t } = useTranslation();
  const confirm = useConfirm();
  const [revealedAccountIdentities, setRevealedAccountIdentities] = useState<Record<string, string>>({});
  const {
    busy,
    cardRefreshes,
    feedback,
    poolConnectionFailed,
    performOperation,
    cancelOperations,
    clearFeedback,
    reportErrorFeedback,
  } = useRelayOperations();
  const {
    loadLocalUsage,
    localUsagePage,
    localUsageQueryKey,
    getCachedLocalUsage,
    resetUsage,
    invalidateLocalUsage,
    invalidateUsageCache,
  } = useRelayUsage(relayCommands);
  const {
    mode,
    setMode,
    page,
    setPage,
    runtime,
    runtimeReady,
    runtimeStale,
    lastActivityMemberKey,
    runtimeRevision,
    reports,
    loading,
    refresh,
  } = useRelayRuntime({
    cancelOperations,
    resetUsage,
    invalidateUsageCache,
    reportErrorFeedback,
  });
  const {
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
  } = useRelayPreferences(setRevealedAccountIdentities);
  const canRevealAccountIdentities = mode === "local" && runtimeReady;
  const accountIdentitiesBusy = useAccountIdentityReveal({
    accounts: runtime?.accounts ?? [],
    canReveal: canRevealAccountIdentities,
    identitiesVisible: accountIdentitiesVisible,
    mode,
    setRevealedIdentities: setRevealedAccountIdentities,
  });
  const accountIndex = useMemo(() => buildAccountIdentityIndex(runtime?.accounts ?? []), [runtime?.accounts]);

  const perform = useCallback(async (
    operationId: string,
    work: () => Promise<unknown>,
    successKey?: string,
    options?: PerformOptions,
  ) => performOperation(operationId, work, refresh, successKey, options), [performOperation, refresh]);

  const activateCodexProfile = useCallback<RelayContextValue["activateCodexProfile"]>(async (
    profileOperationId, work, launchAfter = false, afterConfirmation,
  ) => {
    if (profileSwitchBackupPrompt && !await confirm(t("profiles.switchBackupMessage"), {
      title: t("profiles.switchBackupTitle"),
      confirmLabel: t("profiles.switchBackupAction"),
    })) return false;
    if (afterConfirmation && !await afterConfirmation()) return false;
    return perform(profileOperationId, work, launchAfter ? "feedback.launched" : "feedback.profileAttached", {
      backgroundRefresh: true,
      refreshOnError: Boolean(afterConfirmation),
      ...(launchAfter ? { afterWork: relayCommands.launchManagedCodex, afterWorkFailureKey: "feedback.launchFailed" } : {}),
    });
  }, [confirm, perform, profileSwitchBackupPrompt, t]);

  const saveLocalSetting = useCallback((
    operationId: string,
    unavailableKey: string,
    save: () => Promise<unknown>,
    { reportSuccess = true } = {},
  ) => perform(
    operationId,
    mode === "local" ? save : () => Promise.reject(new Error(t(unavailableKey))),
    reportSuccess ? "feedback.saved" : undefined,
    { backgroundRefresh: true, uiLock: false },
  ), [mode, perform, t]);

  const setCodexBackgroundTasksEnabled = useCallback((enabled: boolean) => saveLocalSetting(
    "codex-background-tasks",
    "errors.chatgpt_background_tasks_unavailable",
    () => relayCommands.setCodexBackgroundTasks(enabled),
  ), [saveLocalSetting]);

  const restartManagedCodexIfRunning = useCallback(async () => {
    const wasRunning = await relayCommands.stopManagedCodex();
    if (wasRunning) await relayCommands.launchManagedCodex();
  }, []);

  const setCodexWebsocketsEnabled = useCallback(async (enabled: boolean) => {
    const saved = await saveLocalSetting(
      "codex-websockets",
      "errors.chatgpt_websockets_unavailable",
      () => relayCommands.setCodexWebsockets(enabled),
      { reportSuccess: false },
    );
    if (!saved) return false;
    // Restart failure must not undo a setting already saved in the local runtime and profile.
    await perform("codex-websockets-restart", restartManagedCodexIfRunning,
      "feedback.saved", { skipRefresh: true, uiLock: false });
    return true;
  }, [perform, restartManagedCodexIfRunning, saveLocalSetting]);

  const setRouteRecoveryEnabled = useCallback((enabled: boolean) => saveLocalSetting(
    "route-recovery",
    "errors.chatgpt_retry_until_available_unavailable",
    () => relayCommands.setChatgptRetryUntilAvailable(enabled),
  ), [saveLocalSetting]);

  useLayoutEffect(() => {
    const systemTheme = window.matchMedia("(prefers-color-scheme: dark)");
    const applyTheme = () => {
      document.documentElement.dataset["theme"] = theme;
      const dark = theme === "dark" || (theme === "system" && systemTheme.matches);
      void setWindowBackgroundColor(dark ? "#141414" : "#f4f3ee");
    };
    applyTheme();
    if (theme !== "system") return;
    systemTheme.addEventListener("change", applyTheme);
    return () => systemTheme.removeEventListener("change", applyTheme);
  }, [theme]);

  const accountDisplayName = useCallback((accountId?: string | null, fallbackLabel?: string | null) => {
    return displayAccountIdentity({
      index: accountIndex,
      ...(accountId !== undefined ? { accountId } : {}),
      ...(fallbackLabel !== undefined ? { fallbackLabel } : {}),
      identitiesVisible: accountIdentitiesVisible,
      canReveal: canRevealAccountIdentities,
      mode,
      revealedIdentities: revealedAccountIdentities,
    });
  }, [accountIdentitiesVisible, accountIndex, canRevealAccountIdentities, mode, revealedAccountIdentities]);

  const projectAccountLabels = useMemo(createRuntimeAccountLabelProjector, []);
  const displayRuntime = useMemo(
    () => projectAccountLabels(runtime, accountDisplayName),
    [accountDisplayName, projectAccountLabels, runtime],
  );
  const relayContextValue = useMemo<RelayContextValue>(() => ({
    mode,
    setMode,
    page,
    setPage,
    runtime: displayRuntime,
    runtimeReady,
    runtimeStale,
    runtimeRevision,
    accountIdentitiesVisible,
    accountIdentitiesBusy,
    canRevealAccountIdentities,
    setAccountIdentitiesVisible,
    accountValueVisible,
    setAccountValueVisible,
    accountDisplayName,
    loading,
    busy,
    cardRefreshes,
    feedback,
    poolConnectionFailed,
    refresh,
    perform,
    activateCodexProfile,
    clearFeedback,
    theme,
    setTheme,
    profileSwitchBackupPrompt,
    setProfileSwitchBackupPrompt,
    launchApplicationAfterConnect,
    setLaunchApplicationAfterConnect,
    codexPoolOauthSelection,
    setCodexPoolOauthSelection,
    codexBackgroundTasksEnabled: displayRuntime?.gateway.codexBackgroundTasksEnabled ?? true,
    setCodexBackgroundTasksEnabled,
    setCodexWebsocketsEnabled,
    codexWebsocketsEnabled: displayRuntime?.gateway.codexWebsocketsEnabled ?? true,
    routeRecoveryEnabled: displayRuntime?.gateway.chatgptRetryUntilAvailable ?? false,
    setRouteRecoveryEnabled,
  }), [
    mode,
    setMode,
    page,
    setPage,
    displayRuntime,
    runtimeReady,
    runtimeStale,
    runtimeRevision,
    accountIdentitiesVisible,
    accountIdentitiesBusy,
    canRevealAccountIdentities,
    setAccountIdentitiesVisible,
    accountValueVisible,
    setAccountValueVisible,
    accountDisplayName,
    loading,
    busy,
    cardRefreshes,
    feedback,
    poolConnectionFailed,
    refresh,
    perform,
    activateCodexProfile,
    clearFeedback,
    theme,
    setTheme,
    profileSwitchBackupPrompt,
    setProfileSwitchBackupPrompt,
    launchApplicationAfterConnect,
    setLaunchApplicationAfterConnect,
    codexPoolOauthSelection,
    setCodexPoolOauthSelection,
    setCodexBackgroundTasksEnabled,
    setCodexWebsocketsEnabled,
    setRouteRecoveryEnabled,
  ]);

  const usage = useMemo<RelayUsageContextValue>(() => ({
    localUsagePage,
    localUsageQueryKey,
    getCachedLocalUsage,
    loadLocalUsage,
    invalidateLocalUsage,
    reports,
  }), [getCachedLocalUsage, invalidateLocalUsage, loadLocalUsage, localUsagePage, localUsageQueryKey, reports]);

  useEffect(() => {
    const { language, messages } = applyLanguagePresentation(i18n);
    void synchronizeNativeLanguage(() => relayCommands.setUiLanguage(language, messages)).catch(() => undefined);
  }, [i18n.language]);

  return <RelayStateContexts contextValue={relayContextValue} lastActivityMemberKey={lastActivityMemberKey} usage={usage}>{children}</RelayStateContexts>;
}
