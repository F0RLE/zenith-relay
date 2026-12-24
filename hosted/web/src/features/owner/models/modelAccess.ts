import { activateAccountSupply, readPoolSalePricing } from "@/api/accounts/localAccounts";
import { ControlError } from "@/api/control";
import { sameSupplierTerms, type OwnerCatalogModel, type Rule } from "@/api/models/catalog";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { setLocalModelAccess } from "@/api/pool/localPoolCatalog";
import type { MessageKey } from "@/i18n/types";
import { accountRejection, supplyFailure, supplyReason } from "../pricing/AccountSupply";
import type { ApplyRule, SetPoolAccess } from "./useOwnerRules";

export type AccessTarget = {
  model: string;
  local: OwnerCatalogModel["local"];
  access: Rule["pool_access"];
  supplier: Rule | undefined;
  account: boolean;
};

// An unselected supplier quote cannot replace a saved model-wide price.
export function initialSupplier(rules: readonly Rule[], hasModelPrice = false) {
  if (rules.some(r => r.enabled || r.draft || r.pool_access?.revision !== "0")) return;
  const priced = rules.filter(r => r.admitted && r.ready && !r.account_supply && r.supplier_price?.available
    && (r.purchase_terms || r.purchase) && r.supplier_price.terms && !r.supplier_price.blocked_by_cost);
  const selected = priced.find(r => r.supplier_price?.selected);
  const first = priced[0];
  if (selected || !first || hasModelPrice) return selected;
  return priced.every(r => r.wire === first.wire && sameSupplierTerms(r.supplier_price!.terms!, first.supplier_price!.terms!))
    ? first : undefined;
}

type SwitchActions = {
  csrf: string;
  revision: string | undefined;
  apply: ApplyRule;
  setPoolAccess: SetPoolAccess;
  report: (model: string, state: MessageKey) => void;
  refresh: () => void;
};

// Model and group switches use the same writes. Never close a private grant
// until the server has stopped accepting customer requests.
export async function changeAccess(targets: AccessTarget[], enabled: boolean, actions: SwitchActions, imagePrice?: number) {
  const { csrf, apply, setPoolAccess, report } = actions;
  const edits = targets.flatMap(({ model, access, supplier, account }) =>
    access && !(enabled && (supplier || account)) ? [{ model, expected_revision: access.revision }] : []);
  const reject = (reason: MessageKey) => edits.forEach(({ model }) => report(model, reason));
  const changed = new Set(targets.flatMap(({ local }) => local && local.enabled !== enabled ? [local.model] : []));
  let revision = actions.revision;
  async function updateGrants(enable: boolean) {
    try {
      if (!revision) throw new ControlError(409);
      revision = await setLocalModelAccess(csrf, revision, [...changed], enable, enable ? imagePrice : undefined);
      return true;
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) {
        for (const { model, local } of targets) {
          if (local && changed.has(local.model)) report(model, "ownerCatalog.accessFailed");
        }
      }
      return false;
    }
  }
  if (!enabled && edits.length && await setPoolAccess(edits, false, reject) !== "applied") return;
  if (changed.size && !await updateGrants(enabled)) return;
  if (!enabled) return;
  // Native image grants are complete already. A text publication failure
  // in the same group must not roll them back or buy an API substitute.
  for (const { local } of targets) {
    if (local?.image_price_micro_usd !== undefined) changed.delete(local.model);
  }

  try {
    if (edits.length) {
      const result = await setPoolAccess(edits, true, reject);
      if (result !== "rejected") {
        for (const target of targets) if (!target.account && target.local) changed.delete(target.local.model);
      }
      if (result !== "applied") return;
    }
    // An API quote is not evidence that the account pool is empty.
    for (const { model, local, account, supplier } of targets) {
      const publishApi = async () => !!supplier?.supplier_price?.terms &&
        await apply(supplier, "supplier_publish", { supplier_terms: supplier.supplier_price.terms },
          reason => report(model, reason)) === "applied";
      if (account && local) {
        report(model, "accountPricing.publishing");
        let prices;
        try {
          prices = await readPoolSalePricing(local.model);
          if (prices.revision !== revision) throw new ControlError(409);
        } catch (error) {
          if (!redirectOnOwnerUnauthorized(error)) report(model, supplyFailure(error));
          return;
        }
        const [selected, ...peers] = prices.accounts.filter(a => a.supply);
        if (!selected) {
          const configured = prices.accounts.find(a => a.supply_configured);
          if (!configured && supplier) {
            if (!await publishApi()) return;
            continue;
          }
          const row = configured ?? prices.accounts[0];
          report(model, row ? supplyReason(row) : "ownerCatalog.noAvailableSources");
          continue;
        }
        const initial = selected.supply!.model_terms ?? selected.supply!.terms;
        if (peers.some(a => !sameSupplierTerms(a.supply!.model_terms ?? a.supply!.terms, initial))) {
          report(model, "ownerCatalog.priceRequired");
          continue;
        }
        try {
          await activateAccountSupply(csrf, selected, local.model, "0", crypto.randomUUID(), undefined, peers);
          changed.delete(local.model);
          actions.refresh();
        } catch (error) {
          // A lost receipt is not proof of rejection.
          if (!(error instanceof ControlError) || error.status >= 500) changed.delete(local.model);
          if (redirectOnOwnerUnauthorized(error)) return;
          const rejected = accountRejection(error);
          report(model, rejected ?? supplyFailure(error));
          if (!rejected) return;
        }
      } else if (supplier && !await publishApi()) return;
    }
  } finally {
    // Revert only permissions opened by this click, at the same revision.
    if (changed.size) await updateGrants(false);
  }
}
