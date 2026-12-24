import { useSavedChoice } from "@shared/hooks/usePendingFlag";
import { relayCommands } from "../api/commands";
import type { RelayContextValue } from "./relayStateContext";

export function useGatewayToggle(
  { runtime, busy, perform }: Pick<RelayContextValue, "runtime" | "busy" | "perform">,
  operation: "gateway" | "gateway-toggle",
) {
  const { value: running, confirm } = useSavedChoice(Boolean(runtime?.gateway.running));
  const toggle = () => {
    const next = !running;
    void perform(operation, async () => {
      if (next) await relayCommands.startGateway();
      else await relayCommands.stopGateway();
      confirm(next);
    }, next ? "feedback.started" : "feedback.stopped", { backgroundRefresh: true, refreshOnError: true });
  };
  return { running, toggling: busy === operation, toggle };
}
