import { useTranslation } from "react-i18next";
import { relayCommands } from "../api/commands";
import type { AccountSummary, OAuthClientKind } from "../api/types";
import { accountMetadataPresentation, accountRouteConnections, accountRouteNames as names, preferredAccountRouteConnection, type AccountDisplayPlan } from "../accountRoutes";
import { useAccountSignIn } from "../hooks/useAccountSignIn";
import { activeRuntimeCandidateIds } from "../runtimeCandidateIndex";
import { useRelayState } from "../state/RelayStateProvider";
import { AccountBadges, OptionMenu } from "./Ui";

const kinds = Object.keys(names) as OAuthClientKind[];

export function AccountRouteBadges({ account, plan, nowMs }: { account: AccountSummary; plan: AccountDisplayPlan; nowMs: number }) {
  const { t, i18n } = useTranslation();
  const reference = plan.source.id !== account.id
    ? accountMetadataPresentation(plan.source, "plan", nowMs, t, i18n.language)
    : null;
  return <AccountBadges planType={plan.planType} oauthClientKind={account.oauthClientKind}
    unknown={t("common.unknown")} planHint={reference?.hint} planStale={reference?.stale ?? false}
    routeControl={<AccountRouteSelector account={account} />} />;
}

function AccountRouteSelector({ account }: { account: AccountSummary }) {
  const { t } = useTranslation();
  const { mode, runtime, perform, busy } = useRelayState();
  const signIn = useAccountSignIn();
  const selectedKind = account.oauthClientKind;
  if (mode !== "local") return <span className="account-client-badge">{selectedKind ? names[selectedKind] : t("common.unknown")}</span>;

  const connections = accountRouteConnections(account, runtime?.accounts ?? []);
  const connectionFor = (kind: OAuthClientKind) => preferredAccountRouteConnection(connections, kind);
  const order = runtime?.gateway.routingOrder;
  const activeIds = order ? activeRuntimeCandidateIds(order) : undefined;
  const active = activeIds != null && connections.some(({ id }) => activeIds.has(id));
  const disabled = Boolean(busy || active);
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
        const connection = existing ?? runtime?.accounts.find(({ id }) => id === saved);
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

  return <>
    <OptionMenu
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
    />
    {signIn.dialogs}
  </>;
}
