const accountPlanOrder = ["plus", "pro-100", "pro-200", "pro-500", "business", "enterprise", "free", "go", "edu", "unknown"];
const proTierLabels: Record<string, string> = {
  prolite: "Pro 100",
  pro5x: "Pro 100",
  pro100: "Pro 100",
  chatgptprolite: "Pro 100",
  pro: "Pro 200",
  proplan: "Pro 200",
  pro20x: "Pro 200",
  pro200: "Pro 200",
  chatgptpro: "Pro 200",
  chatgptproplan: "Pro 200",
  promax: "Pro 500",
  pro500: "Pro 500",
  chatgptpromax: "Pro 500",
};

export function knownAccountPlanType(planType: string | null) {
  const value = planType?.trim();
  return value && value.toLowerCase() !== "unknown" ? value : null;
}

function accountPlanLabel(planType: string) {
  const key = planType.toLocaleLowerCase().replace(/[\s_-]/g, "");
  if (key.includes("team") || key.includes("business")) return "Business";
  if (key.includes("enterprise")) return "Enterprise";
  const proTier = proTierLabels[key];
  if (proTier) return proTier;
  if (key.includes("plus")) return "Plus";
  if (key === "free") return "Free";
  if (key === "go") return "Go";
  if (key === "edu" || key.includes("education")) return "Edu";
  return planType;
}

export function accountPlanOption(planType: string | null, unknown: string) {
  const value = knownAccountPlanType(planType);
  if (value == null) return { id: "unknown", label: unknown };
  const label = accountPlanLabel(value);
  return {
    id: label.toLocaleLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "unknown",
    label,
  };
}

export function compareAccountPlans(left: { id: string; label: string }, right: { id: string; label: string }) {
  const leftRank = accountPlanOrder.indexOf(left.id);
  const rightRank = accountPlanOrder.indexOf(right.id);
  return (leftRank < 0 ? accountPlanOrder.length : leftRank) - (rightRank < 0 ? accountPlanOrder.length : rightRank) || left.label.localeCompare(right.label);
}
