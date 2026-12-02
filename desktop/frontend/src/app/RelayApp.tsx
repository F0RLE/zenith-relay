import { lazy, Suspense } from "react";
import { ConfirmProvider } from "../features/relay/components/Ui";
import { RelayShell } from "../features/relay/shell/RelayShell";
import { RelayStateProvider, useRelayState } from "../features/relay/state/RelayStateProvider";

const QuickSetupWizard = lazy(async () => ({
  default: (await import("../features/relay/onboarding/QuickSetupWizard")).QuickSetupWizard,
}));

export function RelayApp() {
  return (
    <ConfirmProvider>
      <RelayStateProvider>
        <RelaySurface />
      </RelayStateProvider>
    </ConfirmProvider>
  );
}

function RelaySurface() {
  const { onboardingComplete } = useRelayState();
  return onboardingComplete ? <RelayShell /> : <Suspense fallback={null}><QuickSetupWizard /></Suspense>;
}
