import { useEffect, useId, useRef, type ReactNode, type Ref } from "react";
import { Upload } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { countInScope, selectionState } from "@shared/collections/collectionHelpers";
import type { useIdSelection } from "@shared/hooks/useIdSelection";
import "./owner-account-import.css";

type Row = { id: string; name: string; detail?: ReactNode; status?: string; selectable: boolean };
type ReviewSelection = Pick<ReturnType<typeof useIdSelection>, "selectedIds" | "replace" | "toggle">;

export function AccountImportFile({ label, chooseRef, dragging, describedBy, onFiles }: {
  label: MessageKey; chooseRef: Ref<HTMLButtonElement>; dragging: boolean;
  describedBy?: string; onFiles: (files: FileList) => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  return <>
    <input ref={input} type="file" accept=".json,.txt,.age,application/json,text/plain" multiple hidden onChange={event => {
      const files = event.currentTarget.files;
      if (files?.length) onFiles(files);
      event.currentTarget.value = "";
    }} />
    <button ref={chooseRef} type="button" data-initial-focus className="relay-button owner-account-import-file"
      data-drag-over={dragging || undefined}
      aria-labelledby={`${id}-choose`} aria-describedby={describedBy ? `${id}-drop ${describedBy}` : `${id}-drop`}
      onClick={() => input.current?.click()}>
      <Upload aria-hidden="true" />
      <span><strong id={`${id}-choose`}>{t(label)}</strong>
        <small id={`${id}-drop`}>{t(dragging ? "connections.importDrop" : "connections.importDropHint")}</small></span>
    </button>
  </>;
}

export function AccountImportActivity({ label }: { label: MessageKey }) {
  const { t } = useLocale();
  const status = useRef<HTMLDivElement>(null);
  useEffect(() => { status.current?.focus({ preventScroll: true }); }, []);
  return <div ref={status} className="owner-account-import-activity" role="status" tabIndex={-1} data-initial-focus>
    {t(label)}
  </div>;
}

export function AccountTransferSelection({ rows, selection }: {
  rows: readonly Row[]; selection: ReviewSelection;
}) {
  const { t } = useLocale();
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const { selectedIds, replace, toggle } = selection;
  const eligible = rows.flatMap(row => row.selectable ? [row.id] : []);
  const { checked, mixed } = selectionState(eligible.length, countInScope(eligible, selectedIds, id => id));
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, []);
  return <>
    <div className="owner-account-import-list-heading">
      <SelectionControl label={t("connections.selectAll")} checked={checked}
        mixed={mixed} disabled={!eligible.length}
        onChange={() => replace(checked ? [] : eligible)} />
      <h3 id={id} ref={heading} tabIndex={-1}>{t("connections.importReviewTitle")}</h3>
    </div>
    <ul className="owner-account-import-list" aria-labelledby={id}>
      {rows.map(row => <li key={row.id}>
        <SelectionControl label={t("connections.select", { name: row.name })}
          checked={row.selectable && selectedIds.has(row.id)} disabled={!row.selectable}
          onChange={() => toggle(row.id)} />
        <div className="owner-account-import-identity"><strong>{row.name}</strong>{row.detail}</div>
        {row.status && <small className="owner-account-import-status">{row.status}</small>}
      </li>)}
    </ul>
  </>;
}

export function AccountImportDropOverlay() {
  const { t } = useLocale();
  return <div className="owner-account-drop" role="status">
    <div><Upload aria-hidden="true" /><strong>{t("connections.importDrop")}</strong></div>
  </div>;
}
