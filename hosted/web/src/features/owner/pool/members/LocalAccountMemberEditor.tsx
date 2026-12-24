import { useEffect, useMemo, useState } from "react";
import { AccountPricingEditor } from "@/features/owner/pricing/AccountPricingEditor";
import { parseSalePricing, salePricingDraft } from "@/pricing/accountSalePricing";
import { modelIdKey, orderByModelIds } from "@shared/models/modelCatalog";
import { readModelDisplayOrder } from "@/api/models/catalog";
import { ControlError, readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { readLocalMemberRules, type LocalAccount, type LocalMemberRules } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";
import { AccountMemberSettings } from "@/features/owner/accounts/AccountMemberSettings";
import { MemberModelList } from "./MemberModelControls";
import { PoolMemberDialog } from "./PoolMemberDialog";
import { accountPricingLabels } from "@/features/owner/pricing/accountPricingLabels";
import { parseMemberPurchaseCost } from "./poolMemberSettings";
import type { useLocalAccountInventory } from "@/features/owner/accounts/useLocalAccountInventory";
import { useMemberModelDraft } from "./useMemberModelDraft";

export function LocalAccountMemberEditor({ account, local, close, focusCost = false }: {
  account: LocalAccount; local: ReturnType<typeof useLocalAccountInventory>; close: () => void; focusCost?: boolean;
}) {
  const { t, locale } = useLocale();
  const { id } = account;
  const [snapshot, setSnapshot] = useState<LocalMemberRules>();
  const [readError, setReadError] = useState<MessageKey>();
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [draining, setDraining] = useState(false);
  const [cost, setCost] = useState("");
  const [pricing, setPricing] = useState(salePricingDraft);
  const salePricing = useMemo(() => parseSalePricing(pricing), [pricing]);
  const draft = useMemberModelDraft(snapshot?.items ?? []);
  const purchaseCost = parseMemberPurchaseCost(cost);
  const savedCost = purchaseCost === 0 ? null : purchaseCost;
  const blocked = busy || local.changing || local.unavailable;
  const retry = !!readError || !!local.writeFailed;
  const pricingChanged = snapshot?.sale_pricing !== undefined &&
    JSON.stringify(salePricing) !== JSON.stringify(parseSalePricing(salePricingDraft(snapshot.sale_pricing)));
  const dirty = !!snapshot && (draft.changes.size > 0 || draining !== snapshot.draining || savedCost !== snapshot.purchase_cost_micro_usd || pricingChanged);
  const canSave = !blocked && (retry || dirty && savedCost !== undefined && salePricing !== null);
  const loading = !snapshot && !readError && <WorkspacePending as="p" className="owner-member-empty" />;
  useEffect(() => readControlOnce(async signal => {
    const [value, layout] = await Promise.all([
      readLocalMemberRules(id, signal),
      readModelDisplayOrder(AbortSignal.any([signal, AbortSignal.timeout(3000)])).catch(() => null),
    ]);
    if (!layout) return value;
    const publishers = new Map(layout.items.flatMap(item => item.local ? [[modelIdKey(item.local.model), item.publisher] as const] : []));
    const items = orderByModelIds(value.items, [...publishers.keys()], item => modelIdKey(item.model)).map(item => {
      const publisher = publishers.get(modelIdKey(item.model));
      return publisher === undefined ? item : { ...item, publisher };
    });
    return { ...value, items };
  }, value => {
    setSnapshot(value);
    setDraining(value.draining);
    setCost(value.purchase_cost_micro_usd == null ? "" : String(value.purchase_cost_micro_usd / 1_000_000));
    setPricing(salePricingDraft(value.sale_pricing));
  }, error => {
    if (!redirectOnOwnerUnauthorized(error))
      setReadError(error instanceof ControlError && error.status === 404 ? "localAccounts.changed" : readFailure(error));
  }), [id, reload]);

  async function save() {
    if (!canSave) return;
    if (retry) {
      local.clearWriteFailure();
      setReadError(undefined);
      setSnapshot(undefined);
      draft.clear();
      setReload(value => value + 1);
      return;
    }
    if (!snapshot || savedCost === undefined || salePricing === null) return;
    setBusy(true);
    try {
      if (await local.configure({ id, revision: snapshot.revision }, {
        action: "member_rules", rules_revision: snapshot.rules_revision, draining, purchase_cost_micro_usd: savedCost,
        changes: Array.from(draft.changes, ([model, allowed]) => ({ model, allowed })),
        ...(pricingChanged && { sale_pricing: salePricing }),
      })) close();
    } finally {
      setBusy(false);
    }
  }

  const feedback = readError ?? local.writeFailed;
  return <PoolMemberDialog name={account.label} close={close} save={() => void save()} busy={busy} canSave={canSave} retry={retry}
    initialTab={focusCost ? "settings" : "models"}
    models={snapshot ? <MemberModelList models={snapshot.items.map(row => row.model)} nativeChatGpt
      publishers={new Map(snapshot.items.filter(item => item.publisher !== undefined).map(item => [item.model, item.publisher ?? "other"]))}
      controls={{
      flags: draft.flags, disabled: blocked || retry, change: draft.change,
    }} /> : loading}
    prices={snapshot?.sale_pricing !== undefined && <AccountPricingEditor models={snapshot.items} draft={pricing} locale={locale}
      onChange={setPricing} pool={snapshot.pool_discounts} disabled={blocked || retry} labels={accountPricingLabels(t)} /> || undefined}
    settings={snapshot ? <AccountMemberSettings mode="drain" stopped={draining} setStopped={setDraining}
      focusCost={focusCost} cost={cost} setCost={setCost} invalid={savedCost === undefined} disabled={blocked || retry} /> : loading}
    feedback={feedback && <FailureNotice message={t(feedback)} />} />;
}
