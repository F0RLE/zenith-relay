import { createContext, useContext, useMemo, useSyncExternalStore, type ReactNode } from "react";
import { useRowAction } from "@shared/hooks/useRowAction";
import type { useCardRefreshes } from "@shared/accounts/useCardRefreshes";
import type {
  LocalUsagePage,
  PageId,
  ProfileActivation,
  RelayMode,
  UsageQuery,
  RuntimeSnapshot,
} from "../api/types";
import type { Feedback, PerformOptions } from "./relayOperationModel";
import type { UsageLoadOptions } from "./useRelayUsage";
import type { useRuntimeEvents } from "./useRuntimeEvents";

export type { Feedback, PerformOptions } from "./relayOperationModel";

export type RelayContextValue = {
  mode: RelayMode;
  setMode: (mode: RelayMode) => void;
  page: PageId;
  setPage: (page: PageId) => void;
  runtime: RuntimeSnapshot | null;
  /** True only after an authoritative read, never after display-cache restore. */
  runtimeReady: boolean;
  runtimeStale: boolean;
  runtimeRevision: number;
  accountIdentitiesVisible: boolean;
  accountIdentitiesBusy: boolean;
  canRevealAccountIdentities: boolean;
  setAccountIdentitiesVisible: (visible: boolean) => void;
  accountValueVisible: boolean;
  setAccountValueVisible: (visible: boolean) => void;
  accountDisplayName: (accountId?: string | null, fallbackLabel?: string | null) => string | null;
  loading: boolean;
  busy: string | null;
  cardRefreshes: ReturnType<typeof useCardRefreshes>["states"];
  feedback: Feedback;
  poolConnectionFailed: boolean;
  refresh: (force?: boolean) => Promise<void>;
  perform: (operationId: string, work: () => Promise<unknown>, successKey?: string, options?: PerformOptions) => Promise<boolean>;
  activateCodexProfile: (
    profileId: string,
    work: () => Promise<ProfileActivation>,
    launchAfter?: boolean,
    afterConfirmation?: () => Promise<boolean>,
  ) => Promise<boolean>;
  clearFeedback: () => void;
  theme: "system" | "light" | "dark";
  setTheme: (theme: "system" | "light" | "dark", origin?: Element) => void;
  profileSwitchBackupPrompt: boolean;
  setProfileSwitchBackupPrompt: (enabled: boolean) => void;
  launchApplicationAfterConnect: boolean;
  setLaunchApplicationAfterConnect: (enabled: boolean) => void;
  codexPoolOauthSelection: string;
  setCodexPoolOauthSelection: (selection: string) => void;
  codexBackgroundTasksEnabled: boolean;
  setCodexBackgroundTasksEnabled: (enabled: boolean) => Promise<boolean>;
  codexWebsocketsEnabled: boolean;
  setCodexWebsocketsEnabled: (enabled: boolean) => Promise<boolean>;
  routeRecoveryEnabled: boolean;
  setRouteRecoveryEnabled: (enabled: boolean) => Promise<boolean>;
};

export type RelayUsageContextValue = {
  localUsagePage: LocalUsagePage | null;
  localUsageQueryKey: string | null;
  getCachedLocalUsage: (query: UsageQuery) => LocalUsagePage | null;
  loadLocalUsage: (query: UsageQuery, options?: UsageLoadOptions) => Promise<LocalUsagePage>;
  invalidateLocalUsage: () => Promise<void>;
  reports: ReturnType<typeof useRuntimeEvents>;
};

export const RelayContext = createContext<RelayContextValue | null>(null);
// Cards render their own route group. Only user actions such as attaching a
// different connection or expanding a removal need the entire inventory.
type AccountCardState = Pick<RelayContextValue, "mode" | "busy" | "cardRefreshes" | "runtimeReady" | "perform" | "refresh"
  | "activateCodexProfile" | "accountIdentitiesVisible" | "accountValueVisible"> & {
  codexTextModelsEnabled: boolean;
  accountsForAction: () => RuntimeSnapshot["accounts"];
};
const AccountCardContext = createContext<AccountCardState | null>(null);
const LastActivityMemberContext = createContext<string | null>(null);
const RelayUsageContext = createContext<RelayUsageContextValue | null>(null);

export function RelayStateContexts({
  contextValue,
  lastActivityMemberKey,
  usage,
  children,
}: {
  contextValue: RelayContextValue;
  lastActivityMemberKey: string | null;
  usage: RelayUsageContextValue;
  children: ReactNode;
}) {
  const { mode, busy, cardRefreshes, runtimeReady, perform, refresh, activateCodexProfile, accountIdentitiesVisible, accountValueVisible, runtime } = contextValue;
  const codexTextModelsEnabled = !!runtime?.gateway.codexTextModelsEnabled;
  const accountsForAction = useRowAction(() => runtime?.accounts ?? []);
  const cards = useMemo<AccountCardState>(() => ({
    mode, busy, cardRefreshes, runtimeReady, perform, refresh, activateCodexProfile, accountIdentitiesVisible, accountValueVisible,
    codexTextModelsEnabled, accountsForAction,
  }), [mode, busy, cardRefreshes, runtimeReady, perform, refresh, activateCodexProfile, accountIdentitiesVisible, accountValueVisible,
    codexTextModelsEnabled, accountsForAction]);
  return <RelayContext.Provider value={contextValue}>
    <LastActivityMemberContext.Provider value={lastActivityMemberKey}>
      <AccountCardContext.Provider value={cards}>
        <RelayUsageContext.Provider value={usage}>{children}</RelayUsageContext.Provider>
      </AccountCardContext.Provider>
    </LastActivityMemberContext.Provider>
  </RelayContext.Provider>;
}

export function useAccountCardState() {
  const state = useContext(AccountCardContext);
  if (!state) throw new Error("RelayStateProvider is missing");
  return state;
}

export function useRelayState() {
  const relayState = useContext(RelayContext);
  if (!relayState) throw new Error("RelayStateProvider is missing");
  return relayState;
}

export function useLastActivityMemberKey() {
  return useContext(LastActivityMemberContext);
}

export function useRelayUsageContext(page: keyof RelayUsageContextValue["reports"]) {
  const usageContext = useContext(RelayUsageContext);
  if (!usageContext) throw new Error("RelayStateProvider is missing");
  const { subscribe, snapshot } = usageContext.reports[page];
  const usageRevision = useSyncExternalStore(subscribe, snapshot);
  return { ...usageContext, usageRevision };
}
