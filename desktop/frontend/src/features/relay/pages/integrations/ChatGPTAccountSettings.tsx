import { RoutePolicyControl } from "../../components/RoutePolicyControl";

export function ChatGPTAccountSettings() {
  return <div className="integration-account-settings">
    <RoutePolicyControl policy="degradedRoutes" />
  </div>;
}
