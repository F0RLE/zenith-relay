import { useEffect, useRef, useState } from "react";
import type { AccountSummary, OAuthClientKind } from "../api/types";
import { OAuthDialog } from "../pages/connections/OAuthDialogs";
import { rememberSignInProxyId } from "../pages/connections/signInProxyPreference";
import { useRelayState } from "../state/RelayStateProvider";
import { useOAuthSignIn } from "./useOAuthSignIn";
import { relayCommands } from "../api/commands";

/** Sign-in and reauthentication; optional setup remains on the account card. */
export function useAccountSignIn() {
  const { mode } = useRelayState();
  const [proxyId, setProxyId] = useState<string | undefined>();
  const routeTarget = useRef<{ accountId: string; purpose: "select" | "quota"; attach?: boolean } | undefined>(undefined);
  const oauth = useOAuthSignIn(async (completed) => {
    setProxyId(undefined);
    const target = routeTarget.current;
    routeTarget.current = undefined;
    if (target && target.accountId !== completed.account.id) {
      if (target.purpose === "quota") await relayCommands.linkAccountQuotaReader(target.accountId, completed.account.id);
      else await relayCommands.selectAccountRoute(target.accountId, completed.account.id, target.attach ?? true);
    }
  }, true);

  useEffect(() => {
    setProxyId(undefined);
    routeTarget.current = undefined;
  }, [mode]);

  const start = () => {
    routeTarget.current = undefined;
    setProxyId(undefined);
    void oauth.start(false);
  };
  const reauthenticate = (account: AccountSummary, automatic = false) => {
    routeTarget.current = undefined;
    setProxyId(undefined);
    void oauth.start(automatic, account.id, undefined, undefined, automatic);
  };
  const reauthenticateRoute = (account: AccountSummary, saved: AccountSummary, attach: boolean) => {
    routeTarget.current = { accountId: account.id, purpose: "select", attach };
    setProxyId(undefined);
    void oauth.start(false, saved.id, undefined, saved.oauthClientKind);
  };
  const useProxy = (nextProxyId: string) => {
    rememberSignInProxyId(nextProxyId);
    setProxyId(nextProxyId);
    void oauth.start(true, undefined, nextProxyId, oauth.flow?.clientKind ?? "codex");
  };
  const useClient = (clientKind: OAuthClientKind) => {
    void oauth.start(false, undefined, proxyId, clientKind);
  };
  const startRoute = (account: AccountSummary, clientKind: OAuthClientKind, automatic = false, purpose: "select" | "quota" = "select") => {
    routeTarget.current = { accountId: account.id, purpose };
    setProxyId(undefined);
    void oauth.start(automatic, undefined, undefined, clientKind, automatic, automatic ? account.id : undefined);
  };
  const dialogs = oauth.flow ? <OAuthDialog
    flow={oauth.flow}
    loginDraft={oauth.loginDraft}
    notesAccountId={routeTarget.current?.accountId}
    starting={oauth.starting}
    onCancel={async () => { routeTarget.current = undefined; await oauth.cancel(); }}
    onUseProxy={oauth.flow.targetAccountId ? undefined : useProxy}
    onUseClient={oauth.flow.targetAccountId || routeTarget.current ? undefined : useClient}
  /> : null;

  return { start, startRoute, reauthenticate, reauthenticateRoute, dialogs };
}
