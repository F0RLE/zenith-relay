import { RefreshCw } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { refreshOneAccountQuota } from "@/features/relay/accountQuotaRefresh";
import type { AccountSummary } from "@/features/relay/api/types";
import { useAccountSignIn } from "@/features/relay/hooks/useAccountSignIn";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";
import { IconButton } from "../Ui";

export function AccountQuotaRefreshButton({ account }: {
  account: AccountSummary;
}) {
  const { t } = useTranslation();
  const { mode, cardRefreshes, perform, runtimeReady, busy } = useAccountCardState();
  const { networkOnline } = useAccountSignIn();
  const state = cardRefreshes.get(account.id);
  const operationId = `account-quota-${account.id}`;
  return <IconButton
    label={t("accounts.refreshQuota")}
    icon={<RefreshCw aria-hidden />}
    busy={state === "pending"}
    className={state === "failed" ? "danger" : ""}
    title={state === "failed" ? t("accounts.quotaRefreshStatus.failed") : undefined}
    disabled={mode !== "local" || !runtimeReady || !networkOnline || !account.secretAvailable || account.recoveryRequired
      || busy === "pool-quota-refresh" || busy === "pool-selected-refresh" || busy === "quota-all"}
    onClick={() => void perform(
      operationId,
      () => refreshOneAccountQuota(mode, account.id),
      undefined,
      { refreshCardId: account.id, refreshOnError: true },
    )}
  />;
}
