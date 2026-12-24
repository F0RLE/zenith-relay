import { useEffect, useState } from "react";
import { Braces, ChevronDown, Database, FolderOpen, Monitor, RefreshCw, Trash } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { APP_VERSION, restartApplication } from "@/platform/desktop";
import { relayCommands } from "@/features/relay/api/commands";
import { settingsCommands } from "@/features/relay/api/settings";
import type { DiagnosticSettings, RelayStorageInfo } from "@/features/relay/api/types";
import { Button, CopyButton, PageHeader, SettingsGroup, SettingToggle, StatusBadge, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useExportProtection } from "@/features/relay/hooks/useExportProtection";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import { CodexTextModelsControl } from "./CodexTextModelsControl";
import { AppearanceSettings } from "./AppearanceSettings";
import { ClientStartControl } from "./ClientStartControl";

type SettingsUpdateState = "idle" | "checking" | "current" | "available" | "error" | "skipped";

// Native storage roots are fixed for this process. Reuse only these paths,
// not mutable diagnostic settings, and never persist them in display storage.
let cachedStorageInfo: RelayStorageInfo | null = null;
let pendingStorageInfo: Promise<RelayStorageInfo> | null = null;
function loadStorageInfo() {
  if (cachedStorageInfo) return Promise.resolve(cachedStorageInfo);
  pendingStorageInfo ??= settingsCommands.storageInfo().then((info) => {
    cachedStorageInfo = info;
    return info;
  }).finally(() => { pendingStorageInfo = null; });
  return pendingStorageInfo;
}

export function SettingsPage({ updateCheckState, updateVersion, onCheckUpdates }: { updateCheckState: SettingsUpdateState; updateVersion: string | null; onCheckUpdates: () => Promise<SettingsUpdateState> }) {
  const { t } = useTranslation();
  const { mode, profileSwitchBackupPrompt, setProfileSwitchBackupPrompt, launchApplicationAfterConnect, setLaunchApplicationAfterConnect, perform, busy } = useRelayState();
  const confirm = useConfirm();
  const protection = useExportProtection(mode === "local");
  const changeProtection = async (enabled: boolean) => {
    if (!enabled && !await confirm(t("settings.exportProtectionConfirm"), { danger: true })) return;
    await perform("export-protection", async () => {
      protection.setRequired(await settingsCommands.setExportProtection(enabled));
    }, "feedback.saved", { skipRefresh: true });
  };
  const [storageInfo, setStorageInfo] = useState(() => cachedStorageInfo);
  const [storageUnavailable, setStorageUnavailable] = useState(false);
  const [diagnosticSettings, setDiagnosticSettings] = useState<DiagnosticSettings | null>(null);
  const [diagnosticsUnavailable, setDiagnosticsUnavailable] = useState(false);
  useEffect(() => {
    let active = true;
    void loadStorageInfo()
      .then((storageInfo) => { if (active) setStorageInfo(storageInfo); })
      .catch(() => { if (active) setStorageUnavailable(true); });
    return () => { active = false; };
  }, []);
  useEffect(() => {
    let active = true;
    void settingsCommands.diagnosticSettings()
      .then((diagnosticSettings) => { if (active) setDiagnosticSettings(diagnosticSettings); })
      .catch(() => { if (active) setDiagnosticsUnavailable(true); });
    return () => { active = false; };
  }, []);
  const debugMode = usePendingFlag(diagnosticSettings?.debugEnabled ?? false);
  const updateDiagnosticDebug = async (enabled: boolean) => {
    const updatedDiagnosticSettings = await settingsCommands.setDiagnosticDebugMode(enabled);
    setDiagnosticSettings(updatedDiagnosticSettings);
    return updatedDiagnosticSettings;
  };
  const reset = async () => {
    if (!await confirm(t("settings.resetDataConfirm"), { danger: true })) return;
    await perform("recovery-reset", settingsCommands.resetLocalData, "feedback.reset", {
      afterWork: restartApplication, afterWorkFailureKey: "feedback.resetRestartFailed",
      refreshOnError: true,
    });
  };
  const updateStatus = updateCheckState === "available" ? { status: "info" as const, label: t("updates.availableVersion", { version: updateVersion }) }
    : updateCheckState === "error" ? { status: "error" as const, label: t("update.failed") }
      : updateCheckState === "skipped" ? { status: "warning" as const, label: t("updates.skipped") }
        : updateCheckState === "checking" ? { status: "info" as const, label: t("update.checking") }
          : updateCheckState === "idle" ? { status: "disabled" as const, label: t("updates.notChecked") }
            : { status: "ready" as const, label: t("update.upToDate") };

  const pathRow = (folder: Parameters<typeof relayCommands.openFolder>[0], path: string | undefined, title: string, action?: string) => {
    const operation = `open-${folder.replaceAll("_", "-")}`;
    return <div className="settings-control-row settings-path-row">
      <div>
        <strong>{title}</strong>
        <small><code dir="ltr" data-relay-tooltip={path}>{path ?? t(storageUnavailable ? "settings.pathUnavailable" : "settings.pathLoading")}</code></small>
      </div>
      <CopyButton value={path ?? ""} disabled={!path} label={`${t("settings.copyPath")}: ${title}`} />
      <Button variant="secondary" icon={<FolderOpen aria-hidden />} busy={busy === operation} aria-label={action ?? `${t("settings.openFolder")}: ${title}`}
        onClick={() => perform(operation, () => relayCommands.openFolder(folder), "feedback.opened", { skipRefresh: true })}>{t("settings.openFolder")}</Button>
    </div>;
  };
  const folders = <>
    {pathRow("data", storageInfo?.dataPath, t("settings.dataPath"), t("settings.openData"))}
    {pathRow("logs", storageInfo?.logsPath, t("settings.logsPath"), t("settings.openLogs"))}
    <details className="settings-folders">
      <summary className="settings-control-row"><strong>{t("settings.moreFolders")}</strong><ChevronDown /></summary>
      {pathRow("root", storageInfo?.rootPath, t("settings.rootPath"))}
      {pathRow("config", storageInfo?.configPath, t("settings.configPath"))}
      {pathRow("database", storageInfo?.databasePath, t("settings.databasePath"))}
      {pathRow("recovery", storageInfo?.recoveryPath, t("settings.recoveryPath"))}
      {storageInfo?.profilesPath !== null && pathRow("profiles", storageInfo?.profilesPath, t("settings.profilesPath"))}
      {pathRow("cache", storageInfo?.cachePath, t("settings.cachePath"))}
      {pathRow("temp", storageInfo?.tempPath, t("settings.tempPath"))}
    </details>
  </>;

  return <section className="relay-page relay-workspace-page settings-page">
    <PageHeader workspace title={t("nav.settings")} />
    <div className="settings-groups">
      <AppearanceSettings />

      <SettingsGroup icon={<Monitor aria-hidden />} title={t("settings.application")}>
        <SettingToggle
          label={t("settings.launchAfterConnect")}
          description={t("settings.launchAfterConnectHint")}
          checked={launchApplicationAfterConnect}
          onChange={setLaunchApplicationAfterConnect}
        />
        <ClientStartControl />
        {mode === "local" ? <>
          <SettingToggle
            className="settings-profile-backup-toggle"
            label={t("settings.switchWithoutConfirmation")}
            description={t("settings.switchWithoutConfirmationHint")}
            checked={!profileSwitchBackupPrompt}
            onChange={enabled => setProfileSwitchBackupPrompt(!enabled)}
          />
          <CodexTextModelsControl />
        </> : null}
        <div className="settings-control-row">
          <div>
            <strong>{t("settings.currentVersion")}</strong>
            <div className="settings-version-meta" role="status" aria-live="polite">
              <span>v{APP_VERSION}</span>
              <StatusBadge status={updateStatus.status} label={updateStatus.label} />
            </div>
          </div>
          <Button variant="secondary" icon={<RefreshCw aria-hidden />} busy={updateCheckState === "checking"} onClick={() => void onCheckUpdates()}>{t("common.check")}</Button>
        </div>
        {mode !== "local" ? folders : null}
      </SettingsGroup>

      {mode === "local" ? <SettingsGroup icon={<Database aria-hidden />} title={t("settings.localData")}>
        {folders}
        <SettingToggle
          label={t("settings.exportProtection")}
          description={t(protection.unavailable ? "settings.exportProtectionUnavailable" : "settings.exportProtectionHint")}
          checked={protection.required !== false}
          disabled={protection.required === null || protection.unavailable || Boolean(busy)}
          onChange={changeProtection}
        />
        <div className="settings-debug-section">
          <SettingToggle
            className="settings-debug-toggle"
            label={t("settings.debugMode")}
            description={diagnosticSettings
              ? t("settings.debugModeHint")
              : t(diagnosticsUnavailable ? "settings.debugModeUnavailable" : "settings.debugModeLoading")}
            checked={debugMode.checked}
            disabled={diagnosticSettings === null || debugMode.saving}
            onChange={(enabled) => debugMode.select(enabled, () => perform("diagnostics-debug", () => updateDiagnosticDebug(enabled), "feedback.saved", { backgroundRefresh: true, uiLock: false }))}
          />
        </div>
        <div className="settings-control-row settings-danger-row">
          <div><strong>{t("settings.resetData")}</strong><small>{t("settings.resetDataHint")}</small></div>
          <Button variant="danger" icon={<Trash />} busy={busy === "recovery-reset"} onClick={reset}>{t("common.reset")}</Button>
        </div>
      </SettingsGroup> : null}

      {mode === "local" && diagnosticSettings?.debugEnabled ? <SettingsGroup icon={<Braces />} title={t("settings.diagnostics")}>
        {pathRow("error_logs", storageInfo?.errorLogsPath, t("settings.errorLogs"), t("settings.openErrors"))}
        {pathRow("crash_logs", storageInfo?.crashLogsPath, t("settings.crashLogs"), t("settings.openCrashes"))}
        {pathRow("operation_logs", storageInfo?.operationLogsPath, t("settings.operationLogs"), t("settings.openOperations"))}
      </SettingsGroup> : null}
    </div>
  </section>;
}
