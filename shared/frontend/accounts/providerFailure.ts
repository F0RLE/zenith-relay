// Only exact service codes select a spending or quota hint. An HTTP 429 alone
// says nothing about the key budget or the next reset.
const aliases = new Map([
  ["api_key_spend_limit_exceeded", "key_spend_limit"],
  ["project_spend_limit_exceeded", "project_spend_limit"],
  ["organization_spend_limit_exceeded", "organization_spend_limit"],
  ["organization_usage_limit_exceeded", "organization_usage_limit"],
  ["enforced_spend_limit_reached", "enforced_spend_limit"],
  ["contract_spend_limit_reached", "contract_spend_limit"],
  ["daily_quota_exceeded", "daily_quota"],
  ["quota_exceeded", "provider_quota"],
  ["insufficient_quota", "quota_exhausted"],
  ["quota_exhausted", "quota_exhausted"],
  ["credit_balance_exhausted", "insufficient_balance"],
  ["insufficient_balance", "insufficient_balance"],
  ["billing_error", "billing_error"],
]);

for (const category of aliases.values()) aliases.set(`upstream_${category}`, category);

export function providerLimitCategory(code: string | null | undefined) {
  return code ? aliases.get(code) : undefined;
}

export function providerPayment(code: string | null | undefined) {
  const category = providerLimitCategory(code);
  return category === "billing_error" || category === "insufficient_balance";
}

// A refused monitoring read is not proof that the login expired or that
// generation is forbidden. Never infer a permission failure from free text.
export function accountCheckAccess(code: string) {
  switch (code) {
    case "quota_unauthorized": return "quotaUnauthorized";
    case "quota_forbidden": return "quotaForbidden";
    case "models_unauthorized": return "modelsUnauthorized";
    case "models_forbidden": return "modelsForbidden";
    default: return undefined;
  }
}
