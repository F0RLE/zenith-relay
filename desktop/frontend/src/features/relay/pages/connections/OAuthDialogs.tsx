import { Suspense, useCallback, useEffect, useId, useRef, useState } from "react";
import { ArrowRight, CircleHelp, ExternalLink, Loader, Lock, Network, ShieldAlert, Trash } from "@shared/ui/Icons";
import { FailureDetails, FailureNotice } from "@shared/ui/FailureNotice";
import { useTranslation } from "react-i18next";
import { AccountSignInCountdown, AccountSignInNotes, AccountSignInWorkspace } from "@shared/accounts/sign-in/AccountSignInWorkspace";
import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { useAccountSignInNotesPreference } from "@shared/accounts/sign-in/useAccountSignInNotesPreference";
import type { SignInNotesDraft } from "@/features/relay/accountLoginDraft";
import { relayCommands } from "@/features/relay/api/commands";
import type { OAuthClientKind, OAuthFlow, ProxyPoolEntry, SignInNetwork } from "@/features/relay/api/types";
import { Button, Dialog, IconButton } from "@/features/relay/components/Ui";
import { AccountLoginNotes } from "@/features/relay/components/accounts/AccountLoginNotes";
import { HelpTopicDialog } from "@/features/relay/help/loadHelp";
import type { SignInAttempt } from "@/features/relay/hooks/useOAuthSignIn";
import { secondsUntil, useRelativeTimeClock } from "@shared/hooks/useRelativeTimeClock";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { ProxyPoolReadNotice, ProxyPoolRetryButton } from "@/features/relay/components/ProxyPoolReadNotice";
import { ProxyRouteChoice } from "@shared/proxies/ProxyRouteChoice";
import { proxyCountryName } from "./proxies/proxyStorageModel";
import { isHttpProxyEndpoint, rememberedSignInProxyId } from "./signInProxyPreference";
import { OAuthPage } from "./OAuthPage";

export function OAuthDialog({ flow, methods, draftMethod, targetAccountId, notesAccountId, loginDraft, onCancel, onStart, onUseProxy, onUseClient, starting = false }: {
  flow: SignInAttempt | null;
  methods: readonly OAuthClientKind[];
  draftMethod?: OAuthClientKind | undefined;
  targetAccountId: string | undefined;
  notesAccountId?: string | undefined;
  loginDraft: SignInNotesDraft;
  onCancel: (moveToTrash?: OAuthFlow) => void;
  onStart?: (() => Promise<OAuthFlow | undefined>) | undefined;
  onUseProxy?: ((proxyId: string) => void) | undefined;
  onUseClient?: ((clientKind: OAuthClientKind) => void) | undefined;
  starting?: boolean;
}) {
  const { t } = useTranslation();
  const { busy, perform, runtime, runtimeReady, runtimeStale } = useRelayState();
  const [reopenAt, setReopenAt] = useState(0);
  const [startFailed, setStartFailed] = useState(false);
  const notesPreference = useAccountSignInNotesPreference();
  const [proxyDialog, setProxyDialog] = useState<{ entries: ProxyPoolEntry[]; failed: boolean } | null>(null);
  const [checkingProxies, setCheckingProxies] = useState(false);
  const proxyRequest = useRef<object | null>(null);
  const [helpOpen, setHelpOpen] = useState(false);
  const [page, setPage] = useState<{ loginId: string; state: "opened" | "ready" | "failed" }>();
  const pageState = page && page.loginId === flow?.loginId ? page.state : flow?.pageState ?? "closed";
  const pageReady = pageState === "ready";
  const actionPending = useRef(false);
  const now = useRelativeTimeClock([flow?.expiresAtMs, reopenAt || null]);
  const secondsRemaining = flow ? secondsUntil(flow.expiresAtMs, Math.max(now, Date.now())) : undefined;
  const reopenIn = secondsUntil(reopenAt, now);
  const callbackReceived = flow?.status === "callback_received" || busy === "oauth-complete";
  const completionLabel = flow?.diagnostic ? t(`accounts.oauthStage.${flow.diagnostic.stage}`) : t("accounts.completingSignIn");
  const failureStatus = starting ? null : flow?.status === "callback_rejected" || flow?.status === "expired" || flow?.status === "failed"
    ? flow.status
    : secondsRemaining === 0 && !callbackReceived ? "expired" : null;
  const failure = failureStatus && flow?.diagnostic?.reason ? flow.diagnostic : undefined;
  const flowUnavailable = Boolean(flow && (secondsRemaining === 0 || flow.status !== "pending"));
  const pageIssue = !starting && !flowUnavailable && flow?.signInPage?.issue;
  const openFailed = !starting && !pageIssue && !flowUnavailable && (flow ? pageState === "failed" : startFailed);
  const embedded = flow?.embedded ?? (runtime?.platform === "windows");
  const pageOpened = pageReady || pageState === "opened";
  const showPage = flow?.embedded && pageOpened && !flowUnavailable;
  const closeLocked = starting || busy?.startsWith("oauth-");
  const reauthentication = Boolean(targetAccountId);
  // A saved reader uses its own route. Only a new method starts on the source card.
  const connectionId = targetAccountId ?? notesAccountId;
  const connection = connectionId && runtimeReady && !runtimeStale
    ? runtime?.accounts.find(account => account.id === connectionId) : undefined;
  const viaProxy = connection?.secretAvailable && connection.proxyAvailable && (connection.proxyMode === "account"
    || (connection.proxyMode === "common" && runtime?.gateway.commonProxyConfigured && runtime.gateway.commonProxyAvailable));
  const proxyBlocked = closeLocked || flowUnavailable || viaProxy || pageIssue || openFailed;
  const previousProxyId = () => connectionId ? null : rememberedSignInProxyId();
  const clientKind = flow?.clientKind ?? draftMethod ?? "codex";
  const closeProxyDialog = useCallback(() => {
    proxyRequest.current = null;
    setCheckingProxies(false);
    setProxyDialog(null);
  }, []);
  const requestClose = () => {
    if (closeLocked || actionPending.current) return;
    closeProxyDialog();
    onCancel();
  };
  const handleSignInLink = async () => {
    if (flowUnavailable || closeLocked || actionPending.current || checkingProxies || reopenIn > 0) return;
    actionPending.current = true;
    try {
      if (!flow) setStartFailed(false);
      const active = flow ?? await onStart?.();
      if (!active) return setStartFailed(true);
      // A denial or callback can arrive before the start command returns.
      if (active.status !== "pending" || active.signInPage?.issue) return;
      const opened = await perform("oauth-reopen", () => relayCommands.resumeOAuth(active.loginId, active.embedded), undefined, { backgroundRefresh: true });
      if (active.embedded && !pageReady && (opened || pageState === "closed")) {
        setPage({ loginId: active.loginId, state: opened ? "opened" : "failed" });
      } else if (opened && !active.embedded) {
        setReopenAt(Date.now() + 3_000);
      }
    } finally {
      actionPending.current = false;
    }
  };
  useEffect(() => {
    const loginId = flow?.loginId;
    return () => {
      proxyRequest.current = null;
      if (loginId) {
        setReopenAt(0);
        closeProxyDialog();
      }
    };
  }, [flow?.loginId, closeProxyDialog]);
  useEffect(() => {
    if (proxyBlocked) closeProxyDialog();
    if (flowUnavailable || pageIssue || openFailed) setHelpOpen(false);
  }, [proxyBlocked, flowUnavailable, pageIssue, openFailed, closeProxyDialog]);
  const selectProxy = async (intent: "open" | "repeat" | "retry") => {
    if (!onUseProxy || proxyBlocked || actionPending.current || proxyRequest.current) return;
    const request = {};
    proxyRequest.current = request;
    if (intent !== "retry") setCheckingProxies(true);
    try {
      const { entries } = await relayCommands.getProxyPool();
      if (proxyRequest.current !== request || (flow && Date.now() >= flow.expiresAtMs)) return;
      if (intent !== "retry") {
        const compatible = entries.filter((entry) => isHttpProxyEndpoint(entry.endpoint));
        const previous = intent === "repeat" ? previousProxyId() : null;
        const remembered = compatible.find((entry) => entry.id === previous);
        const selected = remembered ?? (compatible.length === 1 ? compatible[0] : undefined);
        if (selected) {
          onUseProxy(selected.id);
          return;
        }
      }
      setProxyDialog({ entries, failed: false });
    } catch {
      if (proxyRequest.current === request) setProxyDialog({ entries: [], failed: true });
    } finally {
      if (proxyRequest.current === request) {
        proxyRequest.current = null;
        setCheckingProxies(false);
      }
    }
  };
  if (callbackReceived) return <Dialog
    className="sign-in-dialog oauth-completing"
    title={t("accounts.completingSignIn")}
    onClose={() => undefined}
  >
    <div className="oauth-completing-status" role="status">
      <Loader className="spin" />
      <span>{completionLabel}</span>
    </div>
  </Dialog>;
  const showMethodChoice = Boolean(onUseClient && !reauthentication);
  const firstOpen = !flow?.automaticLogin && !pageOpened && !reopenAt;
  const openLabel = !showMethodChoice && firstOpen
    ? t(viaProxy ? "accounts.openSignInWithMethodAndProxy" : "accounts.openSignInWithMethod", { method: accountSignInMethods[clientKind] })
    : embedded
    ? t(flow?.automaticLogin ? "accounts.signInManually" : pageReady && !starting ? "accounts.focusSignInPage" : "accounts.openSignInPage")
    : reopenIn > 0 ? t("accounts.reopenSignInCooldown", { count: reopenIn }) : t(reopenAt ? "accounts.reopenSignIn" : "accounts.openSignIn");
  const openButton = (
    <Button
      variant="primary"
      icon={embedded ? <ArrowRight aria-hidden /> : <ExternalLink aria-hidden />}
      busy={busy === "oauth-reopen"}
      disabled={flowUnavailable || closeLocked || checkingProxies || reopenIn > 0 || !methods.includes(clientKind)}
      onClick={() => void handleSignInLink()}
    >{openLabel}</Button>
  );
  const proxyChooser = proxyDialog && onUseProxy && !proxyBlocked ? (
    <SignInProxyDialog
      proxyEntries={proxyDialog.entries}
      failed={proxyDialog.failed}
      initialProxyId={previousProxyId()}
      onClose={closeProxyDialog}
      onRetry={() => selectProxy("retry")}
      onConfirm={(proxyId) => {
        closeProxyDialog();
        if (!actionPending.current) onUseProxy(proxyId);
      }}
    />
  ) : null;
  if (failureStatus || pageIssue || openFailed) {
    const target = pageIssue && runtimeReady && !runtimeStale && flow?.targetAccountId && runtime?.accounts.find(account =>
      account.id === flow.targetAccountId && (account.oauthClientKind ?? "codex") === flow.clientKind);
    const detail = flow?.completionError;
    const issue = pageIssue || (detail?.reason === "card_identity_unconfirmed" ? detail.reason
      : detail?.code === "invalid_state" && detail.status ? "token_endpoint_rejected"
      : failure?.reason ?? detail?.code);
    const title = t(pageIssue ? `accounts.oauthHeading.${pageIssue}` : "accounts.signInFailed");
    const message = issue && (pageIssue || failureStatus === "failed")
      ? t(`accounts.oauthIssue.${issue}`, { defaultValue: t("accounts.oauthStatus.failed") })
      : failureStatus ? t(`accounts.oauthStatus.${failureStatus}`) : t("accounts.signInPageUnavailable");
    const failureDialog = <Dialog
      className="relay-editor-dialog oauth-failure"
      title={title}
      onClose={requestClose}
      closeOnBackdrop={false}
      footer={<>
        {target && <Button variant="danger" icon={<Trash />} disabled={Boolean(busy)}
          onClick={() => onCancel(flow)}>{t("trash.move")}</Button>}
        <Button variant={openFailed ? "secondary" : "primary"} disabled={closeLocked} onClick={requestClose}>{t("common.close")}</Button>
        {openFailed && openButton}
      </>}
    >
      <FailureNotice title={title} icon={<ShieldAlert aria-hidden />} message={<>
        {target && <span><bdi>{target.label}</bdi> · {accountSignInMethods[clientKind]}</span>}
        <p>{message}</p>
      </>}
        details={issue && <FailureDetails label={t("feedback.technical")} fields={[
          [t("feedback.fields.code"), issue],
          ["HTTP", detail?.status],
          [t("feedback.fields.reason"), detail?.reason !== issue ? detail?.reason : undefined],
          [t("accounts.oauthStep"), pageIssue ? t("accounts.signInPage") : completionLabel],
          [t("accounts.oauthElapsed"), failure && t("usage.durationMilliseconds", { value: failure.elapsedMs })],
        ]} />}
      />
    </Dialog>;
    return <>{failureDialog}{proxyChooser}</>;
  }
  const canChooseClient = onUseClient && !reauthentication && !flowUnavailable && !closeLocked && !checkingProxies;
  return <>
    <Dialog
      className={`relay-editor-dialog sign-in-dialog${showPage ? " oauth-with-page" : ""}`}
      title={t("accounts.signIn")}
      headerActions={!reauthentication && <IconButton label={t("accounts.signInHelp")} icon={<CircleHelp aria-hidden />}
        aria-haspopup="dialog" onClick={() => setHelpOpen(true)} />}
      onClose={requestClose}
      closeOnBackdrop={false}
      nativeEditMenu={embedded}
    >
      <AccountSignInWorkspace busy={starting}
        {...(showMethodChoice && { method: { value: clientKind, label: t("accounts.oauthClient"), options: methods,
          onChange: canChooseClient ? (kind) => {
            if (!actionPending.current && clientKind !== kind) {
              setStartFailed(false);
              onUseClient(kind);
            }
          } : undefined } })}
        progress={(flow || starting) && <AccountSignInCountdown
          label={t(starting ? "accounts.preparingSignIn" : "accounts.oauthRemaining")}
          seconds={starting ? undefined : secondsRemaining} />}
        actions={<>
          {onUseProxy && !reauthentication && !viaProxy ? (
            <div className="oauth-open-with-lock">
              {openButton}
              <IconButton
                className="oauth-open-lock"
                label={t("accounts.signInWithProxy")}
                icon={checkingProxies ? <Loader className="spin" /> : <Lock />}
                aria-busy={checkingProxies || undefined}
                aria-disabled={checkingProxies || undefined}
                disabled={flowUnavailable || closeLocked}
                onClick={() => void selectProxy("open")}
                onContextMenu={(event) => {
                  event.preventDefault();
                  void selectProxy("repeat");
                }}
              />
            </div>
          ) : openButton}
        </>}
        notes={<AccountSignInNotes expanded={notesPreference.expanded} label={t("accounts.signInDetails")}
          onToggle={notesPreference.toggle}>
          <AccountLoginNotes {...(connectionId ? { accountId: connectionId } : { draft: loginDraft })} />
        </AccountSignInNotes>}
        footer={flow?.signInNetwork && <SignInNetworkHint network={flow.signInNetwork} />}
        page={showPage && <OAuthPage
          key={flow.loginId}
          loginId={flow.loginId}
          suspended={starting || Boolean(proxyDialog) || helpOpen}
          automatic={flow.automaticLogin === true}
          ready={pageReady}
          onPlacement={setPage}
        />}
      />
    </Dialog>
    {proxyChooser}
    {helpOpen && !reauthentication ? <Suspense fallback={null}><HelpTopicDialog topic="sign-in" onClose={() => setHelpOpen(false)} /></Suspense> : null}
  </>;
}

function SignInNetworkHint({ network }: { network: SignInNetwork }) {
  const { t, i18n } = useTranslation();
  const { fromFile, hint } = network;
  const label = hint.kind === "last_sign_in"
    ? t(fromFile ? "accounts.signInNetwork.fileSignIn" : "accounts.signInNetwork.lastSignIn")
    : t("accounts.signInNetwork.fileProxy");
  return <div className="oauth-network-hint">
    <Network aria-hidden />
    <span>{label}{hint.countryCode && <> · <bdi>{proxyCountryName(hint.countryCode, i18n.resolvedLanguage ?? i18n.language)}</bdi></>}</span>
  </div>;
}

function SignInProxyDialog({
  proxyEntries,
  failed,
  initialProxyId,
  onClose,
  onRetry,
  onConfirm,
}: {
  proxyEntries: ProxyPoolEntry[];
  failed: boolean;
  initialProxyId: string | null;
  onClose: () => void;
  onRetry: () => Promise<void>;
  onConfirm: (proxyId: string) => void;
}) {
  const { t } = useTranslation();
  const routeName = useId();
  const [selectedId, setSelectedId] = useState(initialProxyId);
  const selected = proxyEntries.find((candidateProxy) => candidateProxy.id === selectedId && isHttpProxyEndpoint(candidateProxy.endpoint));
  return (
    <Dialog
      layer="top"
      className="relay-editor-dialog sign-in-proxy-dialog"
      title={t("accounts.signInWithProxy")}
      onClose={onClose}
      footer={<>
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        {failed ? <ProxyPoolRetryButton load={onRetry} />
          : <Button variant="primary" disabled={!selected} onClick={() => { if (selected) onConfirm(selected.id); }}>{t("accounts.signIn")}</Button>}
      </>}
    >
      {failed ? <ProxyPoolReadNotice failed />
        : !proxyEntries.length ? <p className="proxy-dialog-notice">{t("accounts.signInProxyEmpty")}</p>
        : <fieldset className="proxy-route-choices">
          <legend className="sr-only">{t("accounts.signInWithProxy")}</legend>
          {proxyEntries.map((proxyEntry) => {
            const isHttpProxy = isHttpProxyEndpoint(proxyEntry.endpoint);
            const observed = proxyEntry.lastCheck?.countryCode && !proxyEntry.lastCheck.errorCode
              ? [proxyEntry.lastCheck.countryCode, proxyEntry.lastCheck.region, proxyEntry.lastCheck.city].filter(Boolean).join(" · ") : "";
            const declared = [proxyEntry.countryCode, proxyEntry.region].filter(Boolean).join(" · ");
            const proxyLocation = observed || (declared ? t("proxies.declaredLocation", { location: declared }) : "");
            return <ProxyRouteChoice
              key={proxyEntry.id}
              name={routeName}
              checked={proxyEntry.id === selected?.id}
              disabled={!isHttpProxy}
              icon={<Network aria-hidden />}
              label={proxyEntry.endpoint}
              hint={isHttpProxy ? proxyLocation : t("accounts.signInProxyHttps")}
              onChange={() => setSelectedId(proxyEntry.id)}
            />;
          })}
        </fieldset>}
    </Dialog>
  );
}
