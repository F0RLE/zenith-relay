import { createContext, lazy, Suspense, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import type { AccountSummary, OAuthClientKind } from "../api/types";
import { accountSignInMethodIds, connectorSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { rememberSignInProxyId } from "../pages/connections/signInProxyPreference";
import { useRelayState } from "../state/relayStateContext";
import { useOAuthSignIn } from "./useOAuthSignIn";
import { relayCommands } from "../api/commands";
import { isCodexOauthAccountEligible } from "../accountStatus";

type QuotaTarget = { accountId: string; readerId: string | undefined };
type SignInDraft = { method: OAuthClientKind; quota?: QuotaTarget | undefined };
type AccountSignInActions = {
  active: boolean;
  methods: readonly OAuthClientKind[];
  networkOnline: boolean;
  start: (method?: OAuthClientKind, quota?: QuotaTarget) => void;
  startRoute: (account: AccountSummary, clientKind: OAuthClientKind, automatic?: boolean) => void;
  reauthenticate: (account: AccountSummary, automatic?: boolean) => void;
  reauthenticateRoute: (account: AccountSummary, saved: AccountSummary, attach: boolean) => void;
};
const AccountSignInContext = createContext<AccountSignInActions | null>(null);
const OAuthDialog = lazy(async () => ({
  default: (await import("../pages/connections/OAuthDialogs")).OAuthDialog,
}));

function observeNetworkStatus(onChange: () => void) {
  const controller = new AbortController();
  const { signal } = controller;
  window.addEventListener("online", onChange, { signal });
  window.addEventListener("offline", onChange, { signal });
  return () => controller.abort();
}

const readNetworkOnline = () => navigator.onLine;

export function useAccountSignIn() {
  const signIn = useContext(AccountSignInContext);
  if (!signIn) throw new Error("AccountSignInProvider is missing");
  return signIn;
}

/** The optional app identity is independent of the account serving requests. */
export function useCodexPoolLogin({ runtime, codexPoolOauthSelection, activateCodexProfile }: ReturnType<typeof useRelayState>) {
  const signIn = useAccountSignIn();
  const selected = runtime?.accounts.find(account => account.id === codexPoolOauthSelection && isCodexOauthAccountEligible(account));
  const importId = selected && !selected.gatewayBindingAvailable ? selected.id : undefined;
  const [match, setMatch] = useState<boolean>();
  const pending = useRef<Promise<boolean> | null>(null);
  useEffect(() => {
    if (!importId) return;
    const onFocus = () => {
      setMatch(undefined);
      const request = relayCommands.codexLoginMatchesImport(importId).catch(() => false);
      pending.current = request;
      void request.then(matches => {
        if (pending.current === request) setMatch(matches);
      });
    };
    onFocus();
    window.addEventListener("focus", onFocus);
    return () => {
      pending.current = null;
      window.removeEventListener("focus", onFocus);
    };
  }, [importId]);
  const checking = !!importId && match === undefined;
  const current = codexPoolOauthSelection === "current" || (!!importId && match);
  const renewable = selected?.credentialDiagnostics?.hasRefreshToken;
  const needsLogin = !!importId && match === false && !renewable;
  const unavailable = !selected && !current && codexPoolOauthSelection !== "none";
  return {
    needsLogin, current, unavailable, checking,
    async connect(operation: string, launch: boolean, start?: () => Promise<boolean>) {
      if (unavailable) return false;
      let matchingImport: string | undefined;
      if (importId && selected) {
        const request = pending.current;
        const matches = await request;
        if (!request || request !== pending.current) return false;
        if (matches) matchingImport = importId;
        else if (!renewable) return signIn.reauthenticate(selected);
      }
      return activateCodexProfile(operation, () => relayCommands.attachCodexGateway(codexPoolOauthSelection, matchingImport), launch, start);
    },
  };
}

/** A live attempt outlasts the card, quota state and page that opened it. */
export function AccountSignInProvider({ children }: { children: ReactNode }) {
  const { mode, runtime } = useRelayState();
  const capabilities = runtime?.capabilities;
  const methods = useMemo(() => !capabilities ? [] : capabilities.accountConnectors === undefined
    ? accountSignInMethodIds : connectorSignInMethods(capabilities.accountConnectors), [capabilities]);
  const networkOnline = useSyncExternalStore(observeNetworkStatus, readNetworkOnline);
  const previousMode = useRef(mode);
  const [draft, setDraft] = useState<SignInDraft>();
  const [proxyId, setProxyId] = useState<string | undefined>();
  const routeTarget = useRef<{ accountId: string; attach: boolean } | undefined>(undefined);
  const oauth = useOAuthSignIn(async (completed) => {
    setDraft(undefined);
    setProxyId(undefined);
    const target = routeTarget.current;
    routeTarget.current = undefined;
    // A saved reader is reauthenticated in place; only a new reader needs linking.
    const quota = draft?.quota;
    if (quota && !quota.readerId && quota.accountId !== completed.account.id) {
      await relayCommands.linkAccountQuotaReader(quota.accountId, completed.account.id);
    } else if (target && target.accountId !== completed.account.id) {
      await relayCommands.selectAccountRoute(target.accountId, completed.account.id, target.attach);
    }
  });
  const { start: startAttempt, cancel } = oauth;
  const active = Boolean(oauth.flow || oauth.starting || draft);
  const targetAccountId = oauth.flow?.targetAccountId ?? draft?.quota?.readerId;
  const routeAccountId = targetAccountId ? undefined : draft?.quota?.accountId ?? routeTarget.current?.accountId;

  useEffect(() => {
    if (previousMode.current === mode) return;
    previousMode.current = mode;
    setDraft(undefined);
    setProxyId(undefined);
    routeTarget.current = undefined;
    void cancel();
  }, [mode, cancel]);

  const actions = useMemo<AccountSignInActions>(() => {
    function prepare(method: OAuthClientKind | undefined, route?: typeof routeTarget.current): method is OAuthClientKind {
      if (active || !method || !methods.includes(method)) return false;
      routeTarget.current = route;
      setProxyId(undefined);
      return true;
    }
    return {
      active, methods, networkOnline,
      start(method = methods[0], quota) {
        if (prepare(method)) setDraft({ method, quota });
      },
      reauthenticate({ id, oauthClientKind }, automatic = false) {
        if (prepare(oauthClientKind)) void startAttempt(automatic, id, undefined, oauthClientKind, automatic);
      },
      reauthenticateRoute(account, saved, attach) {
        if (prepare(saved.oauthClientKind, { accountId: account.id, attach })) {
          void startAttempt(false, saved.id, undefined, saved.oauthClientKind);
        }
      },
      startRoute(account, clientKind, automatic = false) {
        if (prepare(clientKind, { accountId: account.id, attach: true })) {
          void startAttempt(automatic, undefined, undefined, clientKind, automatic, account.id);
        }
      },
    };
  // A new runtime snapshot can advertise the same ordered connector IDs.
  }, [active, methods.join(":"), networkOnline, startAttempt]);

  const useProxy = (nextProxyId: string) => {
    if (!routeAccountId) rememberSignInProxyId(nextProxyId);
    setProxyId(nextProxyId);
    const method = draft?.method ?? oauth.flow?.clientKind;
    if (method && methods.includes(method)) void startAttempt(true, undefined, nextProxyId, method, false, routeAccountId, draft?.quota?.accountId);
  };
  const useClient = (clientKind: OAuthClientKind) => {
    setDraft({ method: clientKind });
    if (oauth.flow) void cancel(true);
  };
  return <AccountSignInContext.Provider value={actions}>
    {children}
    {mode === "local" && (oauth.flow || draft) ? <Suspense fallback={null}>
      <OAuthDialog
        flow={oauth.flow}
        methods={methods}
        draftMethod={draft?.method}
        loginDraft={oauth.loginDraft}
        targetAccountId={targetAccountId}
        notesAccountId={draft?.quota?.accountId ?? routeTarget.current?.accountId}
        starting={oauth.starting}
        onCancel={(denied) => {
          if (!cancel(false, denied)) return;
          setDraft(undefined);
          routeTarget.current = undefined;
        }}
        onStart={draft && methods.includes(draft.method) ? () => startAttempt(false, draft.quota?.readerId, proxyId, draft.method, false, routeAccountId, draft.quota?.accountId) : undefined}
        onUseProxy={targetAccountId ? undefined : useProxy}
        onUseClient={draft && !draft.quota ? useClient : undefined}
      />
    </Suspense> : null}
  </AccountSignInContext.Provider>;
}
