import { memo, useMemo } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { localAccountCardBoundaries } from "./localAccountTime";
import { needsLinkedQuota, quotaReferenceIsStale, quotaReferenceObservation } from "@shared/quota/accountQuotaReference";
import { AccountQuotaSignIn } from "@shared/accounts/AccountCardBody";
import { accountRouteMethods, accountSignInMethods, isAccountSignInMethod, quotaSignInOrder } from "@shared/accounts/sign-in/accountSignInMethods";
import { accountCardAccess } from "@shared/connections/connectionStatus";
import { visibleQuotaLimit } from "@shared/quota/quotaLimitControls";
import type { LocalAccount, LocalAccountInventory } from "@/api/accounts/localAccounts";
import { connectionActions } from "@shared/connections/connectionActions";
import { ConnectionCardFrame } from "@shared/connections/ConnectionCardFrame";
import { Download, FileText, LogIn, Network } from "@/components/Icons";
import { ResourceMenu, type ResourceAction } from "@/components/ResourceMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { ConnectionRefreshButton } from "../connections/ConnectionControls";
import { prepareLocalAccountSignInTab } from "./sign-in/LocalAccountSignIn";
import { localAccountQuota } from "./localAccountQuota";
import { localAccountStatus } from "./localAccountStatus";
import { localAccountSubscription } from "./localAccountSubscription";
import { OwnerAccountBody } from "./OwnerAccountBody";
import type { OwnerQuotaControl } from "./OwnerQuotaLimit";
import { localAccountValueInput } from "../pool/members/poolMemberPresentation";
import { AccountMembershipButton, AccountRouteMenu, PoolMemberEditButton, ResourceCardHeading } from "../connections/ResourceCardControls";
import { SelectionControl } from "@shared/ui/SelectionCheck";
import type { LocalAccountDialog } from "./LocalAccountConnections";
import type { useLocalAccountInventory } from "./useLocalAccountInventory";

export const LocalAccountCard = memo(function LocalAccountCard({ account, name, local, signInMethods, valuesVisible, open, checked, toggle,
  selectionId, selectionDisabled, focusFallback, active = true, editMember, poolView = false }: {
  account: LocalAccount; name: string; local: ReturnType<typeof useLocalAccountInventory>["card"]; valuesVisible: boolean;
  signInMethods: LocalAccountInventory["signInMethods"] | undefined;
  open: (dialog: LocalAccountDialog) => void; checked: boolean; toggle: (id: string) => void;
  selectionId: string; selectionDisabled?: boolean;
  focusFallback: () => void; active?: boolean; editMember?: boolean; poolView?: boolean;
}) {
  const { t, locale } = useLocale();
  const boundaries = useMemo(() => localAccountCardBoundaries(account), [account]);
  const now = useRelativeTimeClock([], active ? boundaries : []);
  const { canTrash, unavailable, changing, refreshing, probes, editing } = local;
  const probe = probes.get(account.id);
  const { plan, subscription } = localAccountSubscription(account, now);
  const route = accountSignInMethods[account.method];
  const observationState = localAccountQuota(account, now, probe === "pending");
  const { quota, reference, status, canRefreshQuota } = observationState;
  const { health, detail } = localAccountStatus(account, observationState, now);
  const statusText = health.label === "localAccounts.siwcQuotaWait" && account.siwc_retry_at_ms
    ? [t(health.label), t("localAccounts.siwcRetryAt", { time: new Intl.DateTimeFormat(locale, {
      dateStyle: "short", timeStyle: "medium",
    }).format(account.siwc_retry_at_ms) })].join(" · ") : t(health.label);
  const canRefresh = canRefreshQuota || account.pool_eligible;
  const reading = reference ?? { method: account.method, quota, subscriptionUntilMs: account.subscription_until_ms,
    failed: status === "failed" };
  const observation = quotaReferenceObservation(reading);
  const observedAt = observation?.observedAtMs;
  const formattedAt = useMemo(() => observedAt == null ? null
    : new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }).format(observedAt), [locale, observedAt]);
  const stale = quotaReferenceIsStale(reading, now, observation);
  const quotaReference = reading.method && (reference || stale) ? {
    hint: [t("localAccounts.quotaSource", { method: accountSignInMethods[reading.method] }),
      observedAt != null && observedAt <= now ? formattedAt : null,
    ].filter(Boolean).join(" · "),
    stale,
  } : undefined;
  const signIn = () => open({ kind: "signIn", target: account, takeInitialTab: prepareLocalAccountSignInTab() });
  const access = accountCardAccess(status, !!signInMethods?.includes(account.method) && !unavailable);
  // Local imports need their first login even when no authorization failed.
  const awaitingSignIn = !local.serverAccountSupply && account.state === "sign_in_required" && !account.last_error_code;
  const blocked = unavailable || changing || refreshing;
  const source = account.quota_limit_source;
  const sameQuotaSource = source?.method === observationState.source?.method;
  const quotaControls = account.quota_limit_controls?.flatMap((control): OwnerQuotaControl[] => {
    const visible = visibleQuotaLimit(control, sameQuotaSource, now);
    return visible ? [{
      ...visible, disabled: blocked,
      ...(source && { sourceKey: source.id }),
      save: limit => local.configure(account, {
        action: "quota_limit", window: control.window, basis_points: limit, expected_basis_points: control.basisPoints,
        ...(visible.fresh && source && { expected_quota_source: source.id }),
      }),
    }] : [];
  }) ?? [];
  const methods = account.methods && accountRouteMethods(account.method, signInMethods ?? [], account.methods);
  const actions: ResourceAction[] = local.credentials ? [{
    label: t("connections.notes"), icon: <FileText aria-hidden="true" />, dialog: true,
    run: () => open({ kind: "notes", target: account }),
  }] : [];
  if (access.signIn === "menu") actions.push({
    label: t("connections.signInAgain"), icon: <LogIn aria-hidden="true" />, dialog: true, disabled: blocked, run: signIn,
  });
  if (!local.serverAccountSupply) actions.push({
    label: t("localAccounts.proxyRoute", { route: account.proxy_endpoint?.replace(/^https?:\/\//, "") ?? t("sourceIntake.direct") }),
    icon: <Network aria-hidden="true" />, dialog: true, disabled: blocked, run: () => {
      local.clearWriteFailure();
      open({ kind: "proxy", target: account });
    },
  });
  if (local.allowTransfer && account.exportable) actions.push({
    label: t("localAccounts.export"), icon: <Download aria-hidden="true" />, dialog: true,
    run: () => open({ kind: "export", ids: [account.id] }),
  });
  actions.push({
    label: t(account.enabled ? "localAccounts.disable" : "localAccounts.enable"),
    icon: account.enabled ? connectionActions.pause : connectionActions.resume, disabled: blocked,
    run: () => { void local.configure(account, { action: "enabled", enabled: !account.enabled }); },
  });
  if (canTrash) actions.push({
    label: t("connections.moveToTrash"), icon: connectionActions.trash, danger: true, disabled: blocked,
    run: trigger => {
      void local.trash(account).then(moved => {
        if (moved && document.activeElement === trigger) focusFallback();
      });
    },
  });
  const signInAction = access.signIn === "inline"
    ? <button type="button" className="account-quota-refresh-state requires_reauth is-action"
      aria-haspopup="dialog" disabled={blocked} onClick={signIn}>
      <LogIn aria-hidden="true" /><span>{t("connections.signInAgain")}</span>
    </button>
    : undefined;
  const quotaMethods = signInMethods && access.showQuota && !reference && !canRefreshQuota && account.state === "connected"
    && needsLinkedQuota(account.method, account.quota)
    ? quotaSignInOrder.filter(method => account.quota_sign_in_methods?.includes(method) && signInMethods.includes(method)) : [];
  const quotaAction = quotaMethods.length > 0 ? <AccountQuotaSignIn title={t("localAccounts.quotaSignIn")}
    disabled={blocked} options={quotaMethods.map(method => {
      const saved = !!account.methods?.includes(method);
      return {
        method, saved,
        label: t(saved ? "localAccounts.signInAgainWith" : "localAccounts.continueWithMethod", { method: accountSignInMethods[method] }),
        start: () => open({ kind: "signIn", target: account, attachMethod: method, quotaOnly: true, takeInitialTab: prepareLocalAccountSignInTab() }),
      };
    })} /> : undefined;
  const showMembership = account.in_pool || account.pool_eligible;
  const membershipHint = account.in_pool && !account.models_ready && account.state === "connected"
    ? t("localAccounts.modelsPending") : undefined;
  return <ConnectionCardFrame className="owner-resource-card local-account-card" aria-label={name} data-kind="account"
    data-selected={checked || undefined} data-status={health.tone} data-in-pool={account.in_pool}
    footerClass="owner-resource-footer"
    heading={<ResourceCardHeading name={name} tone={health.tone} status={statusText}
      statusActionLabel={detail ? t("localAccounts.statusDetails", { status: t(health.label) }) : undefined}
      onStatus={detail ? () => open({ kind: "status", target: account, detail, focusFallback }) : undefined}
      meta={<>{plan && <span className="owner-account-plan">{plan}</span>}
        {methods && methods.length > 1 ? <AccountRouteMenu value={account.method} disabled={blocked}
          options={methods.map(method => ({
            value: method, label: accountSignInMethods[method],
            ...(!account.methods?.includes(method) && { detail: t("localAccounts.connectMethod") }),
          }))}
          onChange={method => {
            if (blocked || !isAccountSignInMethod(method) || !methods.includes(method) || method === account.method) return;
            void local.selectRoute(account, method, signInMethods?.includes(method)
              ? () => open({ kind: "signIn", target: account, attachMethod: method }) : undefined);
          }} /> : <span className="owner-account-route">{route}</span>}</>}
      actions={<>
        {!unavailable && <ResourceMenu name={name} active={active} actions={actions} />}
        <SelectionControl label={t("connections.select", { name })}
          checked={checked} disabled={unavailable || selectionDisabled === true} onChange={() => toggle(selectionId)} />
      </>} />}
    actions={(showMembership || canRefresh || editMember) && <>
      {showMembership && <AccountMembershipButton inPool={account.in_pool} disabled={blocked} description={membershipHint} onClick={trigger => {
        void local.setMembership([account], !account.in_pool).then(saved => {
          if (saved && poolView && account.in_pool && document.activeElement === trigger) focusFallback();
        });
      }} />}
      {canRefresh && <ConnectionRefreshButton
        label="localAccounts.refresh"
        refresh={{ run: () => { void local.configure(account, { action: "refresh" }); },
          disabled: unavailable || editing || refreshing, pending: probe === "pending",
          failure: probe === "failed" ? "localAccounts.refreshFailed" : undefined }} />}
      {editMember && <PoolMemberEditButton name={name} onClick={unavailable ? undefined : () => open({ kind: "member", target: account })} />}
    </>}>
    <OwnerAccountBody nowMs={now} active={active} renewingToken={account.token_renewing === true} valuesVisible={valuesVisible} emptyQuotaAction={signInAction ?? quotaAction}
      emptyQuotaLabel={awaitingSignIn ? t("localAccounts.signInRequired") : undefined}
      quotaReference={quotaReference} quotaControls={quotaControls}
      subscriptionReference={subscription.method ? { method: subscription.method, observedAtMs: subscription.updatedAtMs } : undefined}
      editCost={editMember && !blocked && account.economics?.purchase_cost_micro_usd === null
        ? () => open({ kind: "member", target: account, focusCost: true }) : undefined}
      account={{ ...localAccountValueInput(account, now, observationState), plan, route, quota, subscriptionUntilMs: subscription.activeUntilMs,
        methods: account.economics?.methods,
        ...(account.state === "connected" && (account.expires_at_ms !== null || account.token_renewing)
          && { tokenExpiresAtMs: account.expires_at_ms }),
      }} />
    {account.note && <p className="local-account-note"><FileText aria-hidden="true" />{account.note}</p>}
  </ConnectionCardFrame>;
}, (before, after) => sameRowProps(before, after, ["account", "signInMethods"]));
