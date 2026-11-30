import type { ComponentType } from "react";
import { useState } from "react";
import { FolderOpen } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import { Button, EmptyState, PageHeader, Tabs } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { ChatGptRecoveryTab } from "./recovery/ChatGptRecoveryTab";
import { OpenCodeRecoveryTab } from "./recovery/OpenCodeRecoveryTab";
import { ClaudeDesktopRecoveryTab } from "./recovery/ClaudeDesktopRecoveryTab";

type RecoveryTab = "chatgpt" | "claude-desktop" | "opencode";

type RecoveryApplication = {
  id: RecoveryTab;
  labelKey: "profiles.tabs.chatgpt" | "profiles.tabs.claudeDesktop" | "profiles.tabs.opencode";
  Content: ComponentType;
  backupFolder: Parameters<typeof relayCommands.openFolder>[0];
  openFolderOperation: string;
};

// A new integration adds one application adapter and one entry here.
const RECOVERY_APPLICATIONS: readonly [RecoveryApplication, ...RecoveryApplication[]] = [
  { id: "chatgpt", labelKey: "profiles.tabs.chatgpt", Content: ChatGptRecoveryTab, backupFolder: "profile_backups", openFolderOperation: "profile-open-folder" },
  { id: "claude-desktop", labelKey: "profiles.tabs.claudeDesktop", Content: ClaudeDesktopRecoveryTab, backupFolder: "claude_desktop_backups", openFolderOperation: "claude-desktop-open-folder" },
  { id: "opencode", labelKey: "profiles.tabs.opencode", Content: OpenCodeRecoveryTab, backupFolder: "opencode_backups", openFolderOperation: "opencode-open-folder" },
];

export function ProfilesPage() {
  const { t } = useTranslation();
  const { mode, busy, perform } = useRelayState();
  const [activeTab, setActiveTab] = useState<RecoveryTab>("chatgpt");
  const application = RECOVERY_APPLICATIONS.find(({ id }) => id === activeTab) ?? RECOVERY_APPLICATIONS[0];
  const { Content, backupFolder, openFolderOperation } = application;
  const folderAction = mode === "local" ? <Button
    key={application.id}
    variant="secondary"
    icon={<FolderOpen aria-hidden />}
    busy={busy === openFolderOperation}
    onClick={() => perform(openFolderOperation, () => relayCommands.openFolder(backupFolder), "feedback.opened", { skipRefresh: true })}
  >
    {t("profiles.openFolder")}
  </Button> : null;

  return <section className="relay-page relay-workspace-page profile-recovery-page">
    <PageHeader title={t("nav.profiles")} navigation={<Tabs value={activeTab} onChange={(selectedTab) => setActiveTab(selectedTab as RecoveryTab)} label={t("profiles.tabs.label")} items={RECOVERY_APPLICATIONS.map(({ id: recoveryTabId, labelKey }) => ({ id: recoveryTabId, label: t(labelKey) }))} />} actions={folderAction} />
    {mode === "local" ? <Content key={application.id} /> : <EmptyState title={t("profiles.localOnlyTitle")} description={t("profiles.localOnlyDescription")} />}
  </section>;
}
