import { useId, useSyncExternalStore, type ReactNode } from "react";
import { observeSourceSheetLayout, sourceSheetOrientation } from "@shared/sources/sourceSheetLayout";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { MemberEditorTabs } from "../pool/members/MemberModelControls";
import "./owner-source-editor.css";

export function SourceEditorSheet<T extends string>({ name, title, active, tabs, select, busy = false, children, footer, onClose }: {
  name: string; active: T; tabs: readonly { id: T; label: string; icon: ReactNode; hint?: string }[];
  title?: string; select: (tab: T) => void; busy?: boolean; children: ReactNode; footer?: ReactNode; onClose: () => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const orientation = useSyncExternalStore(observeSourceSheetLayout, sourceSheetOrientation);
  const heading = title ?? t("source.editTitle");
  return <Dialog className={`source-sheet owner-member-dialog${active === "prices" ? " owner-price-dialog" : ""}`} title={heading}
    {...(title ? { subtitle: name } : { subject: name })} onClose={onClose} dismissible={!busy}>
    <div className="source-sheet-workspace">
      <MemberEditorTabs id={id} label={heading} tabs={tabs} active={active} select={select} disabled={busy} orientation={orientation} />
      <div className="source-sheet-panel" role="tabpanel" id={`${id}-panel`} aria-labelledby={`${id}-${active}`} tabIndex={0}>
        {children}
      </div>
    </div>
    {footer}
  </Dialog>;
}
