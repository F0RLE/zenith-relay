import { useRef, useState } from "react";
import { activateAccountSupply, type AccountSaleQuote, type SupplyBlock } from "@/api/accounts/localAccounts";
import { ControlError } from "@/api/control";
import type { PriceTiming, Rule, SupplierTerms } from "@/api/models/catalog";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { PriceQuoteFooter } from "./PriceQuoteCards";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import type { useOwnerRules } from "../models/useOwnerRules";

export type AccountSupplyContext = {
  rules: readonly Rule[]; blocked: boolean; onApplied: () => void;
  editPricing: ReturnType<typeof useOwnerRules>["editPricing"];
  selected?: (source: Rule, terms: SupplierTerms) => boolean;
};

const reasons = {
  disabled: "ownerCatalog.apiOff", sign_in: "accountPricing.signIn", paused: "pool.status.disabled",
  excluded: "accountPricing.excluded", quota: "accountPricing.quota", waiting: "accountPricing.waiting",
  unavailable: "accountPricing.inactive", private_only: "ownerCatalog.apiUnavailable",
  unsupported: "accountPricing.unsupportedModel", not_configured: "accountPricing.notConfigured",
  unpriced: "accountPricing.supplyUnpriced",
} satisfies Record<SupplyBlock, MessageKey>;

export function supplyReason(account: AccountSaleQuote): MessageKey {
  const block = account.supply_block;
  return block ? reasons[block] : "ownerCatalog.noAvailableSources";
}

export function accountRejection(e: unknown): MessageKey | undefined {
  if (!(e instanceof ControlError) || e.status !== 409) return;
  if (e.code === "price_time_past") return "catalog.futureTime";
  if (e.code === "account_route_unavailable") return "accountPricing.routeUnavailable";
  if (e.code === "account_supply_full") return "accountPricing.routeLimit";
  if (e.code === "account_price_invalid") return "accountPricing.supplyUnpriced";
}

export function supplyFailure(e: unknown): MessageKey {
  return accountRejection(e) ?? (e instanceof ControlError && e.status === 409 ? "catalog.changed" : "ownerCatalog.unconfirmed");
}

export function AccountSupply({ context, account, model, csrf, disabled, refresh }: {
  context: AccountSupplyContext; account: AccountSaleQuote; model: string; csrf: string;
  disabled: boolean; refresh: () => void;
}) {
  const { t } = useLocale();
  const [included, setIncluded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const operation = useRef<{ signature: string; id: string } | undefined>(undefined);
  const offer = account.supply;
  if (!offer) return null;
  const current = context.rules.find(rule => rule.account_supply && rule.source_id === offer.source);
  const price = current?.supplier_price;
  const access = context.rules[0]?.pool_access;
  const revision = access?.revision ?? "0";
  if (current && context.selected?.(current, offer.terms)) {
    return <PriceQuoteFooter selected />;
  }
  const adding = context.rules.some(rule => rule.enabled);
  const paused = revision !== "0" && !access?.enabled;
  // First publication belongs to the catalog switch, never to a price edit.
  if (!adding || context.blocked) return null;
  const blocked = disabled || busy || (current ? paused || !current.ready || !price?.available : !included);
  const version = JSON.stringify([model, account.id, offer.revision, revision, current?.id, current?.revision, offer.terms]);
  async function apply(timing?: PriceTiming) {
    if (blocked) return;
    const signature = JSON.stringify([version, timing]);
    if (operation.current?.signature !== signature) operation.current = { signature, id: crypto.randomUUID() };
    const id = operation.current.id;
    setBusy(true);
    setError(undefined);
    try {
      await context.editPricing(() => activateAccountSupply(csrf, account, model, revision, id, current, undefined, timing));
      operation.current = undefined;
      setIncluded(false);
    } catch (e) {
      if (!redirectOnOwnerUnauthorized(e)) setError(accountRejection(e) ?? (e instanceof ControlError && e.status === 409
        ? "catalog.changed" : "catalog.retry"));
    } finally {
      refresh();
      setBusy(false);
    }
  }
  return <>
    {!current && <label className="account-capacity">
      <input type="checkbox" checked={included} disabled={disabled || busy}
        onChange={event => setIncluded(event.currentTarget.checked)} />
      {t(paused ? "accountPricing.confirmPaused" : "accountPricing.confirmSupply")}
    </label>}
    {error && <small role="alert">{t(error)}</small>}
    <PriceQuoteFooter disabled={blocked} busy={busy} addSupply={!current} version={version}
      offerId={`account:${account.id}`} onApply={apply} />
  </>;
}
