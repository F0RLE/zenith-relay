import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { NativeMessages } from "../../../i18n/presentation";
import type {
  TrashedAccountSummary,
  AccountQuotaLimitUpdate,
  AccountExportInput,
  AccountExportResult,
  AccountLoginDetails,
  AccountLoginUpdate,
  AccountTotpPreview,
  AccountImportProgress,
  CandidateRuntimeSnapshot,
  ConfirmAccountImportResponse,
  ConfigurationPresetApplyResult,
  ConfigurationPresetPreview,
  ConsumeResetCreditResponse,
  DefaultServiceTier,
  CodexMemoryStage,
  ModelContextPolicy,
  DiagnosticSettings,
  ImportSession,
  CacheSessionRecord,
  LocalUsagePage,
  ClaudeDesktopStatus,
  ClaudeDesktopConnection,
  LaunchApplication,
  UpstreamProtocolPolicy,
  ApplicationProtocolSetting,
  LaunchPathSetting,
  OpenCodeConfigStatus,
  ProfileSnapshot,
  ProfileSnapshotList,
  OAuthFlow,
  OAuthClientKind,
  OAuthFlowEvent,
  OAuthCompletion,
  OAuthViewBounds,
  ProfileActivation,
  ProxyPoolImportResult,
  ProxyCheckResult,
  SourceConnectionDiagnostics,
  ProxySpeedTestResult,
  ProxyPoolSummary,
  RelayStorageInfo,
  RevealedAccountIdentity,
  UsageQuery,
  PoolRoutingPolicy,
  PoolRoutingEdit,
  PoolRotationView,
  RuntimeActivitySnapshot,
  RuntimeSnapshot,
  SourceStats,
  StoredProxyAssignmentResult,
  UsageExportRow,
  WakeTask,
} from "./types";
import { sanitizeFeedbackError } from "../state/feedback";
import { createUsagePageReader } from "./usagePage";
import { measureCommand } from "./commandPerformance";
import type { WeeklyCapacityReport } from "./types/weeklyCapacity";
import type { SourceCatalogRefresh } from "./types/source";

export type LocalNetworkAccess = {
  enabled: boolean;
  addresses: Array<{ interface: string; baseUrl: string }>;
};

export type ApplicationConnectionSetting = {
  proxyId: string | null;
  status: "default" | "saved" | "legacy" | "changed" | "not_saved" | "unsupported";
  nativeSupported: boolean;
  revision: string;
};

/**
 * Keep the command surface typed while making every rejected IPC call
 * observable in the native error log.  The reporter itself uses the raw
 * invoke function to avoid an error-reporting loop.
 */
export function invoke<T>(command: string, commandArgs?: Record<string, unknown>): Promise<T> {
  return measureCommand(
    command,
    () => tauriInvoke<T>(command, commandArgs),
    sample => tauriInvoke<void>("record_local_performance_sample", sample),
  ).catch((cause) => {
    if (command !== "record_frontend_diagnostic") {
      const error = sanitizeFeedbackError(cause, "ipc_failed", "Relay command failed");
      void tauriInvoke<void>("record_frontend_diagnostic", {
        input: {
          source: "tauri-command",
          operation: command,
          code: error.code,
          message: error.message,
        },
      }).catch(() => undefined);
    }
    throw cause;
  });
}

const readLocalUsagePage = createUsagePageReader((query) => {
  const { includeReport, ...input } = query;
  return invoke<LocalUsagePage>("get_local_usage_page", {
    input,
    ...(includeReport !== undefined ? { includeReport } : {}),
  });
});

export const relayCommands = {
  setUiLanguage: (language: string, messages: NativeMessages) => invoke<void>("set_ui_language", { language, messages }),
  localNetworkAccess: () => invoke<LocalNetworkAccess>("get_local_network_access"),
  setLocalNetworkAccess: (enabled: boolean, expectedEnabled: boolean) => invoke<LocalNetworkAccess>("update_local_network_access", { enabled, expectedEnabled }),
  launchApplication: (application: LaunchApplication) => invoke<void>("launch_application", { application }),
  getApplicationLaunchPath: (application: LaunchApplication) => invoke<LaunchPathSetting>("get_application_launch_path", { application }),
  getApplicationConnection: (application: "claude-desktop") => invoke<ApplicationConnectionSetting>("get_application_connection", { application }),
  setApplicationConnection: (application: "claude-desktop", proxyId: string | null, expectedRevision: string) =>
    invoke<ApplicationConnectionSetting>("set_application_connection", { application, proxyId, expectedRevision }),
  getApplicationUpstreamProtocol: (application: LaunchApplication) => invoke<ApplicationProtocolSetting>("get_application_upstream_protocol", { application }),
  setApplicationUpstreamProtocol: (application: LaunchApplication, policy: UpstreamProtocolPolicy, expected: UpstreamProtocolPolicy) =>
    invoke<ApplicationProtocolSetting>("set_application_upstream_protocol", { application, policy, expected }),
  setApplicationLaunchPath: (application: LaunchApplication, path: string | null) => invoke<LaunchPathSetting>("set_application_launch_path", { application, path }),
  pickApplicationLaunchPath: (application: LaunchApplication, path: string | null) => invoke<string | null>("pick_application_launch_path", { application, path }),
  onStateChanged: (callback: () => void) => listen("zenith-state-changed", callback),
  onProxyPoolChanged: (callback: () => void) => listen("zenith-proxy-pool-changed", callback),
  onRuntimeActivity: (callback: (activity: RuntimeActivitySnapshot) => void) => listen<RuntimeActivitySnapshot>("zenith-runtime-activity", (event) => callback(event.payload)),
  onUsageRecorded: (callback: () => void) => listen("zenith-usage-recorded", callback),
  localState: () => invoke<RuntimeSnapshot>("get_local_runtime_state"),
  localRuntimeOrder: () => invoke<{ routingOrder: CandidateRuntimeSnapshot[]; poolRotation: PoolRotationView | null }>("get_local_runtime_order"),
  localUsagePage: readLocalUsagePage,
  localWeeklyCapacity: (input: { fromMs: number; toMs: number; bucketMs: number; accountId?: string }) =>
    invoke<WeeklyCapacityReport>("get_local_weekly_capacity", { input }),
  setWeeklyCapacityCoverage: (input: { accountId: string; ledgerKey: string; mixedUsage: boolean; expectedMixedUsage: boolean }) =>
    invoke<void>("set_local_weekly_capacity_coverage", { input }),
  localCacheSessions: (usageQuery: UsageQuery = {}, scope?: Pick<CacheSessionRecord, "clientContextId" | "candidateKind" | "candidateId" | "model">) => invoke<CacheSessionRecord[]>("get_local_cache_sessions", {
    input: usageQuery, ...(scope ? { scope } : {}),
  }),
  clearLocalUsage: () => invoke("clear_local_usage"),

  createSource: (sourceInput: Record<string, unknown>) => invoke("create_local_source", { input: sourceInput }),
  updateSource: (sourceInput: Record<string, unknown>) => invoke<void>("update_local_source", { input: sourceInput }),
  rotateSourceKey: (sourceId: string, apiKey: string) => invoke<void>("rotate_local_source_key", { sourceId, apiKey }),
  setSourceEnabled: (sourceId: string, enabled: boolean) => invoke<void>("set_local_source_enabled", { sourceId, enabled }),
  deleteSource: (sourceId: string) => invoke<void>("delete_local_source", { sourceId }),
  checkSourceConnection: (sourceId: string) => invoke<SourceConnectionDiagnostics>("check_local_source_connection", { sourceId }),
  refreshSourceData: (sourceId: string, replaceManual = false) => invoke<SourceCatalogRefresh>("refresh_local_source_data", { sourceId, replaceManual }),
  localSourceStats: (sourceId: string, force = false) => invoke<SourceStats>("get_local_source_stats", { sourceId, force }),

  startImport: (content: string) => invoke<ImportSession>("start_local_account_import", { input: { content } }),
  previewImportFiles: (paths?: string[], filePassword?: string) => invoke<ImportSession | { passwordFile: string } | null>(
    "preview_local_account_import_files", { ...(paths && { paths }), ...(filePassword !== undefined && { filePassword }) }),
  prepareImport: (sessionId: string, probeQuota = false) => invoke<ImportSession>("prepare_local_account_import", { input: { sessionId, probeQuota } }),
  confirmImport: (sessionId: string, selectedItemIds: string[], addToPool = false, useBundleProxies?: boolean) => invoke<ConfirmAccountImportResponse>("confirm_local_account_import", { input: { sessionId, selectedItemIds, discoverModels: false, probeQuota: false, models: [], addToPool, ...(useBundleProxies !== undefined ? { useBundleProxies } : {}) } }),
  onImportProgress: (callback: (event: AccountImportProgress) => void) => listen<AccountImportProgress>("relay-account-import-progress", (event) => callback(event.payload)),
  cancelImport: (sessionId: string) => invoke("cancel_local_account_import", { sessionId }),
  refreshAccountQuota: (accountId: string) => invoke("refresh_local_account_quota", { accountId }),
  refreshAllAccountQuotas: () => invoke<Array<{ accountId: string; status: "succeeded" | "failed" }>>("refresh_all_local_account_quotas"),
  consumeResetCredit: (accountId: string) => invoke<ConsumeResetCreditResponse>("consume_local_reset_credit", { accountId }),
  updateAccount: (accountUpdate: Record<string, unknown>) => invoke<void>("update_local_account", { input: accountUpdate }),
  setAccountEnabled: (accountId: string, enabled: boolean) => invoke<void>("set_local_account_enabled", { accountId, enabled }),
  setAccountQuotaLimit: (input: AccountQuotaLimitUpdate) => invoke<void>("update_local_account_quota_limit", { input }),
  selectAccountRoute: (accountId: string, connectionId: string, attach = false) => invoke<void>("select_local_account_route", { accountId, connectionId, attach }),
  linkAccountQuotaReader: (accountId: string, connectionId: string) => invoke<void>("select_local_account_route", { accountId, connectionId, attach: true, quotaOnly: true }),
  accountRouteCandidates: (accountId: string, clientKind: OAuthClientKind) => invoke<string[]>("local_account_route_candidates", { accountId, clientKind }),
  deleteAccount: (accountId: string) => invoke<void>("delete_local_account", { accountId }),
  deleteAccounts: (accountIds: string[]) => invoke<void>("delete_local_accounts", { accountIds }),
  accountTrash: () => invoke<TrashedAccountSummary[]>("list_local_account_trash"),
  trashAccounts: (accountIds: string[]) => invoke<void>("trash_local_accounts", { accountIds }),
  restoreAccountTrash: (accountIds: string[]) => invoke<void>("restore_local_account_trash", { accountIds }),
  purgeAccountTrash: (accountIds: string[]) => invoke<void>("purge_local_account_trash", { accountIds }),
  setAccountProxy: (accountId: string, proxyUrl: string | null, bypassCommonProxy = false) => invoke<void>("set_local_account_proxy", { input: { accountId, proxyUrl, bypassCommonProxy } }),
  getProxyPool: () => invoke<ProxyPoolSummary>("get_local_proxy_pool"),
  clearCommonProxy: () => invoke<void>("set_local_common_proxy", { input: { proxyUrl: null } }),
  checkStoredProxy: (proxyId: string) => invoke<ProxyCheckResult>("check_local_stored_proxy", { proxyId }),
  testStoredProxySpeed: (proxyId: string, onStarted?: () => void) => invoke<ProxySpeedTestResult>("test_local_stored_proxy_speed", {
    proxyId,
    onStarted: new Channel<null>(onStarted),
  }),
  renameStoredProxy: (proxyId: string, label: string) => invoke<ProxyPoolSummary>("rename_local_stored_proxy", { proxyId, label }),
  importProxyPool: (proxyUrls: string[]) => invoke<ProxyPoolImportResult>("import_local_proxy_pool", { input: { proxyUrls } }),
  exportProxyPool: (proxyIds: string[]) => invoke<boolean>("export_local_proxy_pool", { proxyIds }),
  exportProxyPoolText: (proxyIds: string[]) => invoke<string>("export_local_proxy_pool_text", { proxyIds }),
  deleteStoredProxy: (proxyId: string) => invoke<ProxyPoolSummary>("delete_local_stored_proxy", { proxyId }),
  deleteStoredProxies: (proxyIds: string[]) => invoke<ProxyPoolSummary>("delete_local_stored_proxies", { input: { proxyIds } }),
  assignStoredProxy: (accountId: string, proxyId: string) => invoke<StoredProxyAssignmentResult>("assign_local_stored_proxy", { input: { accountId, proxyId } }),
  setStoredProxyAccounts: (proxyId: string, accountIds: string[]) => invoke<StoredProxyAssignmentResult>("set_local_stored_proxy_accounts", { input: { proxyId, accountIds } }),
  assignAutomaticProxies: (accountIds: string[]) => invoke<StoredProxyAssignmentResult>("assign_free_local_account_proxies", { input: { accountIds } }),
  exportLocalAccounts: (exportInput: AccountExportInput) => invoke<AccountExportResult>("export_local_accounts", { input: exportInput }),
  recoverLocalAccount: (accountId: string) => invoke<void>("recover_local_account", { accountId, confirmExternalOwnerStopped: true }),
  revealLocalAccountIdentity: (accountId: string) => invoke<RevealedAccountIdentity>("reveal_local_account_identity", { accountId }),
  revealLocalAccountLogin: (accountId: string) => invoke<AccountLoginDetails>("reveal_local_account_login", { accountId }),
  updateAccountLogin: (loginUpdate: AccountLoginUpdate) => invoke<AccountLoginDetails>("update_local_account_login", { input: loginUpdate }),
  previewTotpCode: (secret: string) => invoke<AccountTotpPreview>("preview_totp_code", { secret }),

  startOAuth: (openWindow = true, accountId?: string, proxyId?: string, clientKind?: OAuthClientKind, automaticLogin = false, notesAccountId?: string, embedded = false) => invoke<OAuthFlow>("start_codex_oauth", {
    presentation: { embedded, openWindow },
    ...(accountId ? { accountId } : {}),
    ...(proxyId ? { proxyId } : {}),
    ...(clientKind ? { clientKind } : {}),
    ...(automaticLogin ? { automaticLogin: notesAccountId ? { notesAccountId } : true } : {}),
  }),
  resumeOAuth: (loginId: string, embedded = false) => invoke<OAuthFlow>("resume_codex_oauth", { loginId, ...(embedded ? { embedded } : {}) }),
  placeOAuthView: (loginId: string, revision: number, bounds: OAuthViewBounds | null) => invoke<boolean>("update_codex_oauth_view", { loginId, revision, bounds }),
  onOAuthStatus: (callback: (event: OAuthFlowEvent) => void) => listen<OAuthFlowEvent>("relay-oauth-status", (event) => callback(event.payload)),
  completeOAuth: (loginId: string) => invoke<OAuthCompletion>("complete_codex_oauth", { loginId }),
  cancelOAuth: (loginId: string) => invoke("cancel_codex_oauth", { loginId }),

  setPoolMembership: (accountIds: string[], sourceIds: string[], inPool: boolean) => invoke<void>("set_local_pool_membership", { input: { accountIds, sourceIds, inPool } }),
  setModelEnabled: (modelId: string, enabled: boolean) => invoke("set_local_model_enabled", { input: { modelId, enabled } }),
  setModelReasoning: (modelId: string, allowedLevels: string[]) => invoke("set_local_model_reasoning", { input: { modelId, allowedLevels } }),
  setModelServiceTier: (modelId: string, serviceTier: DefaultServiceTier) => invoke("set_local_model_service_tier", { input: { modelId, serviceTier } }),
  setModelContext: (modelId: string, contextPolicy: ModelContextPolicy) => invoke<void>("set_local_model_context", { input: { modelId, contextPolicy } }),
  /** An empty list clears manual positions and restores provider-block order. */
  setModelDisplayOrder: (modelIds: string[]) => invoke("set_local_model_display_order", { input: { modelIds } }),
  exportLocalConfigurationPreset: () => invoke<string | null>("export_local_configuration_preset"),
  previewLocalConfigurationPreset: () => invoke<ConfigurationPresetPreview | null>("preview_local_configuration_preset"),
  applyLocalConfigurationPreset: (preview: ConfigurationPresetPreview) => invoke<ConfigurationPresetApplyResult>("apply_local_configuration_preset", { input: { baseRevision: preview.baseRevision, preset: preview.preset } }),
  updateRouting: (maxRetryCandidates: number, defaultServiceTier: DefaultServiceTier, poolRouting?: PoolRoutingPolicy, expectedPoolRouting?: PoolRoutingPolicy) => invoke<void>("update_local_routing", { input: { maxRetryCandidates, defaultServiceTier, poolRouting, expectedPoolRouting } }),
  editRouting: (poolRoutingEdits: readonly PoolRoutingEdit[], expectedPoolRouting: PoolRoutingPolicy) => invoke<void>("update_local_routing", { input: { poolRoutingEdits, expectedPoolRouting } }),

  startGateway: () => invoke<void>("start_local_gateway"),
  stopGateway: () => invoke<void>("stop_local_gateway"),
  restartGateway: () => invoke<void>("restart_local_gateway"),
  updateGatewayPort: (port: number) => invoke<void>("update_local_gateway_port", { port }),
  revealLocalGatewayApiKey: (network = false) => invoke<string>("reveal_local_gateway_api_key", network ? { network: true } : undefined),
  rotateLocalGatewayApiKey: (network = false) => invoke<string>("rotate_local_gateway_api_key", network ? { network: true } : undefined),
  updateChatgptQuotaReserve: (reserveBasisPoints: number) => invoke<void>("update_chatgpt_interface_quota_reserve", { input: { reserveBasisPoints } }),
  setCodexBackgroundTasks: (enabled: boolean) => invoke<void>("set_local_codex_background_tasks", { input: { enabled } }),
  getCodexMemoryModel: (stage: CodexMemoryStage) => invoke<string | null>("get_local_codex_memory_model", { stage }),
  setCodexMemoryModel: (stage: CodexMemoryStage, model: string | null, expectedModel: string | null) => invoke<string | null>("set_local_codex_memory_model", { input: { stage, model, expectedModel } }),
  setCodexMemoryEnabled: (stage: CodexMemoryStage, enabled: boolean) => invoke<void>("set_local_codex_memory_enabled", { input: { stage, enabled } }),
  setChatgptRetryUntilAvailable: (enabled: boolean) => invoke<void>("set_local_chatgpt_retry_until_available", { input: { enabled } }),
  setBlockDegradedRoutes: (enabled: boolean) => invoke<void>("set_local_block_degraded_routes", { input: { enabled } }),
  setCodexTextModels: (enabled: boolean, expectedEnabled: boolean, riskAccepted: boolean) =>
    invoke<void>("set_local_codex_text_models", { input: { enabled, expectedEnabled, riskAccepted } }),
  setCodexWebsockets: (enabled: boolean) => invoke<void>("set_local_codex_websockets", { input: { enabled } }),

  createAutomation: (automationInput: Record<string, unknown>) => invoke<void>("create_quota_wake_automation", { input: automationInput }),
  updateAutomation: (taskId: string, automationInput: Record<string, unknown>) => invoke<void>("update_quota_wake_automation", { taskId, input: automationInput }),
  setAutomationEnabled: (taskId: string, enabled: boolean) => invoke<void>("set_quota_wake_automation_enabled", { taskId, enabled }),
  deleteAutomation: (taskId: string) => invoke<void>("delete_quota_wake_automation", { taskId }),

  attachCodexGateway: (boundOauthAccountId: string | null = null, disableOauthBinding = false) => invoke<ProfileActivation>("attach_codex_to_local_gateway", { boundOauthAccountId, ...(disableOauthBinding ? { disableOauthBinding: true } : {}) }),
  stopManagedCodex: () => invoke<boolean>("stop_managed_codex_profile"),
  launchManagedCodex: () => invoke("launch_managed_codex_profile"),
  getOpenCodeConfigStatus: () => invoke<OpenCodeConfigStatus>("get_opencode_config_status"),
  createOpenCodeSnapshot: (snapshotName: string) => invoke<boolean>("create_opencode_snapshot", { name: snapshotName }),
  connectOpenCode: () => invoke<{ path: string; modelCount: number; backupCreated: boolean }>("connect_opencode_to_local_gateway"),
  launchOpenCodeSource: (sourceId: string) => invoke<{ path: string; modelCount: number; backupCreated: boolean }>("launch_opencode_source", { sourceId }),
  restartOpenCode: () => invoke<void>("restart_opencode_app"),
  restoreOpenCodeConfig: () => invoke<boolean>("restore_opencode_config"),
  getClaudeDesktopStatus: () => invoke<ClaudeDesktopStatus>("get_claude_desktop_status"),
  createClaudeDesktopSnapshot: (snapshotName: string) => invoke<boolean>("create_claude_desktop_snapshot", { name: snapshotName }),
  connectClaudeDesktop: () => invoke<ClaudeDesktopConnection>("connect_claude_desktop"),
  launchClaudeDesktop: () => invoke<void>("launch_claude_desktop"),
  restoreClaudeDesktop: () => invoke<boolean>("restore_claude_desktop"),
  profileSnapshots: () => invoke<ProfileSnapshotList>("list_codex_profile_snapshots"),
  createProfileSnapshot: (snapshotName: string) => invoke<ProfileSnapshot>("create_codex_profile_snapshot", { name: snapshotName }),
  restoreProfileSnapshot: (snapshotId: string) => invoke<void>("restore_full_codex_profile_snapshot", { snapshotId }),
  deleteProfileSnapshot: (snapshotId: string) => invoke("delete_codex_profile_snapshot", { snapshotId }),
  launchCodexAccount: (accountId: string) => invoke<ProfileActivation>("launch_codex_account", { accountId }),
  launchCodexSource: (sourceId: string) => invoke<ProfileActivation>("launch_codex_source", { sourceId }),
  storageInfo: () => invoke<RelayStorageInfo>("get_relay_storage_info"),
  recordFrontendDiagnostic: (diagnosticInput: {
    source: string;
    message: string;
    operation?: string;
    code?: string;
    stack?: string;
    fatal?: boolean;
  }) => invoke<void>("record_frontend_diagnostic", { input: diagnosticInput }),
  diagnosticSettings: () => invoke<DiagnosticSettings>("get_diagnostic_settings"),
  setDiagnosticDebugMode: (enabled: boolean) => invoke<DiagnosticSettings>("set_diagnostic_debug_mode", { enabled }),
  openFolder: (folder: "data" | "logs" | "error_logs" | "crash_logs" | "operation_logs" | "profile_backups" | "claude_desktop_backups" | "opencode_backups") =>
    invoke("open_relay_folder", { folder }),
  resetLocalData: () => invoke("reset_local_pool_data"),
  exportUsage: (rows: UsageExportRow[]) => invoke<string | null>("export_usage", { rows }),
  exportRequestDiagnostics: (requestId: string) => invoke<string | null>("export_request_diagnostics", { requestId }),

};

export function defaultWakeInput(taskName: string): Omit<WakeTask, "id" | "createdAtMs" | "updatedAtMs" | "trigger"> {
  return {
    name: taskName,
    enabled: true,
    accountSelector: { kind: "all_eligible" },
    windowKinds: ["primary"],
    modelPolicy: { kind: "lightest_supported" },
    executionPolicy: "automatic",
    jitterSeconds: 0,
    maxAttemptsPerCycle: 1,
  };
}
