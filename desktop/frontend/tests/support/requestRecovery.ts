import groups from "@relay/request-recovery" with { type: "json" };

// Mirror the optional fields returned by the local usage-page command.
export function failureFields(errorCategory: string | null) {
  const categoryRecovery = (Object.keys(groups) as (keyof typeof groups)[]).find(
    action => errorCategory !== null && groups[action].includes(errorCategory),
  );
  return { errorCategory, categoryRecovery };
}
