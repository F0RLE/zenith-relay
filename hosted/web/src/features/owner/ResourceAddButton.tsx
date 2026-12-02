import type { ReactNode } from "react";
import { Plus } from "../../components/Icons";

export function ResourceAddButton({ label, onClick, icon = <Plus aria-hidden="true" />, variant = "icon" }: {
  label: string; onClick: () => void; icon?: ReactNode; variant?: "icon" | "primary";
}) {
  const primary = variant === "primary";
  return <button className={`${primary ? "relay-button primary" : "relay-icon-button"} owner-resource-add`}
    type="button" aria-haspopup="dialog" aria-label={label}
    data-relay-tooltip={primary ? undefined : label} onClick={onClick}>{icon}{primary && <span>{label}</span>}</button>;
}
