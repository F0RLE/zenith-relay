import { useId } from "react";
import type { ReactNode } from "react";
import { Cloud, FileText, ListMinus, ListPlus, LogIn, Pencil, RefreshCw, UserRound } from "../../components/Icons";
import { ResourceMenu } from "../../components/ResourceMenu";
import type { CustomerModel } from "../models/model";
import type { ConnectionAction, OwnerConnection } from "./model";
import { OwnerAccountBody } from "./OwnerAccountBody";
import { OwnerSourceBody } from "./OwnerSourceBody";
import { sourceEndpoint } from "./sourcePresentation";
import { ResourceSelection } from "./ResourceSelection";
import { OptionMenu } from "../../components/OptionMenu";
import { isPreviewSignInMethod, previewMethodForRoute, previewSignInMethods } from "./previewAccounts";
import { previewQuotaControls } from "./previewQuotaLimits";
import { useLocale } from "../../i18n/LocaleProvider";
import { ownerConnectionHealth } from "./connectionHealth";

export function ResourceCardHeading({ name, api = false, icon, status, meta, actions }: {
  name: string; api?: boolean; icon?: ReactNode; status: string; meta?: ReactNode; actions: ReactNode;
}) {
  return <header className="owner-resource-card-heading">
    <span className="owner-resource-icon" data-relay-tooltip={status} role="img" aria-label={status} tabIndex={0}>{icon ?? (api ? <Cloud aria-hidden="true" /> : <UserRound aria-hidden="true" />)}</span>
    <div className="owner-resource-identity">
      <h2 data-relay-tooltip={name} tabIndex={0}>{name}</h2>{meta != null && <div className="owner-resource-meta">{meta}</div>}
    </div>
    <div className="owner-resource-header-actions">{actions}</div>
  </header>;
}

export function OwnerResourceCard({ connection, selected, onSelect, change, nowMs, active, onEditSource, onEditMember, onEditNotes, onSignInAgain, currentRequests, position, totalMembers, allowReorder = true, valuesVisible = true }: {
  connection: OwnerConnection; models: CustomerModel[]; selected: boolean; onSelect: () => void;
  change: (action: ConnectionAction) => void; nowMs: number; active: boolean;
  position?: number; totalMembers?: number; allowReorder?: boolean; valuesVisible?: boolean;
  onEditSource?: () => void;
  onEditMember?: () => void;
  onEditNotes?: (() => void) | undefined;
  onSignInAgain?: (() => void) | undefined;
  currentRequests?: number;
}) {
  const { t } = useLocale();
  const activityId = useId();
  const api = connection.kind === "api";
  const endpoint = sourceEndpoint(connection.source?.baseUrl);
  const route = connection.account?.route;
  const previewMethods = connection.previewMethods;
  const health = ownerConnectionHealth(connection);
  const membershipLabel = t(connection.inPool ? "connections.removeFromPool" : "connections.addToPool");
  const actions = [
    ...(!api && onEditNotes ? [{ label: t("connections.notes"), icon: <FileText />, run: onEditNotes }] : []),
    ...(!api && onSignInAgain ? [{ label: t("connections.signInAgain"), icon: <LogIn />, run: onSignInAgain }] : []),
    { label: t(connection.paused ? "connections.resume" : "connections.pause"), run: () => change({ type: "pause", id: connection.id }) },
    ...(position == null || !allowReorder ? [] : [
      { label: t("connections.moveUp", { name: connection.name }), disabled: position === 0, run: () => change({ type: "move", id: connection.id, direction: -1 }) },
      { label: t("connections.moveDown", { name: connection.name }), disabled: position === (totalMembers ?? 0) - 1, run: () => change({ type: "move", id: connection.id, direction: 1 }) },
    ]),
    ...(position == null ? [{ label: t("connections.moveToTrash"), danger: true, run: () => change({ type: "trash", id: connection.id, atMs: Date.now() }) }] : []),
  ];
  return <article className="owner-resource-card" aria-label={connection.name} aria-describedby={currentRequests ? activityId : undefined} data-kind={connection.kind} data-selected={selected || undefined} data-status={health.tone} data-in-pool={connection.inPool} data-current={currentRequests !== undefined ? currentRequests > 0 : undefined} data-active-requests={currentRequests}>
    {!!currentRequests && <span className="sr-only" id={activityId}>{t("pool.activity.requestsUnknown", { count: currentRequests })}</span>}
    <ResourceCardHeading name={connection.name} api={api} status={t(health.label)}
      meta={connection.kind === "account" ? <>
        <span className="owner-account-plan" data-relay-tooltip={t(connection.account?.plan ? "connections.subscription" : "connections.subscriptionUnknown")}>{connection.account?.plan ?? "—"}</span>
        {previewMethods && previewMethods.length > 1
          ? <OptionMenu label={t("connections.authFilter")} value={previewMethodForRoute(route) ?? ""}
            options={previewMethods.map(({ method }) => ({ value: method, label: previewSignInMethods[method].route }))}
            triggerClassName="owner-account-route-trigger"
            onChange={method => { if (isPreviewSignInMethod(method)) change({ type: "selectPreviewMethod", id: connection.id, method }); }} />
          : <span className="owner-account-route">{route ?? t("common.account")}</span>}
      </> : <span className="owner-source-endpoint" data-relay-tooltip={endpoint ?? t("source.endpointUnknown")} tabIndex={0}>{endpoint ?? "—"}</span>}
      actions={<>{(position == null || api) && <ResourceMenu name={connection.name} active={active} actions={actions} />}<ResourceSelection label={t("connections.select", { name: connection.name })} checked={selected} onChange={onSelect} /></>} />
    {connection.kind === "account" ? <OwnerAccountBody account={connection.account} nowMs={nowMs} valuesVisible={valuesVisible}
      quotaControls={previewQuotaControls(connection, nowMs)}
      onQuotaLimit={(window, limit) => change({ type: "savePreviewQuotaLimit", id: connection.id, window, limit })} /> : <OwnerSourceBody source={connection.source} valuesVisible={valuesVisible} />}
    <footer className="owner-resource-footer">
      <button className="relay-icon-button owner-membership-action" type="button" aria-label={membershipLabel} data-relay-tooltip={membershipLabel} aria-pressed={connection.inPool} onClick={() => change({ type: "pool", id: connection.id })}>{connection.inPool ? <ListMinus aria-hidden="true" /> : <ListPlus aria-hidden="true" />}</button>
      <span className="owner-disabled-action" tabIndex={0} data-relay-tooltip={t(connection.kind === "account" ? "connections.quotaRefreshUnavailable" : "connections.sourceRefreshUnavailable")}><button className="relay-icon-button" type="button" aria-label={t(connection.kind === "account" ? "connections.refreshQuotas" : "connections.refreshSource")} disabled><RefreshCw aria-hidden="true" /></button></span>
      {api && <button className="relay-icon-button" type="button" aria-haspopup="dialog" aria-label={t("source.edit", { name: connection.name })} data-relay-tooltip={t("common.edit")} disabled={!onEditSource} onClick={onEditSource}><Pencil aria-hidden="true" /></button>}
      {position != null && !api && <button className="relay-icon-button" type="button" aria-label={t("pool.editMemberNamed", { name: connection.name })} data-relay-tooltip={t("common.edit")} aria-haspopup="dialog" disabled={!onEditMember} onClick={onEditMember}><Pencil aria-hidden="true" /></button>}
    </footer>
  </article>;
}
