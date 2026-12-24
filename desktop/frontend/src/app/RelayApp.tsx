import { ConfirmProvider } from "../features/relay/components/ui/confirm";
import { AccountSignInProvider } from "../features/relay/hooks/useAccountSignIn";
import { RelayShell } from "../features/relay/shell/RelayShell";
import { RelayStateProvider } from "../features/relay/state/RelayStateProvider";

export function RelayApp() {
  return (
    <ConfirmProvider>
      <RelayStateProvider>
        <AccountSignInProvider>
          <RelayShell />
        </AccountSignInProvider>
      </RelayStateProvider>
    </ConfirmProvider>
  );
}
