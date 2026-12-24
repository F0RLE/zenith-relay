import { useEffect, useState } from "react";
import { MemberModelGroup } from "@shared/models/MemberModelGroup";
import { groupModels, orderByModelIds } from "@shared/models/modelCatalog";
import { rulesByModel } from "@/api/models/catalog";
import type { SavedSource } from "@/api/connections/connections";
import type { readOwnerOverview } from "@/api/owner/ownerSession";
import { Cpu, Link, Settings, Wallet } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { catalogCompanyLabel } from "@/features/models/catalogOrder";
import { MemberModelActions } from "../pool/members/MemberModelControls";
import { SourceEditorSheet } from "../sources/SourceEditorSheet";
import { SourceProbeSettings } from "../sources/SourceProbeSettings";
import { SourceServingStatus, servingLabels, type ServingAction } from "../sources/SourceServing";
import { SourceMarkupEditor, SupplierPrices } from "../pricing/SupplierPrices";
import { useOwnerRules } from "../models/useOwnerRules";
import { useSourceModelOrder } from "../models/useSourceModelOrder";
import { useSourceConfiguration } from "../sources/useSourceConfiguration";
import { useSourceGeneration } from "../sources/useSourceGeneration";

type Props = { source: SavedSource; session: Awaited<ReturnType<typeof readOwnerOverview>>; onClose: () => void;
  blocked: boolean; refresh: () => void; change: (action: Extract<ServingAction, "pause" | "resume">) => void };

function ConnectionPrices({ source, csrf, disabled, side, onBusy }: {
  source: SavedSource; csrf: string; disabled: boolean;
  side: "purchase" | "sale";
  onBusy: (busy: boolean) => void;
}) {
  const { t, locale } = useLocale();
  const { rows, busy, blocked, apply, feedback } = useOwnerRules(csrf);
  const { pending, publishers, order } = useSourceModelOrder(rows);
  useEffect(() => { onBusy(busy); return () => onBusy(false); }, [busy, onBusy]);
  if (pending && rows) return <WorkspacePending />;
  // A parked supplier can have an editable quote without being eligible to serve.
  const byModel = rulesByModel(rows?.filter(row => row.source_id === source.id && !row.account_supply &&
    (row.admitted || row.ready && !row.enabled && row.supplier_price !== undefined)) ?? []);
  const models = orderByModelIds([...byModel], order, ([model]) => model).flatMap(([, rules]) => rules);
  const groups = groupModels(models, { metadata: row => ({ catalogProvider: publishers?.get(row.model) ?? null }) });
  const basis = models.find(row => row.admitted) ?? models[0];
  return <>
    {feedback}
    {rows && !basis && <p className="owner-member-empty">{t("connections.noVerifiedModels")}</p>}
    {basis && <>
      <div className="supplier-prices-toolbar">
        {side === "sale" ? <SourceMarkupEditor key={basis.source_markup.revision}
          source={basis} busy={blocked || disabled} apply={apply} /> :
          <strong>{t("keys.modelCount", { count: models.length.toLocaleString(locale) })}</strong>}
        <span>{t("modelRules.units")}</span>
      </div>
      <div className="owner-source-price-groups">{groups.map(group =>
        <MemberModelGroup key={group.id} className="owner-member-model-group" provider={group.provider}
          name={catalogCompanyLabel(group, t)} count={group.models.length.toLocaleString(locale)}>
          <ul className="owner-source-price-rows">{group.models.map(row =>
            <SupplierPrices key={`${side}:${row.id}:${row.revision}`} source={row} side={side} busy={blocked || disabled} apply={apply} />)}</ul>
        </MemberModelGroup>)}</div>
    </>}
  </>;
}

export function ConnectionModels({ source, session, blocked, onClose, refresh, change }: Props) {
  const { t } = useLocale();
  const [tab, setTab] = useState<"generation" | "purchase" | "sale" | "main" | "settings">("main");
  const [pricesBusy, setPricesBusy] = useState(false);
  const [probeBusy, setProbeBusy] = useState(false);
  const tabs = [{ id: "main", label: t("source.main"), icon: <Link /> },
    { id: "generation", label: t("source.generation"), icon: <Cpu /> },
    { id: "purchase", label: t("catalog.purchase"), icon: <Wallet aria-hidden /> },
    { id: "sale", label: t("catalog.sale"), icon: <Wallet aria-hidden /> },
    { id: "settings", label: t("pool.memberSettings"), icon: <Settings aria-hidden /> },
  ] as const;
  const saved = () => { onClose(); refresh(); };
  const settings = useSourceConfiguration({ source, csrf: session.csrf, saved,
    enabled: !!source.endpoint && session.connectionMethods.includes("api_key"),
    blocked: blocked || pricesBusy });
  const { observed_catalog: catalog, catalog_refresh_failed: failed } = source;
  const empty = failed ? "sourceCatalog.refreshFailed" : catalog ? "sourceCatalog.empty"
    : session.sourceCatalogRefresh && source.endpoint ? "sourceCatalog.notRead" : "connections.noVerifiedModels";
  const catalogKey = JSON.stringify([source.endpoint, source.serving?.revision, catalog?.revision,
    source.verified_models, source.declared_models]);
  const generation = useSourceGeneration({
    source: source.id, csrf: session.csrf, enabled: tab === "generation", catalogKey,
    blocked: blocked || settings.busy || pricesBusy, empty, saved,
  });
  const busy = generation.busy || pricesBusy || settings.busy || probeBusy;
  const name = source.label ?? source.id;
  const serving = source.serving;
  const pause = serving?.state === "paused" ? "resume" : "pause";
  return <SourceEditorSheet name={name} onClose={onClose} busy={busy} active={tab} tabs={tabs} select={setTab}
    footer={tab === "main" ? settings.editing && <MemberModelActions close={onClose}
      form={settings.form} busy={busy} canSave={settings.canSave} /> : tab === "generation" && generation.editing &&
        <MemberModelActions close={onClose} save={() => void generation.save()} busy={busy} canSave={generation.canSave} />}>
    {tab === "main" ? settings.content : tab === "generation" ? generation.content
      : tab === "settings" ? <>
        {serving?.in_pool && <div className="owner-member-setting">
          <SourceServingStatus view={serving} />
          {!serving.draining && <button type="button" className="relay-button" disabled={blocked || busy}
            onClick={() => change(pause)}>{t(servingLabels[pause])}</button>}
        </div>}
        <SourceProbeSettings source={source.id} csrf={session.csrf} blocked={blocked}
          workerEnabled={session.sourceCatalogRefresh} onBusy={setProbeBusy} />
      </>
      : <ConnectionPrices source={source} csrf={session.csrf}
        side={tab} disabled={blocked || session.mode !== "qualification"} onBusy={setPricesBusy} />}
  </SourceEditorSheet>;
}
