import { useTranslation } from "react-i18next";
import type { AccountSummary } from "@/features/relay/api/types";
import { currentAccountErrorCode } from "@/features/relay/accountStatus";
import { accountErrorLabel } from "../Ui";
import { ErrorDetailsDialog } from "../ui/ErrorDetailsDialog";
import { accountErrorContext, accountRecoveryKey } from "./accountErrorContext";

export function AccountErrorDialog({ account, onClose }: { account: AccountSummary; onClose: () => void }) {
  const { t } = useTranslation();
  const code = currentAccountErrorCode(account) ?? "unknown";
  const authState = account.authState.state;
  const message = accountErrorLabel(code, t);
  const recovery = accountRecoveryKey(code);
  const error = {
    code,
    message,
    ...accountErrorContext(account, code),
    connection_kind: account.oauthClientKind ?? "unknown",
    health: account.health,
    auth_state: authState,
    subscription_status: account.subscription.status,
    ...(account.validationUrl ? { validation_url: account.validationUrl } : {}),
    ...(recovery ? { recovery: t(recovery) } : {}),
  };
  return <ErrorDetailsDialog account error={error} message={message} hint={recovery && t(recovery)} onClose={onClose} />;
}
