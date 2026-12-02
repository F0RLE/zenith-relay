import { useCallback, useEffect, useState } from "react";
import { RotateCcw, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../../api/commands";
import type { ProfileSnapshot } from "../../../api/types";
import { Button, EmptyState, IconButton, StatusIcon } from "../../../components/Ui";
import { useRelayState } from "../../../state/RelayStateProvider";
import { RecoveryConfirmationDialog, RecoveryLoadWarning, RecoverySnapshotForm, RecoverySnapshotTable, RecoverySurface, type RecoverySnapshotRow } from "./RecoverySurface";

export function ChatGptRecoveryTab() {
  const { t } = useTranslation();
  const { busy, perform } = useRelayState();
  const [snapshots, setSnapshots] = useState<ProfileSnapshot[]>([]);
  const [restoreTarget, setRestoreTarget] = useState<ProfileSnapshot | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<ProfileSnapshot | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);

  const loadSnapshots = useCallback(() => {
    setLoadFailed(false);
    void relayCommands.profileSnapshots().then((snapshotResult) => {
      setSnapshots(snapshotResult.snapshots);
      setLoadFailed(snapshotResult.invalidCount > 0);
    }).catch(() => {
      setSnapshots([]);
      setLoadFailed(true);
    });
  }, []);

  useEffect(loadSnapshots, [loadSnapshots]);

  const restoreSnapshot = async () => {
    const snapshot = restoreTarget;
    if (snapshot && await perform("profile-snapshot-restore", () => relayCommands.restoreProfileSnapshot(snapshot.id), "feedback.snapshotRestored", { backgroundRefresh: true })) {
      setRestoreTarget(null);
      loadSnapshots();
    }
  };

  const deleteSnapshot = async () => {
    const snapshot = deleteTarget;
    if (snapshot && await perform("profile-snapshot-delete", () => relayCommands.deleteProfileSnapshot(snapshot.id), "feedback.deleted", { backgroundRefresh: true })) {
      setDeleteTarget(null);
      loadSnapshots();
    }
  };

  const displayPath = (profilePath: string) => profilePath.startsWith("\\\\?\\") ? profilePath.slice(4) : profilePath;
  const rows: RecoverySnapshotRow[] = snapshots.map((snapshot) => ({
    id: snapshot.id,
    name: snapshot.name,
    detail: displayPath(snapshot.profileDir),
    createdAtMs: snapshot.createdAtMs,
    contents: (
      <StatusIcon
        status={snapshot.configAvailable && snapshot.authAvailable ? "ready" : "info"}
        label={snapshot.configAvailable && snapshot.authAvailable ? t("profiles.snapshotComplete") : t("profiles.snapshotPartial")}
      />
    ),
    actions: (
      <>
        <Button
          variant="secondary"
          icon={<RotateCcw aria-hidden />}
          aria-label={t("profiles.restoreSnapshot", { name: snapshot.name })}
          onClick={() => setRestoreTarget(snapshot)}
        >
          {t("profiles.restoreAction")}
        </Button>
        <IconButton
          className="danger"
          label={t("profiles.deleteSnapshot", { name: snapshot.name })}
          icon={<Trash2 aria-hidden />}
          onClick={() => setDeleteTarget(snapshot)}
        />
      </>
    ),
  }));

  const notice = loadFailed ? <RecoveryLoadWarning retry={loadSnapshots} /> : null;
  return <><RecoverySurface isEmpty={!snapshots.length} notice={notice} composer={
    <RecoverySnapshotForm
      operation="profile-snapshot-create"
      placeholder={t("profiles.snapshotNamePlaceholder")}
      create={relayCommands.createProfileSnapshot}
      onCreated={loadSnapshots}
    />
  }>
    {rows.length ? <RecoverySnapshotTable rows={rows} /> : loadFailed ? null : <EmptyState title={t("profiles.noSnapshots")} />}
  </RecoverySurface>
  {restoreTarget ? (
    <RecoveryConfirmationDialog
      title={t("profiles.snapshotRestoreTitle")}
      confirmation={t("profiles.snapshotRestoreConfirm", { name: restoreTarget.name })}
      hint={t("profiles.snapshotFullRestoreHint")}
      busy={busy === "profile-snapshot-restore"}
      onCancel={() => setRestoreTarget(null)}
      onConfirm={() => void restoreSnapshot()}
    />
  ) : null}
  {deleteTarget ? (
    <RecoveryConfirmationDialog
      title={t("profiles.snapshotDeleteTitle")}
      confirmation={t("profiles.snapshotDeleteConfirm", { name: deleteTarget.name })}
      busy={busy === "profile-snapshot-delete"}
      onCancel={() => setDeleteTarget(null)}
      onConfirm={() => void deleteSnapshot()}
    />
  ) : null}</>;
}
