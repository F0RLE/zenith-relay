import { useEffect, useState } from "react";
import { History, Loader } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../api/commands";
import type { AccountSummary } from "../api/types";
import { accountResetCreditsSource, accountRouteNames } from "../accountRoutes";
import { ResetQuotaDialog } from "./ResetQuotaDialog";

type ResetCreditsControlProps = {
  account: AccountSummary;
  routes: readonly AccountSummary[];
  nowMs: number;
  onCompleted?: () => Promise<void> | void;
};

function canResetQuota(account: AccountSummary) {
  return account.authState.state === "active" && account.secretAvailable
    && account.routingBlockReason !== "reauth_required" && !account.recoveryRequired;
}

export function ResetCreditsControl({ account, routes, nowMs, onCompleted }: ResetCreditsControlProps) {
  const { t } = useTranslation();
  const [confirming, setConfirming] = useState<string | null>(null);
  const [consuming, setConsuming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const feedback = error ? <span className="reset-credits-inline-error" role="alert">{error}</span> : null;

  const source = accountResetCreditsSource(account, routes, nowMs);
  const availableFromQuota = source?.quota.resetCreditsAvailable;
  const available = canResetQuota(account) && source && canResetQuota(source)
    && availableFromQuota != null && availableFromQuota > 0;
  useEffect(() => { setConfirming(null); }, [Boolean(available), source?.id, account.id]);
  if (!available || !source) {
    return feedback;
  }

  const linked = source.id !== account.id;
  const client = accountRouteNames[source.oauthClientKind ?? "codex"];
  const title = t(linked ? "accounts.resetCreditsLinkedTitle" : "accounts.resetCreditsTitle", { client });

  const consume = async () => {
    if (consuming) return;
    setConfirming(null);
    if (confirming !== source.id || accountResetCreditsSource(account, routes)?.id !== confirming) return;
    setConsuming(true);
    setError(null);
    try {
      const resetCreditResult = await relayCommands.consumeResetCredit(source.id);
      // Preserve partial success even when refresh removes the last-credit control.
      if (resetCreditResult.refreshError) {
        setError(t("accounts.resetCreditsRefreshFailed"));
      }
      try {
        await onCompleted?.();
      } catch {
        setError(t("accounts.resetCreditsRefreshFailed"));
        return;
      }
    } catch {
      setError(t("accounts.resetCreditsFailed"));
    } finally {
      setConsuming(false);
    }
  };

  return <>
    <button
      type="button"
      className="reset-credits-control"
      data-available="true"
      disabled={consuming}
      aria-label={`${t("accounts.resetCreditsAvailable", { count: availableFromQuota })} · ${title}`}
      data-relay-tooltip={title}
      onClick={() => setConfirming(source.id)}
    >
      <span className="reset-credits-copy">
        {consuming ? <Loader className="reset-credits-status-icon spin" /> : <History className="reset-credits-status-icon" />}
        <span className="reset-credits-action-label">{t("accounts.resetCreditsExecute")}</span>
        <span className="reset-credits-count" aria-hidden>{availableFromQuota}</span>
      </span>
    </button>
    {confirming === source.id ? <ResetQuotaDialog onClose={() => setConfirming(null)} onConfirm={() => void consume()} /> : null}
    {feedback}
  </>;
}
