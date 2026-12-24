import { GatewaySettings } from "../gateway/GatewayPage";
import { GatewayMenu } from "../gateway/GatewayMenu";
import { IntegrationWorkspace, type IntegrationOption } from "./IntegrationWorkspace";
import { ChatGPTApplicationSettings } from "./ChatGPTApplicationSettings";
import { OpenCodeApplicationSettings } from "./OpenCodeApplicationSettings";
import { ClaudeDesktopApplicationSettings } from "./ClaudeDesktopApplicationSettings";

const applications = [
  {
    id: "chatgpt",
    label: "ChatGPT",
    icon: "/icons/chatgpt.svg",
    Component: ChatGPTApplicationSettings,
  },
  {
    id: "claude-desktop",
    label: "Claude Desktop",
    icon: "/icons/claude-desktop.svg",
    Component: ClaudeDesktopApplicationSettings,
  },
  {
    id: "opencode",
    label: "OpenCode",
    icon: "/icons/opencode.svg",
    Component: OpenCodeApplicationSettings,
  },
] as const satisfies readonly IntegrationOption[];

export function IntegrationsPage() {
  return <section className="relay-page relay-workspace-page integrations-page">
    <GatewaySettings />
    <IntegrationWorkspace items={applications} apiMenu={<GatewayMenu />} />
  </section>;
}
