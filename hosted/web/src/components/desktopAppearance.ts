import type { HostedOwnerState } from "@shared/hosted/hostedOwnerWorkspace";

type DesktopAppearance = {
  theme?: "light" | "dark" | null; locale?: string | null; integrated?: true; externalAccountBrowser?: true;
  nativeAccountSignIn?: 1; nativeAccountMove?: 1; desktopAuthorization?: 1; sidebarCollapsed?: boolean | null;
  signInPage?: true; publishOwnerState?: (state: HostedOwnerState) => void;
};

// Injected in the isolated Desktop view on the Hosted origin.
export const readDesktopAppearance = () =>
  (globalThis as typeof globalThis & { __RELAY_HOSTED_DESKTOP__?: DesktopAppearance }).__RELAY_HOSTED_DESKTOP__;

export const desktopAppearance = readDesktopAppearance();

export function subscribeToDesktopAppearance(receive: (appearance: DesktopAppearance) => void) {
  if (!desktopAppearance?.integrated) return;
  const apply = () => {
    const appearance = readDesktopAppearance();
    if (appearance?.integrated) receive(appearance);
  };
  window.addEventListener("relay-hosted-appearance", apply);
  apply();
  return () => window.removeEventListener("relay-hosted-appearance", apply);
}
