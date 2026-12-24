import type { ComponentProps } from "react";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { RotateCcw, Trash } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { ConnectionCommandButton, ConnectionControls, ConnectionRefreshButton, type ConnectionRefresh } from "./ConnectionControls";
import { ResourceCardHeading } from "./ResourceCardControls";
import "./connection-trash.css";

export function ConnectionTrashToolbar({ selection, refresh, blocked, restore, remove, reviewRestore, ...search }: Pick<
  ComponentProps<typeof ConnectionControls>, "query" | "onQuery" | "searchRef" | "paged"
> & {
  selection: NonNullable<ComponentProps<typeof ConnectionControls>["selection"]>;
  refresh?: ConnectionRefresh;
  blocked?: boolean;
  reviewRestore?: boolean;
  restore: () => void;
  remove: () => void;
}) {
  return <ConnectionControls {...search} label="connections.trash" tools={<ConnectionRefreshButton refresh={refresh} />}
    selection={{ ...selection, actions: <>
      <ConnectionCommandButton label="connections.restore" icon={<RotateCcw aria-hidden />} disabled={!!blocked}
        dialog={!!reviewRestore} onClick={restore} />
      <ConnectionCommandButton label="sourceServing.remove" icon={<Trash aria-hidden />} disabled={!!blocked}
        danger dialog onClick={remove} />
    </> }} />;
}

export function ConnectionTrashCard({ id, name, api, trashedAtMs, draining, selected, toggleSelection,
  blocked, reviewRestore, restore, remove }: {
  id: string; name: string; api: boolean; trashedAtMs?: number | undefined; draining?: boolean | undefined;
  selected?: boolean; toggleSelection: () => void; blocked?: boolean; reviewRestore?: boolean;
  restore: () => void; remove: () => void;
}) {
  const { t, locale } = useLocale();
  const date = trashedAtMs === undefined ? undefined : new Date(trashedAtMs);
  const status = t("connections.inTrash");
  const restoreLabel = t(reviewRestore ? "connections.restoreOutsidePool" : "connections.restore");
  const removeLabel = t("sourceServing.remove");
  return <article className="owner-resource-card owner-trash-card" aria-label={name} data-source-id={id}
    data-kind={api ? "api" : "account"} data-status="disabled" data-selected={selected || undefined}>
    <ResourceCardHeading name={name} api={api} tone="disabled" status={status} actions={
      <SelectionControl label={t("connections.select", { name })} checked={!!selected} disabled={!!blocked} onChange={toggleSelection} />
    }
      meta={<small className="owner-trash-meta">
        {date ? <time dateTime={date.toISOString()}>{t("connections.trashedAt", { date: date.toLocaleString(locale) })}</time> : status}
        {draining && <span role="status">{t("sourceServing.draining")}</span>}
      </small>} />
    <footer className="owner-resource-footer relay-card-action-strip">
      <button className="relay-icon-button" type="button" aria-label={restoreLabel} data-relay-tooltip={restoreLabel}
        aria-haspopup={reviewRestore ? "dialog" : undefined} aria-disabled={blocked || undefined}
        onClick={() => { if (!blocked) restore(); }}><RotateCcw aria-hidden="true" /></button>
      <button className="relay-icon-button danger-button" type="button" aria-label={removeLabel} data-relay-tooltip={removeLabel}
        aria-haspopup="dialog" aria-disabled={blocked || undefined}
        onClick={() => { if (!blocked) remove(); }}><Trash aria-hidden="true" /></button>
    </footer>
  </article>;
}

export function ConnectionTrashPurgeDialog({ subject, busy = false, error, close, confirm, focusFallback }: {
  subject: string; busy?: boolean; error?: string | undefined;
  close: () => void; confirm: () => void; focusFallback: () => void;
}) {
  const { t } = useLocale();
  return <ActionConfirmationDialog title={t("sourceServing.remove")} subject={subject} consequence={t("connections.purgeEffect")}
    confirmLabel={t("sourceServing.confirmRemove")} destructive busy={busy} close={close} confirm={confirm} focusFallback={focusFallback}>
    {error && <FailureNotice message={error} />}
  </ActionConfirmationDialog>;
}
