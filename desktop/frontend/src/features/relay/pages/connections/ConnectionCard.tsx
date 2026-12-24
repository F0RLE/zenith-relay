import type { HTMLAttributes, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ConnectionCardHeading } from "@shared/connections/ConnectionCardHeading";
import { ConnectionCardFrame } from "@shared/connections/ConnectionCardFrame";
import { SelectionControl } from "@shared/ui/SelectionCheck";

type ConnectionCardProps = HTMLAttributes<HTMLElement> & {
  label: string;
  heading?: ReactNode;
  icon: ReactNode;
  details: ReactNode;
  menu?: ReactNode;
  actions: ReactNode;
  selected: boolean;
  selectionDisabled?: boolean;
  onToggleSelected: () => void;
  identityVisible?: boolean;
};

export function ConnectionCard({
  label, heading, icon, details, menu, actions, selected, selectionDisabled = false, onToggleSelected,
  identityVisible, children, className = "", ...articleProps
}: ConnectionCardProps) {
  const { t } = useTranslation();
  return <ConnectionCardFrame {...articleProps} className={`account-card${selected ? " selected" : ""} ${className}`.trim()} role="listitem"
    footerClass="account-card-footer" actionsClass="account-card-actions" actions={actions}
    heading={<ConnectionCardHeading classes={{ header: "account-card-main", identity: "account-identity" }}
      icon={icon} title={<strong className={identityVisible ? "revealed" : undefined} data-relay-tooltip={label}
        tabIndex={heading ? 0 : undefined}>{heading ?? label}</strong>}
      details={details} actions={<>
        {menu}
        <SelectionControl
          label={t("accounts.select", { name: label })}
          tooltip={t(selected ? "accounts.deselect" : "accounts.select", { name: label })}
          checked={selected}
          disabled={selectionDisabled}
          onChange={onToggleSelected}
        />
      </>} />}>
    {children}
  </ConnectionCardFrame>;
}
