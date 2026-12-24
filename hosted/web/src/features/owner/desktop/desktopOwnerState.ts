import type { HostedOwnerState } from "@shared/hosted/hostedOwnerWorkspace";
import { desktopAppearance } from "@/components/desktopAppearance";

export function publishDesktopOwnerState(state: HostedOwnerState) {
  if (!desktopAppearance?.integrated) return;
  if (desktopAppearance.publishOwnerState) return desktopAppearance.publishOwnerState(state);
  const host = window as Window & { chrome?: { webview?: { postMessage(state: HostedOwnerState): void } } };
  host.chrome?.webview?.postMessage(state);
}
