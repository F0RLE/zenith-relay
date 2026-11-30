import type { SavedSource } from "../../api/connections";
import { ListMinus, Pencil, RefreshCw } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { ResourceMenu } from "../../components/ResourceMenu";
import { ResourceCardHeading } from "./OwnerResourceCard";
import { SourceServingStatus, servingLabels, type ServingAction } from "./SourceServing";

export function SavedConnectionCard({ source, blocked, refreshOnly, webChecks, refresh, change, edit, purchase }: {
  source: SavedSource; blocked: boolean; refreshOnly: boolean; webChecks: boolean; refresh: () => void;
  change: (action: ServingAction) => void; edit: () => void; purchase: () => void;
}) {
  const { t, locale } = useLocale();
  const { serving } = source;
  const revoked = source.credential_state === "revoked";
  const paused = serving?.state === "paused";
  const name = source.label ?? source.id;
  const proxy = t(source.proxy_bound ? "connections.proxyAssigned" : "connections.noProxyAssigned");
  const state = t(revoked ? "connections.credentialRevoked"
    : serving?.draining ? "sourceServing.draining" : paused ? "connections.paused"
    : serving?.in_pool ? "connections.inPool" : "connections.outsidePool");
  const availability = paused ? "resume" : "pause";
  const refreshLabel = t("sourceServing.refresh");
  const showsCatalog = !!(source.observed_catalog || source.catalog_refresh_failed || webChecks && source.endpoint);
  const count = showsCatalog ? source.observed_catalog?.models.length : source.verified_models.length;
  const declared = !!source.declared_models?.length;
  const hasModels = !!count || serving?.in_pool || declared || showsCatalog;
  const catalogHint = source.catalog_refresh_failed ? t("sourceCatalog.refreshFailed")
    : showsCatalog && count === undefined ? t("sourceCatalog.notRead") : undefined;
  return <article className="owner-resource-card saved-source-card" aria-label={name} data-source-id={source.id}
    data-kind="api" data-status={revoked ? "error" : paused ? "disabled" : serving?.in_pool ? "pool" : "idle"}>
    <ResourceCardHeading name={name} api status={state} meta={<>
      {source.endpoint && <span className="owner-source-endpoint" data-relay-tooltip={source.endpoint}>{source.endpoint}</span>}
      <span>{proxy}</span>
    </>}
      actions={serving && <ResourceMenu name={name} actions={[
        {
          label: t(servingLabels[availability]), disabled: blocked || refreshOnly, run: () => change(availability),
        },
        {
          label: t("connections.moveToTrash"), danger: true,
          disabled: blocked, run: () => change("trash"),
        },
      ]} />} />
    <div className="owner-source-body">
      <div className="saved-source-state">{serving ? <SourceServingStatus view={serving} /> : <span>{state}</span>}</div>
      {!revoked && (hasModels ? <div className="owner-source-models">
        <span>{t(showsCatalog ? "sourceCatalog.providerModels" : count ? "connections.verifiedModels"
          : serving?.in_pool || !declared ? "source.section.models" : "sourceIntake.unverified")}</span>
        {(showsCatalog || !!count) && <strong>{count?.toLocaleString(locale) ?? "—"}</strong>}
        {catalogHint && <span className="sr-only">{catalogHint}</span>}
      </div> : <div className="owner-source-models"><span>{t("connections.noVerifiedModels")}</span></div>)}
    </div>
    <footer className="owner-resource-footer">
      {serving?.in_pool && <button className="relay-icon-button owner-membership-action" type="button" aria-pressed="true"
        aria-disabled={blocked} aria-haspopup="dialog" aria-label={t(servingLabels.park)}
        data-relay-tooltip={t(servingLabels.park)} onClick={() => change("park")}><ListMinus aria-hidden="true" /></button>}
      <button className="relay-icon-button" type="button" aria-haspopup="dialog"
        aria-label={revoked ? t("purchaseLimit.title") : t("source.edit", { name })}
        data-relay-tooltip={t(revoked ? "purchaseLimit.title" : "common.edit")} onClick={revoked ? purchase : edit}><Pencil aria-hidden="true" /></button>
      {serving && refreshOnly && <button className="relay-icon-button" type="button" aria-label={refreshLabel}
        data-relay-tooltip={refreshLabel} onClick={refresh}><RefreshCw aria-hidden="true" /></button>}
    </footer>
  </article>;
}
