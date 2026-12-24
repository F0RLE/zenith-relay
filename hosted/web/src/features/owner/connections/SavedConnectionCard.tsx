import { useRef, useState } from "react";
import type { SavedSource } from "@/api/connections/connections";
import { ControlError } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { queueSourceCatalogRefresh } from "@/api/connections/sourceIntake";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import { connectionActions } from "@shared/connections/connectionActions";
import { Copy, Network, Pause, Pencil, RefreshCw } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import { ResourceMenu } from "@/components/ResourceMenu";
import { writeClipboardText } from "@/components/useClipboardCopy";
import { savedSourceHealth } from "./connectionHealth";
import { AccountMembershipButton, ResourceCardHeading } from "./ResourceCardControls";
import { OwnerSourceBody } from "../sources/OwnerSourceBody";
import { servingLabels, type ServingAction } from "../sources/SourceServing";
import { SourceSpending } from "../sources/SourceSpending";

export function SavedConnectionCard({ source, blocked, catalogRefresh, csrf, refresh, change, edit, admit, costsRevision, selected, toggleSelection }: {
  source: SavedSource; blocked: boolean; catalogRefresh: boolean; csrf: string; refresh: () => void;
  change: (action: ServingAction) => void; edit: () => void;
  admit?: (() => void) | undefined;
  costsRevision: number | undefined; selected: boolean; toggleSelection: () => void;
}) {
  const { t } = useLocale();
  const { serving } = source;
  const revoked = source.credential_state === "revoked";
  const paused = serving?.state === "paused";
  const name = source.label ?? source.id;
  const health = savedSourceHealth(source);
  const availability = paused ? "resume" : "pause";
  const refreshLabel = t("sourceCatalog.refresh");
  const showsCatalog = !!(source.observed_catalog || source.catalog_refresh_failed || catalogRefresh && source.endpoint);
  const count = source.observed_catalog?.models.length ?? (source.verified_models.length || undefined);
  const catalogHint = source.catalog_refresh_failed ? t("sourceCatalog.refreshFailed")
    : showsCatalog && count === undefined ? t("sourceCatalog.notRead") : undefined;
  const canOfferAdmission = admit && serving?.state === "enabled" && !serving.in_pool;
  const noReadyModels = !source.verified_models.length;
  const status = t(health.label);
  const proxyStatus = source.proxy_bound ? t("connections.proxyAssigned") : undefined;
  const [checking, setChecking] = useState(false);
  const { success, failure } = useWorkspaceFeedback();
  const sending = useRef(false);
  const mayRefresh = catalogRefresh && !!source.endpoint && serving?.state === "enabled";
  async function refreshCatalog() {
    if (!mayRefresh || blocked || sending.current) return;
    sending.current = true; setChecking(true);
    try {
      await queueSourceCatalogRefresh(source.id, csrf);
      success(t("sourceCatalog.refreshQueued"));
      refresh();
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) failure({ brief: t("feedback.refresh"), subject: name, cause: error,
        message: t(error instanceof ControlError && (error.status === 404 || error.status === 409)
          ? "sourceCatalog.refreshUnavailable" : "unavailable.server") });
    } finally { sending.current = false; setChecking(false); }
  }
  async function copySource() {
    try {
      await writeClipboardText(source.endpoint ?? source.id);
      success(t("common.copied"));
    } catch { failure({ brief: t("feedback.copyFailed"), message: t("common.copyUnavailable") }); }
  }
  return <article className="owner-resource-card saved-source-card" aria-label={name} data-source-id={source.id}
    data-kind="api" data-status={health.tone} data-in-pool={serving?.in_pool ?? false} data-selected={selected || undefined}>
    <ResourceCardHeading name={name} api tone={health.tone} status={status}
      icon={paused ? <Pause aria-hidden /> : undefined}
      meta={(proxyStatus || source.endpoint) && <>
        {proxyStatus && <span className="owner-source-proxy" role="img" aria-label={proxyStatus}
          data-relay-tooltip={proxyStatus} tabIndex={0}><Network aria-hidden /></span>}
        {source.endpoint && <span className="owner-source-endpoint" data-relay-tooltip={source.endpoint} tabIndex={0}>{source.endpoint}</span>}
      </>}
      actions={<><ResourceMenu name={name} actions={[
        { label: t(source.endpoint ? "source.copyEndpoint" : "source.copyId"), icon: <Copy aria-hidden />,
          run: () => void copySource() },
        ...(serving ? [{
          label: t(servingLabels[availability]), icon: connectionActions[availability], disabled: blocked || serving.draining,
          run: () => change(availability),
        },
        {
          label: t("connections.moveToTrash"), icon: connectionActions.trash, danger: true, dialog: true,
          disabled: blocked, run: () => change("trash"),
        }] : []),
      ]} />
      <SelectionControl label={t("connections.select", { name })} checked={selected}
        disabled={blocked} onChange={toggleSelection} />
      </>} />
    <OwnerSourceBody valuesVisible={costsRevision !== undefined}
      models={{ count, hint: catalogHint,
        label: t(source.observed_catalog ? "sourceCatalog.providerModels" : "source.section.models"),
        ...(source.observed_catalog && { verified: source.verified_models.length }) }}
      costs={costsRevision !== undefined && !revoked ? <SourceSpending source={source.id} revision={costsRevision} compact /> : undefined} />
    {!revoked && <footer className="owner-resource-footer relay-card-action-strip">
      {(serving?.in_pool || canOfferAdmission) && <AccountMembershipButton inPool={serving?.in_pool === true}
        disabled={blocked || !!canOfferAdmission && noReadyModels} dialog
        description={canOfferAdmission && noReadyModels ? t("pool.noReadyModels") : undefined}
        onClick={() => { if (serving?.in_pool) change("park"); else admit?.(); }} />}
      {mayRefresh && <button className="relay-icon-button" type="button" disabled={blocked || checking} aria-label={refreshLabel}
        aria-busy={checking || undefined} data-relay-tooltip={refreshLabel} onClick={() => void refreshCatalog()}><RefreshCw aria-hidden /></button>}
      <button className="relay-icon-button" type="button" aria-haspopup="dialog"
        aria-label={t("source.edit", { name })} data-relay-tooltip={t("common.edit")} onClick={edit}>
        <Pencil aria-hidden />
      </button>
    </footer>}
  </article>;
}
