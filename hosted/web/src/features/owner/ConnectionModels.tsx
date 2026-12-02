import { useId, useState, type ReactNode } from "react";
import { rulesByModel } from "../../api/catalog";
import type { SavedSource } from "../../api/connections";
import type { readOwnerOverview } from "../../api/ownerSession";
import { Dialog } from "../../components/Dialog";
import { useLocale } from "../../i18n/LocaleProvider";
import { MemberEditorTabs, MemberModelActions, MemberModelList } from "./MemberModelControls";
import { ModelPriceEditor, SourceMarkupEditor } from "./ModelPriceEditor";
import { SourceModelCheck } from "./SourceModelCheck";
import { SourcePurchaseLimit } from "./SourcePurchaseLimit";
import { useLiveMemberModels } from "./useLiveMemberModels";
import { useOwnerRules } from "./useOwnerRules";

type Props = { source: SavedSource; session: Awaited<ReturnType<typeof readOwnerOverview>>; onClose: () => void;
  blocked: boolean; refresh: () => void };
type PricePanel = { busy: boolean; render: () => ReactNode };

function ConnectionPrices(props: Props) {
  const { source, session } = props;
  const { t } = useLocale();
  const { rows, publications, busy, blocked, apply, applyPublication, feedback } = useOwnerRules(session.csrf);
  const admitted = rows?.filter(row => row.source_id === source.id && row.admitted) ?? [];
  const target = admitted[0];
  const models = new Set(admitted.map(row => row.model));
  const groups = rulesByModel((rows ?? []).filter(row => models.has(row.model)));
  return <ConnectionEditor {...props} prices={{ busy, render: () => <>
    {feedback}
    {target && publications && <>
      <SourceMarkupEditor key={`${target.source_id}:${target.source_markup.revision}`} source={target} busy={blocked} apply={apply} />
      <small className="catalog-unit">{t("modelRules.units")}</small>
      <ul className="catalog-list">{Array.from(groups, ([model, rules]) =>
        <ModelPriceEditor key={model} sources={rules} sourceId={source.id} busy={blocked} apply={apply}
          publications={publications} applyPublication={applyPublication} />)}
      </ul>
    </>}
    {!rows && !blocked && <small role="status">{t("unavailable.connecting")}</small>}
  </> }} />;
}

function ConnectionEditor({ source, session, blocked, onClose, refresh, prices }: Props & { prices?: PricePanel }) {
  const { t } = useLocale();
  const id = useId();
  const [tab, setTab] = useState<"models" | "prices" | "settings">("models");
  const [settingsBusy, setSettingsBusy] = useState(false);
  const tabs = [{ id: "models", label: t("pool.memberModels") },
    ...(prices ? [{ id: "prices" as const, label: t("ownerCatalog.tariff") }] : []),
    { id: "settings", label: t("pool.memberSettings") }] as const;
  const editable = session.mode === "qualification" && source.serving !== null && source.serving.state !== "trashed";
  const policy = useLiveMemberModels({
    source: source.id, csrf: session.csrf, enabled: editable, blocked: blocked || !!prices?.busy || settingsBusy,
    inventoryRevision: JSON.stringify([source.serving?.revision, source.observed_catalog?.revision, source.verified_models]),
    saved: () => { onClose(); refresh(); },
  });
  const busy = policy.busy || !!prices?.busy || settingsBusy;
  const title = t("source.editTitle");
  const modelControls = editable && policy.snapshot?.items.length ? policy.controls : undefined;
  const { observed_catalog: catalog, catalog_refresh_failed: failed } = source;
  const canCheck = session.webModelChecks && !!source.endpoint;
  const models = modelControls ? [...modelControls.flags.keys()]
    : [...new Set([...(catalog?.models ?? []), ...source.verified_models])].sort();
  const empty = failed ? "sourceCatalog.refreshFailed" : catalog ? "sourceCatalog.empty"
    : canCheck ? "sourceCatalog.notRead" : "connections.noVerifiedModels";
  const name = source.label ?? t("connections.apiProvider");
  return <Dialog className={`owner-member-dialog${tab === "prices" ? " owner-price-dialog" : ""}`}
    title={title} onClose={onClose} dismissible={!busy}>
    <div className="owner-member-identity"><span data-relay-tooltip={name}>{name}</span></div>
    <MemberEditorTabs id={id} label={title} tabs={tabs} active={tab} select={setTab} disabled={busy} />
    <div key={tab} className={`owner-member-panel${tab === "models" ? "" : " owner-source-editor-panel"}`}
      role="tabpanel" aria-labelledby={`${id}-${tab}`} id={`${id}-panel`}>
      {tab === "models" ? <MemberModelList models={models} controls={modelControls} publishers={policy.publishers}
        empty={empty} notice={failed && models.length > 0 ? "sourceCatalog.refreshFailed" : undefined} />
        : tab === "prices" ? prices?.render() : <>
        <section aria-label={t("purchaseLimit.title")} className="owner-source-limit">
          <h3>{t("purchaseLimit.title")}</h3>
          <SourcePurchaseLimit source={source} session={session} onBusyChange={setSettingsBusy} />
        </section>
        {canCheck && <SourceModelCheck source={source} csrf={session.csrf}
          allowed={editable && !blocked && !policy.busy && source.serving?.state === "enabled"} onSettled={refresh} />}
      </>}
    </div>
    {tab === "models" && policy.error && <p className="owner-member-error" role="alert">{t(policy.error)}</p>}
    {tab === "models" && <MemberModelActions close={onClose}
      save={() => void policy.save()} busy={policy.busy} canSave={policy.canSave} retry={policy.retry} />}
  </Dialog>;
}

export function ConnectionModels(props: Props) {
  return props.source.serving?.in_pool ? <ConnectionPrices {...props} /> : <ConnectionEditor {...props} />;
}
