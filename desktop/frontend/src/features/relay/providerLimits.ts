import { providerLimitCategory, providerPayment } from "@shared/accounts/providerFailure";

export function providerLimit(code: string | null | undefined) {
  const category = providerLimitCategory(code);
  if (!category) return;
  return {
    title: `usage.errorCategories.upstream_${category}`,
    hint: providerPayment(category) ? "usage.recovery.balance"
      : category.endsWith("_spend_limit") ? "usage.recovery.spending" : "usage.recovery.quota",
  };
}
