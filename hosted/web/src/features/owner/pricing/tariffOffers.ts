import { sameSupplierTerms, type Rule, type SupplierTerms } from "@/api/models/catalog";
import type { ModelPublication } from "@/api/models/publications";

// A selected source can already quote a new price while the previous tariff is still live.
export function tariffOffers(rules: readonly Rule[], publication?: ModelPublication) {
  const suppliers = rules.filter(rule => rule.admitted && rule.supplier_price?.available);
  const effective = rules.find(rule => rule.effective_terms || rule.effective);
  const terms = effective?.effective_terms ?? publication?.terms ?? effective?.effective ?? publication?.rates;
  const active = rules.some(rule => rule.enabled && rule.pool_access?.enabled);
  const selected = (source: Rule, next: SupplierTerms) => {
    const price = source.supplier_price;
    return !!price?.selected && !!price.terms && sameSupplierTerms(price.terms, next)
      && (!active || !terms || sameSupplierTerms(terms, next));
  };
  return { suppliers, effective, terms, active, selected };
}
