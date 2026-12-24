import type { ReferralAction } from "@/api/customer/customerReferrals";
import { readPendingAmountOperation, storeAmountOperation } from "../billing/pendingAmountOperation";

type ApiTransfer = Extract<ReferralAction, { kind: "api" }>;
const storageKey = (workspace: string | undefined) => workspace && `relay.pendingReferralTransfer.${workspace}`;

export function pendingReferralTransfer(workspace: string | undefined): ApiTransfer | undefined {
  const saved = readPendingAmountOperation(storageKey(workspace));
  if (saved) return { kind: "api", ...saved };
}

export function storeReferralTransfer(workspace: string | undefined, action: ReferralAction, pending: boolean) {
  if (action.kind === "api") storeAmountOperation(storageKey(workspace), action, pending);
}
