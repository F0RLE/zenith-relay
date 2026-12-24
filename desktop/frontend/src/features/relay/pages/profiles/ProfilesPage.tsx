import { useState } from "react";
import { FolderOpen } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import { Button, EmptyState, PageHeader, Tabs } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { applications } from "./recovery/applications";
import { RecoverySurface } from "./recovery/RecoverySurface";

export function ProfilesPage() {
  const { t } = useTranslation();
  const { mode, busy, perform } = useRelayState();
  const [activeTab, setActiveTab] = useState(applications[0].id);
  const application = applications.find(({ id }) => id === activeTab) ?? applications[0];
  const openFolderOperation = `${application.id}-open-folder`;
  const folderAction = mode === "local" ? <Button
    key={application.id}
    variant="secondary"
    icon={<FolderOpen aria-hidden />}
    busy={busy === openFolderOperation}
    onClick={() => perform(openFolderOperation, () => relayCommands.openFolder(application.folder), "feedback.opened", { skipRefresh: true })}
  >
    {t("profiles.openFolder")}
  </Button> : null;

  return <section className="relay-page relay-workspace-page profile-recovery-page">
    <PageHeader title={t("nav.profiles")} controls={<Tabs value={activeTab} onChange={setActiveTab} label={t("profiles.tabs.label")} items={applications.map(({ id, label }) => ({ id, label: t(label) }))} />} actions={folderAction} />
    {mode === "local" ? <RecoverySurface key={application.id} app={application} /> : <EmptyState title={t("profiles.localOnlyTitle")} description={t("profiles.localOnlyDescription")} />}
  </section>;
}
