import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { LaunchApplication } from "@/features/relay/api/types";
import { ApplicationPickerDialog } from "@/features/relay/components/ApplicationPickerDialog";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";

/** Open the existing profile without changing its connection. */
export default function OverviewActions({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const { perform } = useRelayState();
  const launch = (application: LaunchApplication) => perform(`${application}-launch`,
    () => relayCommands.launchApplication(application), "feedback.launched", { skipRefresh: true });
  return <ApplicationPickerDialog title={t("overview.applicationPickerTitle")} onClose={onClose}
    onChatGPT={() => void launch("chatgpt")} onOpenCode={() => void launch("opencode")}
    onClaudeDesktop={() => void launch("claude-desktop")} />;
}
