import { useCallback, useEffect, useState } from "react";
import { RotateCcw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../../api/commands";
import type { OpenCodeConfigStatus } from "../../../api/types";
import { Button, EmptyState, StatusIcon } from "../../../components/Ui";
import { useRelayState } from "../../../state/RelayStateProvider";
import { RecoveryConfirmationDialog, RecoverySnapshotForm, RecoverySnapshotTable, RecoverySurface, type RecoverySnapshotRow } from "./RecoverySurface";

export function OpenCodeRecoveryTab() {
  const { t } = useTranslation();
  const { busy, perform } = useRelayState();
  const [status, setStatus] = useState<OpenCodeConfigStatus | null>(null);
  const [restoreRequested, setRestoreRequested] = useState(false);
  const refreshStatus = useCallback(() => {
    void relayCommands.getOpenCodeConfigStatus().then(setStatus).catch(() => setStatus(null));
  }, []);
  useEffect(refreshStatus, [refreshStatus]);

  const hasSnapshot = Boolean(status?.hasBackup);
  const restore = async () => {
    if (await perform("opencode-restore", relayCommands.restoreOpenCodeConfig, "feedback.restored", { backgroundRefresh: true })) {
      setRestoreRequested(false);
      refreshStatus();
    }
  };
  const rows: RecoverySnapshotRow[] = hasSnapshot ? [{
    id: "opencode",
    name: status?.backupName || t("profiles.openCodeSnapshotName"),
    createdAtMs: status?.backupCreatedAtMs || undefined,
    contents: <StatusIcon status="ready" label={t("profiles.openCodeSnapshotContents")} />,
    actions: (
      <Button
        variant="secondary"
        icon={<RotateCcw aria-hidden />}
        aria-label={t("profiles.openCodeRestore")}
        onClick={() => setRestoreRequested(true)}
      >
        {t("profiles.restoreAction")}
      </Button>
    ),
  }] : [];

  return <><RecoverySurface className="profile-recovery-opencode" isEmpty={!hasSnapshot} composer={
    <RecoverySnapshotForm
      operation="opencode-snapshot-create"
      className="opencode-snapshot-create"
      placeholder={t("profiles.openCodeSnapshotPlaceholder")}
      create={relayCommands.createOpenCodeSnapshot}
      onCreated={refreshStatus}
      unavailable={hasSnapshot}
      buttonLabel={t("profiles.openCodeCreateSnapshot")}
      successKey="feedback.openCodeSnapshotCreated"
    />
  }>
    {rows.length ? <RecoverySnapshotTable rows={rows} /> : <EmptyState title={t("profiles.openCodeNoSnapshot")} />}
  </RecoverySurface>
  {restoreRequested ? (
    <RecoveryConfirmationDialog
      title={t("profiles.openCodeRestoreTitle")}
      confirmation={t("profiles.openCodeRestoreConfirm")}
      hint={t("profiles.openCodeRestoreHint")}
      busy={busy === "opencode-restore"}
      onCancel={() => setRestoreRequested(false)}
      onConfirm={() => void restore()}
    />
  ) : null}</>;
}
