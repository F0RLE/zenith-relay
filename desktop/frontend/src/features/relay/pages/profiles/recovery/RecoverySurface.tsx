import { useEffect, useMemo, useState } from "react";
import { History, Plus, RotateCcw, Trash } from "@shared/ui/Icons";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useTranslation } from "react-i18next";
import { Button, Dialog, IconButton } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import type { RecoveryApplication, Snapshot } from "./applications";

type Selection = { snapshot: Snapshot; deleting: boolean };

export function RecoverySurface({ app }: { app: RecoveryApplication }) {
  const { t, i18n } = useTranslation();
  const { busy, perform, runtimeRevision } = useRelayState();
  const [name, setName] = useState("");
  const [snapshots, setSnapshots] = useState<Snapshot[]>();
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const [selection, select] = useState<Selection | null>(null);
  const date = useMemo(() => new Intl.DateTimeFormat(i18n.language, { dateStyle: "medium", timeStyle: "short" }), [i18n.language]);
  const singleUse = !app.remove;
  const empty = snapshots?.length === 0 && !failed;
  const refresh = () => setRevision((value) => value + 1);
  // Only the single-use slots can change on a background attachment.
  const slotRevision = singleUse ? runtimeRevision : 0;
  useEffect(() => {
    let active = true;
    void app.read().then(({ snapshots: list, invalidCount }) => {
      if (!active) return;
      setSnapshots(list);
      setFailed(Boolean(invalidCount));
      select((current) => current && list.some((item) =>
        item.id === current.snapshot.id && item.createdAtMs === current.snapshot.createdAtMs && item.name === current.snapshot.name
      ) ? current : null);
    }).catch(() => {
      if (!active) return;
      select(null);
      setSnapshots(undefined);
      setFailed(true);
    });
    return () => { active = false; };
  }, [app, revision, slotRevision]);

  const operation = `${app.id}-snapshot-${selection ? selection.deleting ? "delete" : "restore" : "create"}`;
  const pending = busy === operation;
  const save = async () => {
    const action = selection?.deleting ? app.remove : selection ? app.restore : app.create;
    if (!action || busy || (!selection && !name.trim())) return;
    const success = selection?.deleting ? "feedback.deleted" : selection ? "feedback.snapshotRestored" : "feedback.snapshotCreated";
    const ok = await perform(operation, async () => {
      if (await action(selection?.snapshot.id ?? name.trim()) === false) {
        select(null);
        refresh();
        throw new Error(t("profiles.snapshotChanged"));
      }
    }, success, { backgroundRefresh: true });
    if (ok) {
      if (!selection) setName("");
      select(null);
      refresh();
    }
  };
  const close = () => { if (!pending) select(null); };

  return <section className={`profile-recovery profile-recovery-${app.id}${empty ? " is-empty" : ""}`} aria-busy={!snapshots && !failed}>
    {failed ? <FailureNotice warning={!!snapshots} message={t(snapshots ? "profiles.partialRead" : "profiles.loadFailed")}>
      <Button variant="secondary" onClick={refresh}>{t("common.retry")}</Button>
    </FailureNotice> : null}
    {snapshots && (empty || !singleUse) ? <div className="profile-recovery-panel">
      <div className="profile-recovery-intro">
        {empty ? <History aria-hidden /> : null}
        <div>
          <h2>{t(empty ? "profiles.noSnapshots" : "profiles.currentConnection")}</h2>
          <p>{t(app.scope)}</p>
        </div>
      </div>
      <form className="profile-snapshot-create" onSubmit={(event) => { event.preventDefault(); if (!selection) void save(); }}>
        <label className="relay-field">
          <span className="sr-only">{t("profiles.snapshotName")}</span>
          <input value={name} maxLength={80} disabled={pending} onChange={(event) => setName(event.target.value)} placeholder={t("profiles.snapshotName")} />
        </label>
        <Button type="submit" variant="primary" icon={<Plus aria-hidden />} busy={pending && !selection} disabled={!name.trim() || Boolean(busy)}>
          {t("profiles.createSnapshot")}
        </Button>
      </form>
    </div> : null}
    {snapshots?.length ? <div className="profile-snapshot-list">
      <h2>{t(singleUse ? "profiles.savedSnapshot" : "profiles.savedSnapshots")}</h2>
      <table className="profile-snapshot-table">
        <thead className="sr-only">
          <tr><th>{t("common.name")}</th><th>{t("profiles.contents")}</th><th>{t("common.actions")}</th></tr>
        </thead>
        <tbody>
          {snapshots.map((snapshot) => {
            const [Icon, label] = snapshot.connection;
            const name = snapshot.name || t("profiles.snapshotDefaultName");
            return <tr key={snapshot.id}>
              <th scope="row">
                <strong dir="auto">{name}</strong>
                {snapshot.createdAtMs != null ? <time>{date.format(snapshot.createdAtMs)}</time> : null}
              </th>
              <td className="profile-snapshot-connection"><Icon aria-hidden />{t(label)}</td>
              <td><div className="inline-actions">
                <Button variant="secondary" icon={<RotateCcw aria-hidden />} disabled={Boolean(busy)}
                  aria-label={singleUse ? t(app.id === "opencode" ? "profiles.openCodeRestore" : "profiles.restoreAction") : t("profiles.restoreSnapshot", { name })}
                  onClick={() => select({ snapshot, deleting: false })}>{t("profiles.restoreAction")}</Button>
                {app.remove ? <IconButton className="danger" label={t("profiles.deleteSnapshot", { name })} disabled={Boolean(busy)}
                  icon={<Trash />} onClick={() => select({ snapshot, deleting: true })} /> : null}
              </div></td>
            </tr>;
          })}
        </tbody>
      </table>
      {singleUse ? <p>{t("profiles.singleUse")}</p> : null}
    </div> : null}
    {selection ? <Dialog
      title={t(selection.deleting ? "profiles.snapshotDeleteTitle" : app.title)}
      onClose={close}
      footer={<>
        <Button variant="secondary" disabled={pending} onClick={close}>{t("common.no")}</Button>
        <Button variant="danger" disabled={pending} busy={pending} onClick={() => void save()}>{t("common.yes")}</Button>
      </>}
    >
      <p className="confirm-dialog-message">{t(selection.deleting ? "profiles.snapshotDeleteConfirm" : app.confirmation, {
        name: selection.snapshot.name, connection: t(selection.snapshot.connection[1]),
      })}</p>
      {!selection.deleting ? <p className="confirm-dialog-message">{t(singleUse ? "profiles.singleUse" : "profiles.snapshotFullRestoreHint")}</p> : null}
    </Dialog> : null}
  </section>;
}
