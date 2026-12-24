import type { ModelContextPolicy } from "@/features/relay/api/types";

export function sameModelContextPolicy(left: ModelContextPolicy | undefined, right: ModelContextPolicy | undefined): boolean {
  if (!left || !right) return left === right;
  return left.mode === right.mode
    && (left.mode !== "custom" || (right.mode === "custom" && left.tokens === right.tokens));
}
