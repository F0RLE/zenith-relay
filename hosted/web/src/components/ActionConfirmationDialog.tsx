import { useId, type ReactNode } from "react";
import { useLocale } from "../i18n/LocaleProvider";
import { Dialog } from "./Dialog";
import "./action-confirmation-dialog.css";

export function ActionConfirmationDialog({
  title, subject, consequence, confirmLabel, close, confirm, destructive, busy, blocked, focusFallback, children,
}: {
  title: string; subject?: string; consequence: string; confirmLabel: string;
  close: () => void; confirm: () => void; destructive?: boolean; busy?: boolean; blocked?: boolean;
  focusFallback?: () => void; children?: ReactNode;
}) {
  const { t } = useLocale();
  const description = useId();
  return <Dialog title={title} descriptionId={description} className="action-confirmation-dialog"
    onClose={close} dismissible={!busy} {...(focusFallback && { focusFallback })}
    footer={<div className="button-row">
      <button className="button" data-initial-focus type="button" disabled={busy} onClick={close}>
        {t("common.cancel")}
      </button>
      <button className={`button ${destructive ? "danger-primary" : "primary-button"}`} type="button"
        aria-describedby={description} disabled={busy || blocked} onClick={confirm}>{confirmLabel}</button>
    </div>}>
    <div id={description} className="confirmation-copy">
      {subject && <strong>{subject}</strong>}
      <p>{consequence}</p>
    </div>
    {children}
  </Dialog>;
}
