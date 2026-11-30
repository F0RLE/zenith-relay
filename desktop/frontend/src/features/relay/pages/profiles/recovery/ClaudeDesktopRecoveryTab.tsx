import { useEffect, useState } from "react";
import { RotateCcw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../../api/commands";
import type { ClaudeDesktopStatus } from "../../../api/types";
import { Button, EmptyState, StatusIcon } from "../../../components/Ui";
import { useRelayState } from "../../../state/RelayStateProvider";
import { RecoveryConfirmationDialog, RecoveryLoadWarning, RecoverySnapshotForm, RecoverySnapshotTable, RecoverySurface, type RecoverySnapshotRow } from "./RecoverySurface";

export function ClaudeDesktopRecoveryTab() {
  const { t } = useTranslation();
  const { busy, perform, runtimeRevision } = useRelayState();
  const [status, setStatus] = useState<ClaudeDesktopStatus | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [reload, setReload] = useState(0);
  const [restoreRequested, setRestoreRequested] = useState(false);
  const hasSnapshot = Boolean(status?.hasRecovery);
  useEffect(() => {
    let active = true;
    void relayCommands.getClaudeDesktopStatus().then((value) => {
      if (active) { setStatus(value); setLoadFailed(false); }
    }).catch(() => { if (active) { setStatus(null); setLoadFailed(true); } });
    return () => { active = false; };
  }, [reload, runtimeRevision]);
  const refresh = () => setReload((value) => value + 1);
  const restore = async () => {
    if (await perform("claude-desktop-restore", relayCommands.restoreClaudeDesktop, "feedback.restored", { backgroundRefresh: true })) {
      setRestoreRequested(false);
      refresh();
    }
  };
  const rows: RecoverySnapshotRow[] = hasSnapshot ? [{
    id: "claude-desktop",
    name: status?.snapshotName || t("profiles.snapshotDefaultName"),
    createdAtMs: status?.snapshotCreatedAtMs || undefined,
    contents: <StatusIcon status="ready" label={t("profiles.claudeDesktopSnapshotContents")} />,
    actions: <Button variant="secondary" icon={<RotateCcw aria-hidden />} disabled={Boolean(busy)} busy={busy === "claude-desktop-restore"} onClick={() => setRestoreRequested(true)}>{t("profiles.restoreAction")}</Button>,
  }] : [];
  return <>
    <RecoverySurface
      className="profile-recovery-claude-desktop"
      isEmpty={!hasSnapshot}
      notice={loadFailed ? <RecoveryLoadWarning retry={refresh} /> : null}
      composer={<RecoverySnapshotForm
        operation="claude-desktop-snapshot-create"
        placeholder={t("profiles.claudeDesktopSnapshotPlaceholder")}
        create={relayCommands.createClaudeDesktopSnapshot}
        onCreated={refresh}
        unavailable={Boolean(busy) || !status || hasSnapshot}
      />}
    >
      {rows.length ? <RecoverySnapshotTable rows={rows} /> : status ? <EmptyState title={t("profiles.noSnapshots")} /> : null}
    </RecoverySurface>
    {restoreRequested ? <RecoveryConfirmationDialog
      title={t("profiles.claudeDesktopRestoreTitle")}
      confirmation={t("gateway.claudeDesktopRestoreConfirm")}
      busy={busy === "claude-desktop-restore"}
      onCancel={() => setRestoreRequested(false)}
      onConfirm={() => void restore()}
    /> : null}
  </>;
}
