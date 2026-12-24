import { useLayoutEffect, type ReactNode } from "react";
import { ChevronRight, Search } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { ContextMenu } from "@/features/relay/components/ContextMenu";
import { focusWithoutTooltip } from "@/features/relay/components/ui/focus";
import "./accountTransfer.css";

export { SelectionCheck, SelectionControl } from "@shared/ui/SelectionCheck";
export { TransferOption } from "@shared/accounts/transfer/AccountTransferOption";

export function TransferMenu({ anchor, label, onClose, children }: {
  anchor: HTMLElement; label: string; onClose: () => void; children: ReactNode;
}) {
  useLayoutEffect(() => {
    anchor.setAttribute("aria-expanded", "true");
    return () => anchor.removeAttribute("aria-expanded");
  }, [anchor]);
  return <ContextMenu position={anchor} label={label} className="account-transfer-menu" onClose={restore => {
    if (restore) focusWithoutTooltip(anchor);
    onClose();
  }}>{children}</ContextMenu>;
}

export function TransferSearch({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  return <label className="transfer-search">
    <Search aria-hidden /><input type="search" aria-label={t("accounts.transferSearch")}
      placeholder={t("accounts.transferSearch")} value={value} onChange={(event) => onChange(event.target.value)} />
  </label>;
}

export function TransferDisclosure({ label, icon, preview, hidden, children }: {
  label: string; icon?: ReactNode; preview?: string; hidden?: boolean; children: ReactNode;
}) {
  return <details className="transfer-disclosure" inert={hidden}>
    <summary>
      {icon}
      {preview ? <span className="transfer-preview"><strong>{label}</strong><small className="transfer-reveal">{preview}</small></span> : <span>{label}</span>}
      <ChevronRight aria-hidden />
    </summary>
    {children}
  </details>;
}
