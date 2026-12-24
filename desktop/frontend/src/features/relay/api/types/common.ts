export type RelayMode = "local" | "hosted";
export type PageId = "overview" | "connections" | "pool" | "integrations" | "usage" | "profiles" | "settings" | "help";
export type { DefaultServiceTier } from "@shared/quota/quota";
export type ToolPolicyMode = "pass_through" | "automatic";
export type ToolPolicy = {
  mode: ToolPolicyMode;
};
export type ObservedServiceTier = string;
export type { OperationalStatus } from "@shared/connections/connectionStatus";
