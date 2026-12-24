import type { ComponentProps, ReactNode } from "react";
import { ConnectionCardHeading } from "@shared/connections/ConnectionCardHeading";
import type { ConnectionStatusTone } from "@shared/connections/connectionStatus";
import { Cloud, ListMinus, ListPlus, Pencil, UserRound } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";

export function AccountRouteMenu(props: Pick<ComponentProps<typeof OptionMenu>, "value" | "options" | "onChange" | "disabled">) {
  const { t } = useLocale();
  return <OptionMenu {...props} label={t("connections.authFilter")} triggerClassName="owner-account-route-trigger" />;
}

export function ResourceCardHeading({ name, heading, titleControl, api = false, icon, tone, status, statusActionLabel, onStatus, meta, actions }: {
  name: string; api?: boolean; icon?: ReactNode; tone: ConnectionStatusTone | "idle"; status?: string | undefined; meta?: ReactNode; actions: ReactNode;
  heading?: ReactNode;
  titleControl?: ReactNode;
  statusActionLabel?: string | undefined;
  onStatus?: (() => void) | undefined;
}) {
  const symbol = icon ?? (api ? <Cloud aria-hidden="true" /> : <UserRound aria-hidden="true" />);
  return <ConnectionCardHeading
    classes={{ header: "owner-resource-card-heading", identity: "owner-resource-identity", actions: "owner-resource-header-actions" }}
    icon={onStatus ? <button type="button" className="owner-resource-icon connection-card-indicator" data-status={tone} aria-haspopup="dialog"
      aria-label={statusActionLabel ?? status} data-relay-tooltip={status} onClick={onStatus}>{symbol}</button>
      : <span className="owner-resource-icon connection-card-indicator" data-status={tone} aria-hidden={status ? undefined : true} data-relay-tooltip={status}
        role={status ? "img" : undefined} aria-label={status} tabIndex={status ? 0 : undefined}>{symbol}</span>}
    title={titleControl ? <h2>{titleControl}</h2> : <h2 data-relay-tooltip={name} data-relay-tooltip-press={heading ? "" : undefined}
      aria-label={heading ? name : undefined} tabIndex={0}>{heading ?? name}</h2>}
    details={meta != null && <div className="owner-resource-meta">{meta}</div>}
    actions={actions} />;
}

export function AccountMembershipButton({ inPool, disabled = false, description, dialog, onClick }: {
  inPool: boolean; disabled?: boolean; description?: string | undefined; dialog?: boolean; onClick: (trigger: HTMLButtonElement) => void;
}) {
  const { t } = useLocale();
  const label = t(inPool ? "connections.removeFromPool" : "connections.addToPool");
  return <button className="relay-icon-button owner-membership-action" type="button" aria-label={label}
    data-relay-tooltip={description ? `${label} · ${description}` : label} aria-description={description}
    aria-pressed={inPool} aria-disabled={disabled || undefined} aria-haspopup={dialog ? "dialog" : undefined}
    onClick={event => { if (!disabled) onClick(event.currentTarget); }}>
    {inPool ? <ListMinus aria-hidden="true" /> : <ListPlus aria-hidden="true" />}
  </button>;
}

export function PoolMemberEditButton({ name, onClick }: { name: string; onClick?: (() => void) | undefined }) {
  const { t } = useLocale();
  return <button className="relay-icon-button" type="button" aria-label={t("pool.editMemberNamed", { name })}
    data-relay-tooltip={t("common.edit")} aria-haspopup="dialog" disabled={!onClick} onClick={onClick}>
    <Pencil aria-hidden="true" />
  </button>;
}
