import type { ReactNode } from "react";
import { AccountCardBody } from "@shared/accounts/AccountCardBody";
import type { AccountSummary } from "@/features/relay/api/types";
import type { accountCardMetadata } from "@/features/relay/accountRoutes";
import type { accountStatusPresentation } from "@/features/relay/accountStatus";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";
import { ResetCreditsControl } from "../ResetCreditsControl";
import { AccountProviderQuotaStrip } from "./AccountProviderQuotaStrip";
import { AccountQuotaPanel } from "./AccountQuotaPanel";
import { AccountSubscriptionLine } from "./AccountSubscriptionLine";
import { AccountTokenExpiry } from "./AccountTokenExpiry";
import { AccountValueStrip } from "./AccountValueStrip";

export function AccountBody({ account, routes, metadata, status, nowMs, quotaClass, issue, editCost }: {
  account: AccountSummary; routes: readonly AccountSummary[]; nowMs: number;
  metadata: ReturnType<typeof accountCardMetadata>; status: ReturnType<typeof accountStatusPresentation>;
  quotaClass: string; issue?: ReactNode; editCost: () => void;
}) {
  const { mode, refresh, accountValueVisible } = useAccountCardState();
  const local = mode === "local";
  return <AccountCardBody quotaClass={`${quotaClass} compact-quota-layout`}
    quota={<AccountQuotaPanel account={account} routes={routes} quotaSource={metadata.quota} nowMs={nowMs} presentation={status} />}
    issue={issue}
    reset={local && <ResetCreditsControl account={account} routes={routes} nowMs={nowMs} onCompleted={refresh} />}
    credits={<AccountProviderQuotaStrip account={account} />}
    token={<AccountTokenExpiry account={account} />}
    subscription={<AccountSubscriptionLine accountId={account.id} source={metadata.subscription} nowMs={nowMs} />}
    values={accountValueVisible && <AccountValueStrip account={account} quotaSource={metadata.quota}
      editCost={local && !account.recoveryRequired ? editCost : undefined} />} />;
}
