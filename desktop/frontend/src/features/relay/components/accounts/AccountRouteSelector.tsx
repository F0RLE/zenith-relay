import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { AccountSummary, OAuthClientKind, RuntimeSnapshot } from "@/features/relay/api/types";
import { accountMetadataPresentation, accountRouteGroup, accountRouteNames as names, preferredAccountRouteConnection, type AccountDisplayPlan } from "@/features/relay/accountRoutes";
import { useAccountSignIn } from "@/features/relay/hooks/useAccountSignIn";
import { indexRuntimeCandidates } from "@/features/relay/runtimeCandidateIndex";
import { poolMemberKey } from "@shared/pool/poolRotation";
import { accountRouteMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { useAccountCardState } from "@/features/relay/state/relayStateContext";
import { AccountBadges, OptionMenu } from "../Ui";

export function accountCardRoutes(account: AccountSummary, runtime: RuntimeSnapshot | null) {
  const routes = accountRouteGroup(account, runtime?.accounts ?? []);
  const index = indexRuntimeCandidates(runtime?.gateway.routingOrder);
  const routeBusy = routes.some(({ id }) => index.isBusy(poolMemberKey({ kind: "account", id })));
  return { routes, routeBusy };
}

type AccountRoutes = ReturnType<typeof accountCardRoutes> & { account: AccountSummary };

export function AccountRouteBadges({ account, plan, nowMs, routes, routeBusy }: AccountRoutes & { plan: AccountDisplayPlan; nowMs: number }) {
  const { t, i18n } = useTranslation();
  const reference = plan.source.id !== account.id
    ? accountMetadataPresentation(plan.source, "plan", nowMs, t, i18n.language)
    : null;
  return <AccountBadges planType={plan.planType} oauthClientKind={account.oauthClientKind}
    unknown={t("common.unknown")} planHint={reference?.hint} planStale={reference?.stale ?? false}
    routeControl={<AccountRouteSelector account={account} routes={routes} routeBusy={routeBusy} />} />;
}

function AccountRouteSelector({ account, routes: connections, routeBusy: active }: AccountRoutes) {
  const { t } = useTranslation();
  const { mode, accountsForAction, perform, busy, cardRefreshes } = useAccountCardState();
  const signIn = useAccountSignIn();
  const selectedKind = account.oauthClientKind;
  if (mode !== "local") return <span className="account-client-badge">{selectedKind ? names[selectedKind] : t("common.unknown")}</span>;

  const kinds = accountRouteMethods(selectedKind, signIn.methods, connections.flatMap(row => row.oauthClientKind ?? []));
  const connectionFor = (kind: OAuthClientKind) => preferredAccountRouteConnection(connections, kind);
  const disabled = Boolean(busy || active || signIn.active || cardRefreshes.get(account.id) === "pending");
  const canAttach = account.secretAvailable && !account.recoveryRequired;

  const choose = async (value: string) => {
    const kind = kinds.find((candidate) => candidate === value);
    if (disabled || !kind || kind === selectedKind) return;
    const existing = connectionFor(kind);
    if (!existing && !canAttach) return;
    let saved = existing?.id;
    let reauth: AccountSummary | undefined;
    const selected = await perform(
      `account-route-${account.id}`,
      async () => {
        saved ??= (await relayCommands.accountRouteCandidates(account.id, kind))[0];
        const connection = existing ?? accountsForAction().find(({ id }) => id === saved);
        if (connection?.authState.state === "requires_reauth" && connection.authState.reason === "imported_connection"
          && connection.secretAvailable && !connection.recoveryRequired) {
          reauth = connection;
        } else if (saved) {
          await relayCommands.selectAccountRoute(account.id, saved, !existing);
        }
      },
      undefined, { backgroundRefresh: true },
    );
    if (selected && reauth) signIn.reauthenticateRoute(account, reauth, !existing);
    else if (selected && !saved) signIn.startRoute(account, kind, kind !== "siwc");
  };

  return <OptionMenu
    className="account-route-selector"
    label={t(active ? "accounts.routes.busy" : "accounts.routes.select")}
    value={selectedKind ?? "unknown"}
    disabled={disabled}
    align="start"
    fitContent
    options={[
      ...(selectedKind ? [] : [{ value: "unknown", label: t("common.unknown") }]),
      ...kinds.flatMap((kind) => {
        const saved = connectionFor(kind);
        return kind === selectedKind || saved || canAttach
          ? [{ value: kind, label: saved ? names[kind] : `${names[kind]} · ${t("accounts.routes.connect")}`, shortLabel: names[kind] }]
          : [];
      }),
    ]}
    onChange={choose}
  />;
}
