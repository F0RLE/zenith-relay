import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Camera, CircleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button, Dialog } from "../../../components/Ui";
import { useRelayState } from "../../../state/RelayStateProvider";

type RecoverySurfaceProps = {
  className?: string;
  isEmpty: boolean;
  notice?: ReactNode;
  composer: ReactNode;
  children: ReactNode;
};

export function RecoverySurface({ className = "", isEmpty, notice, composer, children }: RecoverySurfaceProps) {
  return <section className={`profile-recovery${isEmpty ? " is-empty" : ""}${className ? ` ${className}` : ""}`}>
    {notice}
    <div className="profile-recovery-panel">{composer}</div>
    {children}
  </section>;
}

type RecoverySnapshotFormProps = {
  operation: string;
  placeholder: string;
  create: (name: string) => Promise<unknown>;
  onCreated: () => void;
  unavailable?: boolean;
  className?: string;
  buttonLabel?: string;
  successKey?: string;
};

export function RecoverySnapshotForm({
  operation, placeholder, create, onCreated, unavailable, className,
  buttonLabel, successKey = "feedback.snapshotCreated",
}: RecoverySnapshotFormProps) {
  const { t } = useTranslation();
  const { busy, perform } = useRelayState();
  const [name, setName] = useState("");
  const snapshotName = name.trim();
  const creating = busy === operation;
  const disabled = !snapshotName || unavailable || creating;

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (disabled) return;
    if (await perform(operation, () => create(snapshotName), successKey, { backgroundRefresh: true })) {
      setName("");
      onCreated();
    }
  };

  return <form className={`profile-snapshot-create${className ? ` ${className}` : ""}`} onSubmit={(event) => void submit(event)}>
    <label className="relay-field">
      <span>{t("profiles.snapshotName")}</span>
      <input value={name} maxLength={80} onChange={(event) => setName(event.target.value)} placeholder={placeholder} />
    </label>
    <Button type="submit" variant="primary" icon={<Camera aria-hidden />} busy={creating} disabled={disabled}>
      {buttonLabel ?? t("profiles.createSnapshot")}
    </Button>
  </form>;
}

export function RecoveryLoadWarning({ retry }: { retry: () => void }) {
  const { t } = useTranslation();
  return <div className="profile-recovery-warning" role="alert">
    <CircleAlert aria-hidden />
    <span>{t("profiles.loadFailed")}</span>
    <Button variant="secondary" onClick={retry}>{t("common.retry")}</Button>
  </div>;
}

export type RecoverySnapshotRow = {
  id: string;
  name: string;
  detail?: string;
  createdAtMs: number | null | undefined;
  contents: ReactNode;
  actions: ReactNode;
};

export function RecoverySnapshotTable({ rows }: { rows: RecoverySnapshotRow[] }) {
  const { t, i18n } = useTranslation();
  const locale = i18n.language;
  const date = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }), [locale]);
  return (
    <div className="relay-table-wrap profile-snapshot-table-wrap">
      <table className="relay-table profile-snapshot-table">
        <thead>
          <tr>
            <th>{t("common.name")}</th>
            <th>{t("profiles.created")}</th>
            <th>{t("profiles.contents")}</th>
            <th><span className="sr-only">{t("common.actions")}</span></th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.id}>
              <td><strong>{row.name}</strong>{row.detail ? <small>{row.detail}</small> : null}</td>
              <td>{row.createdAtMs == null ? "-" : date.format(row.createdAtMs)}</td>
              <td>{row.contents}</td>
              <td><div className="inline-actions">{row.actions}</div></td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

type RecoveryConfirmationDialogProps = {
  title: string;
  confirmation: ReactNode;
  hint?: ReactNode;
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
};

export function RecoveryConfirmationDialog({ title, confirmation, hint, busy, onCancel, onConfirm }: RecoveryConfirmationDialogProps) {
  const { t } = useTranslation();
  return (
    <Dialog
      title={title}
      onClose={() => { if (!busy) onCancel(); }}
      footer={
        <>
          <Button variant="secondary" disabled={busy} onClick={onCancel}>{t("common.no")}</Button>
          <Button variant="danger" busy={busy} disabled={busy} onClick={onConfirm}>{t("common.yes")}</Button>
        </>
      }
    >
      <p className="confirm-dialog-message">{confirmation}</p>
      {hint ? <p className="confirm-dialog-message">{hint}</p> : null}
    </Dialog>
  );
}
