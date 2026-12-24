import type { ReactNode, Ref } from "react";
import { Plus } from "@/components/Icons";

export function ResourceAddButton({ label, onClick, icon = <Plus aria-hidden="true" />, variant = "icon", disabled, initialFocus, ref }: {
  label: string; onClick?: (() => void) | undefined; icon?: ReactNode; variant?: "icon" | "primary" | "secondary"; disabled?: boolean | undefined;
  initialFocus?: boolean; ref?: Ref<HTMLButtonElement>;
}) {
  const iconOnly = variant === "icon";
  const unavailable = disabled || !onClick;
  return <button ref={ref} className={`${iconOnly ? "relay-icon-button" : variant === "primary" ? "relay-button primary" : "relay-button"} owner-resource-add`}
    type="button" aria-haspopup={unavailable ? undefined : "dialog"} aria-label={label} disabled={unavailable}
    data-initial-focus={initialFocus || undefined} data-relay-tooltip={iconOnly ? label : undefined}
    onClick={onClick}>{icon}{!iconOnly && <span>{label}</span>}</button>;
}
