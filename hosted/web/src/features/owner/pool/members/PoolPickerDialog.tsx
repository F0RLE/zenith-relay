import type { ReactNode } from "react";
import { PoolPickerTabs, type PoolPickerView } from "@shared/pool/PoolPicker";
import { Dialog } from "@/components/Dialog";
import { ArrowRight, Clock3, Plus } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { ownerConnectionsPath } from "@/features/app/routes";
import "./owner-pool-add-dialog.css";

export function PoolPickerDialog({ onClose, sidebar, children, selection, busy = false }: {
  onClose: () => void; sidebar?: ReactNode;
  children: ReactNode; selection: { count: number; confirm: () => void; disabled: boolean }; busy?: boolean;
}) {
  const { t, locale } = useLocale();
  return <Dialog className="owner-pool-add-dialog" title={t("pool.addMembersTitle")} onClose={onClose} dismissible={!busy}>
    <div className="owner-pool-member-picker">
      {sidebar && <aside className="owner-pool-picker-sidebar">{sidebar}</aside>}
      <div className="owner-pool-picker-content">{children}</div>
    </div>
    <footer className="owner-pool-picker-footer">
      <span className="sr-only" role="status">{t("pool.selectionCount", { count: selection.count.toLocaleString(locale) })}</span>
      <button type="button" className="button" disabled={busy} onClick={onClose}>{t("common.cancel")}</button>
      <button type="button" className="button primary-button" disabled={busy || selection.disabled} onClick={selection.confirm}>{t("connections.addToPool")}</button>
    </footer>
  </Dialog>;
}

type CreateSource = { run: () => void; checking?: boolean; initialFocus: boolean; disabled?: boolean };

export function PoolPickerNavigation({ active, select, selectedCount, create, accountsAvailable, initialFocus = false }: {
  active: PoolPickerView; select: (view: PoolPickerView) => void; selectedCount: number;
  create?: CreateSource | undefined; accountsAvailable: boolean; initialFocus?: boolean;
}) {
  const { t, locale } = useLocale();
  const CreateIcon = create?.checking ? Clock3 : Plus;
  return <>
    <PoolPickerTabs label={t("pool.memberTypes")} active={active} select={select} sourcesOnly={!accountsAvailable}
      initialFocus={initialFocus} selectedCount={selectedCount ? selectedCount.toLocaleString(locale) : null} items={{
        all: t("pool.allConnections"), accounts: t("pool.accountConnections"),
        sources: t("pool.apiSources"), selected: t("pool.selectedMembers"),
      }} />
    {create && <button type="button" className="owner-pool-picker-new" data-initial-focus={create.initialFocus || undefined}
      disabled={create.disabled} aria-haspopup="dialog" onClick={create.run}>
      <CreateIcon aria-hidden="true" /><span>{t(create.checking ? "sourceIntake.check" : "pool.newSource")}</span>
    </button>}
  </>;
}

export function PoolPickerConnectionLinks({ view, accountsAvailable, sourceSaved }: {
  view: Exclude<PoolPickerView, "selected">; accountsAvailable: boolean; sourceSaved?: boolean;
}) {
  const { t } = useLocale();
  return <div className="owner-pool-picker-links">
    {sourceSaved && <span role="status">{t("copy.committed")}</span>}
    {accountsAvailable && view !== "sources" && <a className="button quiet-button" href={`${ownerConnectionsPath}?tab=accounts`}>
      {t("pool.accountConnections")}<ArrowRight aria-hidden="true" />
    </a>}
    {view !== "accounts" && <a className="button quiet-button" href={`${ownerConnectionsPath}?tab=api`}>
      {t("pool.apiSources")}<ArrowRight aria-hidden="true" />
    </a>}
  </div>;
}
