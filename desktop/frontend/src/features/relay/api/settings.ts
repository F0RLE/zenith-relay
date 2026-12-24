import { invoke } from "./commands";
import type { DiagnosticSettings, LaunchApplication, RelayStorageInfo } from "./types";

export const settingsCommands = {
  clientStart: () => invoke<LaunchApplication[]>("get_client_start"),
  setClientStart: (applications: LaunchApplication[], expected: LaunchApplication[]) =>
    invoke<LaunchApplication[]>("set_client_start", { applications, expected }),
  storageInfo: () => invoke<RelayStorageInfo>("get_relay_storage_info"),
  diagnosticSettings: () => invoke<DiagnosticSettings>("get_diagnostic_settings"),
  exportProtection: () => invoke<boolean>("get_export_protection"),
  setExportProtection: (enabled: boolean) => invoke<boolean>("set_export_protection", { enabled }),
  setDiagnosticDebugMode: (enabled: boolean) => invoke<DiagnosticSettings>("set_diagnostic_debug_mode", { enabled }),
  setCodexTextModels: (enabled: boolean, expectedEnabled: boolean, riskAccepted: boolean) =>
    invoke<void>("set_local_codex_text_models", { input: { enabled, expectedEnabled, riskAccepted } }),
  resetLocalData: () => invoke<void>("reset_local_pool_data"),
};
