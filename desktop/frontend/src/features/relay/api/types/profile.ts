export type LaunchApplication = "chatgpt" | "claude-desktop" | "opencode";

export type UpstreamProtocolPolicy = "auto" | "responses" | "chat_completions" | "messages" | "gemini";
export type OpenCodeTransport = "auto" | "websocket" | "http";

export interface ApplicationProtocolSetting {
  policy: UpstreamProtocolPolicy;
  available: UpstreamProtocolPolicy[];
  reconnectRequired: boolean;
  opencodeTransport?: OpenCodeTransport;
}

export type LaunchPathSetting = {
  path: string | null;
  detectedPath: string | null;
};

export type ClaudeDesktopStatus = {
  configured: boolean;
  modelCount: number;
  hasRecovery: boolean;
  snapshotName?: string | null;
  snapshotCreatedAtMs?: number | null;
  snapshotHasProfile?: boolean | null;
  running: boolean;
  path: string;
};

export type ClaudeDesktopConnection = {
  modelCount: number;
  backupCreated: boolean;
};

export type OpenCodeConfigStatus = {
  configured: boolean;
  modelCount: number;
  hasBackup: boolean;
  backupCreatedAtMs?: number | null;
  backupName?: string | null;
  path: string;
};

export type ProfileSnapshot = {
  id: string;
  name: string;
  profileDir: string;
  createdAtMs: number;
  configAvailable: boolean;
  authAvailable: boolean;
  connectionKind?: "chatgpt" | "api" | "relay" | "signed_out" | "unknown";
  isOriginal?: boolean;
};

export type ProfileSnapshotList = {
  snapshots: ProfileSnapshot[];
  invalidCount: number;
};

export type ProfileBinding = {
  profileDir: string;
  credentialKind: "oauth_account" | "api_key" | "local_gateway";
  credentialId: string;
  boundOauthAccountId: string | null;
  active: boolean;
};

export type ProfileActivation = {
  binding: ProfileBinding;
};
