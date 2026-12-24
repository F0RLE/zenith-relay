import { FileText, KeyRound, Link, Network, UserRound, type IconComponent } from "@shared/ui/Icons";
import { relayCommands } from "@/features/relay/api/commands";
import type { ProfileSnapshot } from "@/features/relay/api/types";

export type Snapshot = {
  id: string;
  name?: string | null | undefined;
  createdAtMs?: number | null | undefined;
  connection: readonly [IconComponent, string];
};

export type RecoveryApplication = {
  id: string;
  label: string;
  folder: Parameters<typeof relayCommands.openFolder>[0];
  scope: string;
  title: string;
  confirmation: string;
  read: () => Promise<{ snapshots: Snapshot[]; invalidCount?: number }>;
  create: (name: string) => Promise<unknown>;
  restore: (id: string) => Promise<unknown>;
  remove?: (id: string) => Promise<unknown>;
};

function connection(snapshot: ProfileSnapshot): Snapshot["connection"] {
  switch (snapshot.connectionKind) {
    case "chatgpt": return [UserRound, "profiles.account"];
    case "api": return [KeyRound, "profiles.api"];
    case "relay": return [Network, "profiles.relay"];
    case "signed_out": return [UserRound, "profiles.signedOut"];
    default: return [FileText, snapshot.authAvailable ? "profiles.snapshotComplete" : "profiles.snapshotPartial"];
  }
}

export const applications: readonly [RecoveryApplication, ...RecoveryApplication[]] = [
  {
    id: "chatgpt", label: "profiles.tabs.chatgpt", folder: "profile_backups",
    scope: "profiles.chatgptScope",
    title: "profiles.snapshotRestoreTitle", confirmation: "profiles.snapshotRestoreConfirm",
    create: relayCommands.createProfileSnapshot,
    restore: relayCommands.restoreProfileSnapshot,
    remove: relayCommands.deleteProfileSnapshot,
    async read() {
      const { snapshots, invalidCount } = await relayCommands.profileSnapshots();
      return { invalidCount, snapshots: snapshots.map((item) => ({ ...item, connection: connection(item) })) };
    },
  },
  {
    id: "claude-desktop", label: "profiles.tabs.claudeDesktop", folder: "claude_desktop_backups",
    scope: "profiles.claudeScope",
    title: "profiles.claudeDesktopRestoreTitle", confirmation: "gateway.claudeDesktopRestoreConfirm",
    create: relayCommands.createClaudeDesktopSnapshot,
    restore: relayCommands.restoreClaudeDesktop,
    async read() {
      const status = await relayCommands.getClaudeDesktopStatus();
      return { snapshots: status.hasRecovery ? [{
        id: "claude", name: status.snapshotName, createdAtMs: status.snapshotCreatedAtMs,
        connection: [UserRound, status.snapshotHasProfile === false ? "profiles.defaultProfile" : "profiles.claudeDesktopSnapshotContents"],
      }] : [] };
    },
  },
  {
    id: "opencode", label: "profiles.tabs.opencode", folder: "opencode_backups",
    scope: "profiles.openCodeScope",
    title: "profiles.openCodeRestoreTitle", confirmation: "profiles.openCodeRestoreConfirm",
    create: relayCommands.createOpenCodeSnapshot,
    restore: relayCommands.restoreOpenCodeConfig,
    async read() {
      const status = await relayCommands.getOpenCodeConfigStatus();
      return { snapshots: status.hasBackup ? [{
        id: "opencode", name: status.backupName, createdAtMs: status.backupCreatedAtMs,
        connection: [Link, "profiles.openCodeSnapshotContents"],
      }] : [] };
    },
  },
];
