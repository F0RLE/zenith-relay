import { useEffect, useEffectEvent, useId, useRef, useState } from "react";
import { AccountSignInCountdown, AccountSignInNotes, AccountSignInWorkspace } from "@shared/accounts/sign-in/AccountSignInWorkspace";
import { accountSignInMethods, type AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { emptyLoginNotes, loginNotePatch } from "@shared/accounts/sign-in/loginNotes";
import { useAccountSignInNotesPreference } from "@shared/accounts/sign-in/useAccountSignInNotesPreference";
import { FailureNotice } from "@shared/ui/FailureNotice";
import {
  cancelLocalAccountAction,
  completeLocalAccountSignIn,
  readLocalAccountSignIn,
  startLocalAccountSignIn,
  updateLocalAccountNotes,
  type LocalAccount,
} from "@/api/accounts/localAccounts";
import { ControlError, observeControl } from "@/api/control";
import { canUseCredentials, DesktopApprovalError, privateSignIn } from "@/api/desktopAuthorization";
import { CopyButton } from "@/components/CopyButton";
import { desktopAppearance } from "@/components/desktopAppearance";
import { ArrowRight, ArrowUpRight, Network } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { AccountLoginNotes } from "../AccountLoginNotes";
import { useLocalAccountNotes } from "../LocalAccountNotes";
import { ConnectionSignInDialog } from "./ConnectionSignInDialog";
import { accountSignInHost, focusNativeAccountSignIn, NativeAccountSignInPage } from "./NativeAccountSignInPage";

type Attempt = Awaited<ReturnType<typeof startLocalAccountSignIn>> & { method: AccountSignInMethod; opened: boolean; native: boolean };

function reserveLocalAccountSignInTab(): Window | null {
  // The launcher uses its own pane or hands the link to the system browser.
  if (privateSignIn() || accountSignInHost() || desktopAppearance?.externalAccountBrowser === true) return null;
  // Reserve the tab during the click; the authorization URL arrives asynchronously.
  let tab: Window | null = null;
  try {
    tab = window.open("about:blank", "_blank");
    if (tab) tab.opener = null;
    return tab;
  } catch {
    tab?.close();
    return null;
  }
}

export function prepareLocalAccountSignInTab(): () => Window | null {
  let tab = reserveLocalAccountSignInTab();
  // Keep the cross-origin Window out of React state and its debug inspection.
  return () => {
    const reserved = tab;
    tab = null;
    return reserved;
  };
}

export function LocalAccountSignIn({ csrf, target, attachMethod, quotaOnly, methods, useConnectorIds, takeInitialTab, serverAccountSupply, onClose, onComplete }: {
  csrf: string; target: LocalAccount | undefined; methods: readonly AccountSignInMethod[];
  useConnectorIds: boolean;
  serverAccountSupply: boolean;
  attachMethod?: AccountSignInMethod | undefined;
  quotaOnly?: boolean | undefined;
  takeInitialTab?: (() => Window | null) | undefined;
  onClose: () => void; onComplete: () => void;
}) {
  const { t } = useLocale();
  const [choice, setChoice] = useState<AccountSignInMethod>();
  const { expanded: notesOpen, toggle: toggleNotes } = useAccountSignInNotesPreference();
  const notes = useLocalAccountNotes(csrf, target?.id, notesOpen);
  const supportsNative = Boolean(accountSignInHost());
  const embeddedOnly = privateSignIn();
  const [savedAccount, setSavedAccount] = useState<string>();
  const [savingNotes, setSavingNotes] = useState(false);
  const [notesSaveFailed, setNotesSaveFailed] = useState(false);
  const [attempt, setAttempt] = useState<Attempt>();
  const method = attempt?.method ?? attachMethod ?? target?.method ?? choice ?? methods[0];
  const availableMethod = method && methods.includes(method) ? method : undefined;
  const [readyPage, setReadyPage] = useState<string>();
  const [now, setNow] = useState(Date.now);
  const [verifying, setVerifying] = useState(false);
  const [starting, setStarting] = useState(takeInitialTab !== undefined);
  const [failure, setFailure] = useState<MessageKey>();
  const takeTab = useRef(takeInitialTab);
  const pending = useRef<AbortController | null>(null);
  const pendingCallback = useRef<AbortController | null>(null);
  const cancellation = useRef<string | null>(null);
  const openLink = useRef<HTMLAnchorElement>(null);
  const returnLink = useRef<HTMLInputElement>(null);
  const remaining = attempt ? Math.max(0, Math.ceil((attempt.expiresAt - now) / 1000)) : 0;
  const usableLink = remaining > 0 && !verifying ? attempt : undefined;
  const nativeAttempt = usableLink?.native ? usableLink : undefined;
  const openLabel = attempt ? t(attempt.opened ? "localAccounts.reopenSignInLink" : "localAccounts.openSignInLink") : method
    ? t("localAccounts.continueWithMethod", { method: accountSignInMethods[method] })
    : t("connections.signIn");
  const tabLabel = t("shell.opensInNewTab", { label: openLabel });
  const tabHint = t("localAccounts.opensSignInTab");
  const browserLabel = t("localAccounts.openInBrowser");
  const notice = failure ?? (verifying ? "localAccounts.verifyingSignIn" : undefined);
  const targetId = target?.id;

  const handleCompleted = useEffectEvent((id: string) => {
    cancellation.current = null;
    setAttempt(undefined);
    setVerifying(false);
    if (!attachMethod && targetId && targetId !== id) {
      setFailure("localAccounts.signInFailed");
      return;
    }
    setSavedAccount(id);
    void saveNotesAfterSignIn(id);
  });
  const startFromCard = useEffectEvent(() => {
    const take = takeTab.current;
    takeTab.current = undefined;
    if (take) void start(take());
  });
  useEffect(() => () => {
    pending.current?.abort();
    pendingCallback.current?.abort();
    if (cancellation.current) void cancelLocalAccountAction(csrf, "sign-in", cancellation.current).catch(() => {});
  }, [csrf]);
  useEffect(() => { startFromCard(); }, []);
  useEffect(() => {
    if (!attempt) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    if (!attempt.native) {
      if (!attempt.opened) openLink.current?.focus({ preventScroll: true });
      else if (!document.activeElement?.matches("input, textarea")) returnLink.current?.focus({ preventScroll: true });
    }
    return () => window.clearInterval(timer);
  }, [attempt]);
  useEffect(() => {
    if (!attempt) return;
    return observeControl(signal => readLocalAccountSignIn(attempt.id, signal), result => {
      if (cancellation.current !== attempt.id) return;
      const { status } = result;
      if (status === "completed") {
        handleCompleted(result.accountId);
      } else if (status === "failed" || status === "expired" || status === "canceled") {
        cancellation.current = null;
        setAttempt(undefined);
        setVerifying(false);
        setFailure(status === "expired" ? "connections.signInExpired" : "localAccounts.signInFailed");
      } else {
        setFailure(undefined);
        if (status === "callback_received") setVerifying(true);
      }
    }, error => {
      if (cancellation.current !== attempt.id) return;
      if (error instanceof ControlError && [401, 403, 404].includes(error.status)) {
        cancellation.current = null;
        setAttempt(undefined);
        setVerifying(false);
      }
      setFailure("localAccounts.signInUnavailable");
    }, { pollMs: 1250 });
  }, [attempt]);

  async function saveNotesAfterSignIn(id: string) {
    if (pending.current) return;
    const patch = loginNotePatch(notes.original ?? emptyLoginNotes, notes.values);
    if (Object.keys(patch).length === 0) {
      onComplete();
      return;
    }
    const request = new AbortController();
    pending.current = request;
    setSavingNotes(true);
    setNotesSaveFailed(false);
    try {
      await updateLocalAccountNotes(csrf, id, patch, request.signal);
      if (!request.signal.aborted) onComplete();
    } catch {
      if (!request.signal.aborted) setNotesSaveFailed(true);
    } finally {
      if (pending.current === request) {
        pending.current = null;
        if (!request.signal.aborted) setSavingNotes(false);
      }
    }
  }

  function close() {
    // The account already exists even if saving the independent notes failed.
    if (savedAccount) onComplete();
    else onClose();
  }

  function useBrowser(id: string, opened: boolean) {
    if (embeddedOnly) return;
    setAttempt(current => current?.id === id ? { ...current, native: false, opened } : current);
  }

  function retireNative(id: string) {
    if (cancellation.current !== id) return;
    cancellation.current = null;
    setAttempt(undefined);
    setVerifying(false);
    setFailure("localAccounts.signInFailed");
    void cancelLocalAccountAction(csrf, "sign-in", id).catch(() => {});
  }

  async function completeNative(id: string, url: string) {
    if (cancellation.current !== id || pendingCallback.current) return;
    const request = new AbortController();
    pendingCallback.current = request;
    setVerifying(true);
    try {
      await completeLocalAccountSignIn(csrf, id, url, request.signal);
    } catch (error) {
      if (!request.signal.aborted && cancellation.current === id) {
        if (!embeddedOnly) {
          setVerifying(false);
          useBrowser(id, false);
        } else if (error instanceof DesktopApprovalError
          || error instanceof ControlError && error.status < 500 && error.status !== 408) {
          retireNative(id);
          return;
        }
        // A lost response is not proof of rejection. Poll the original
        // attempt, never re-open the consumed pane or replay its callback.
        setFailure("localAccounts.signInUnavailable");
      }
    } finally {
      if (pendingCallback.current === request) pendingCallback.current = null;
    }
  }

  async function start(tab?: Window | null) {
    if (pending.current || attempt || !availableMethod) {
      tab?.close();
      if (!availableMethod) setStarting(false);
      return;
    }
    const request = new AbortController();
    pending.current = request;
    setFailure(undefined);
    setStarting(true);
    setVerifying(false);
    setReadyPage(undefined);
    try {
      if (embeddedOnly && (!supportsNative || !canUseCredentials())) throw new Error("Private sign-in unavailable");
      if (tab === undefined) tab = reserveLocalAccountSignInTab();
      const destination = target && (attachMethod
        ? { link_to: { id: target.id, revision: target.revision, ...(quotaOnly && { quota_only: true as const }) } }
        : { target: target.id, ...(embeddedOnly && { target_revision: target.revision }) });
      const started = await startLocalAccountSignIn(csrf, availableMethod, destination, request.signal, useConnectorIds || embeddedOnly);
      if (request.signal.aborted || embeddedOnly && !started.nativeCallback) {
        void cancelLocalAccountAction(csrf, "sign-in", started.id).catch(() => {});
        if (!request.signal.aborted) setFailure("localAccounts.signInUnavailable");
        return;
      }
      cancellation.current = started.id;
      setNow(Date.now());
      let opened = false;
      if (!embeddedOnly && tab && !tab.closed) {
        try {
          tab.location.replace(started.url);
          opened = true;
          tab = null;
        } catch {
          // The link in the dialog also works when opening the tab was blocked.
        }
      }
      setAttempt({ ...started, method: availableMethod, opened, native: supportsNative && started.nativeCallback });
    } catch (error) {
      if (!request.signal.aborted) {
        setFailure(error instanceof ControlError && error.code === "private_route_unavailable"
          ? "localAccounts.privateRouteUnavailable" : "localAccounts.signInUnavailable");
      }
    } finally {
      tab?.close();
      if (pending.current === request) {
        pending.current = null;
        setStarting(false);
      }
    }
  }

  const attemptLink = !embeddedOnly && usableLink && !nativeAttempt && <a
    ref={usableLink.opened ? undefined : openLink} className={usableLink.opened ? "icon-button" : "relay-button primary"}
    href={usableLink.url} target="_blank" rel="noopener noreferrer" aria-label={tabLabel}
    data-relay-tooltip={usableLink.opened ? tabLabel : tabHint}>
    <ArrowUpRight aria-hidden="true" />{!usableLink.opened && openLabel}
  </a>;

  return <ConnectionSignInDialog compact={!nativeAttempt} nativePage={Boolean(nativeAttempt)}
    remoteBrowser={serverAccountSupply && !supportsNative}
    closeOnBackdrop={!supportsNative} targetName={target?.label} methods={methods}
    onClose={close} dismissible={!starting && !savingNotes}>
    <AccountSignInWorkspace busy={starting || savingNotes}
      {...(!target && method && { method: { value: method, label: t("connections.providerSignIn"), options: methods,
        onChange: starting || attempt || savedAccount ? undefined : next => { setChoice(next); setFailure(undefined); }, initialFocus: true } })}
      progress={attempt && <div className="local-sign-in-progress">
        <AccountSignInCountdown
          label={t("localAccounts.signInLinkRemaining")} seconds={remaining} />
        {attempt.opened && attemptLink}
      </div>}
      actions={savedAccount ? (notesSaveFailed && <button type="button" className="relay-button primary"
        onClick={() => void saveNotesAfterSignIn(savedAccount)}>{t("common.retry")}</button>)
        : nativeAttempt ? <>
          <button className="relay-button primary" type="button" disabled={readyPage !== nativeAttempt.id}
            onClick={() => focusNativeAccountSignIn(nativeAttempt.id)}>
            <ArrowRight aria-hidden="true" />{t("localAccounts.focusSignInPage")}
          </button>
          {!embeddedOnly && <><CopyButton text={nativeAttempt.url} label={t("localAccounts.copySignInLink")} compact />
          <a className="icon-button oauth-open-browser" href={nativeAttempt.url} target="_blank" rel="noopener noreferrer"
            aria-label={browserLabel} data-relay-tooltip={browserLabel} onClick={() => useBrowser(nativeAttempt.id, true)}>
            <ArrowUpRight aria-hidden="true" />
          </a></>}
        </>
        : attempt ? !attempt.opened && attemptLink && <>
          {attemptLink}
          <CopyButton text={attempt.url} label={t("localAccounts.copySignInLink")} compact />
        </> : <button className="relay-button primary" type="button" disabled={starting || !availableMethod} aria-busy={starting || undefined}
          aria-label={supportsNative ? openLabel : tabLabel} data-relay-tooltip={starting || supportsNative ? undefined : tabHint}
          data-initial-focus={Boolean(target) || undefined} onClick={() => void start()}>
          {supportsNative ? <ArrowRight aria-hidden="true" /> : <ArrowUpRight aria-hidden="true" />}{openLabel}
        </button>}
      notice={<>
        {notice && (failure ? <FailureNotice message={t(notice)} />
          : <p className="account-sign-in-status" role="status">{t(notice)}</p>)}
        {notesSaveFailed && <FailureNotice message={t("localAccounts.notesSaveFailed")} />}
        {!embeddedOnly && usableLink && (usableLink.method === "excel_bps" || usableLink.manualCallback) && !nativeAttempt &&
          <ReturnLinkForm csrf={csrf} id={usableLink.id} remote={usableLink.manualCallback}
          inputRef={returnLink} onAccepted={() => setVerifying(true)} />}
      </>}
      notes={<AccountSignInNotes label={t("connections.signInDetails")} expanded={notesOpen}
        onToggle={toggleNotes}>
        <AccountLoginNotes csrf={csrf} notes={notes.values} disabled={!notes.ready || savingNotes} onChange={notes.setDraft} />
        {notes.failed && <p className="account-notes-hint" role="alert">{t("localAccounts.notesFailed")}</p>}
      </AccountSignInNotes>}
      footer={target?.imported_proxy_endpoint && <div className="oauth-network-hint">
        <Network aria-hidden="true" />
        <dl><dt>{t("localAccounts.importedProxy")}</dt><dd>{target.imported_proxy_endpoint.replace(/^https?:\/\//, "")}</dd></dl>
      </div>}
      page={nativeAttempt && <NativeAccountSignInPage key={nativeAttempt.id} attempt={nativeAttempt}
        onReady={setReadyPage} onUnavailable={embeddedOnly ? retireNative : undefined}
        onCallback={(id, url) => void completeNative(id, url)} />}
    />
  </ConnectionSignInDialog>;
}

function ReturnLinkForm({ csrf, id, remote, inputRef, onAccepted }: {
  csrf: string; id: string; remote: boolean; inputRef: React.Ref<HTMLInputElement>; onAccepted: () => void;
}) {
  const { t } = useLocale();
  const hint = useId();
  const pending = useRef<AbortController | null>(null);
  const [busy, setBusy] = useState(false);
  const [manualSubmit, setManualSubmit] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const field = t("localAccounts.excelCallback");
  const help = remote ? t("localAccounts.serverCallbackHint") : t("localAccounts.excelCallbackHint", { field });
  useEffect(() => () => pending.current?.abort(), []);

  async function submit(input: HTMLInputElement) {
    if (pending.current || !input.validity.valid) return;
    const request = new AbortController();
    pending.current = request;
    setError(undefined);
    setBusy(true);
    try {
      await completeLocalAccountSignIn(csrf, id, input.value.trim(), request.signal);
      if (!request.signal.aborted) onAccepted();
    } catch (reason) {
      if (!request.signal.aborted) {
        const invalid = reason instanceof ControlError && reason.status === 400;
        setError(invalid ? "localAccounts.excelCallbackInvalid" : "localAccounts.signInUnavailable");
        if (!invalid) setManualSubmit(true);
      }
    } finally {
      pending.current = null;
      if (!request.signal.aborted) setBusy(false);
    }
  }

  return <form className="relay-form excel-callback-form" aria-busy={busy} onSubmit={event => {
    event.preventDefault();
    const input = event.currentTarget.elements.namedItem("callback");
    if (input instanceof HTMLInputElement) void submit(input);
  }}>
    <label className="relay-field" data-relay-tooltip={help}>{field}
      <input ref={inputRef} type="url" name="callback" required maxLength={8192} autoComplete="off" spellCheck={false}
        readOnly={busy} aria-describedby={hint} aria-invalid={error === "localAccounts.excelCallbackInvalid" || undefined}
        onChange={event => {
          setError(undefined);
          setManualSubmit(event.currentTarget.validity.valid);
        }}
        onPaste={event => {
          event.preventDefault();
          if (pending.current) return;
          const input = event.currentTarget;
          const value = event.clipboardData.getData("text/plain").trim();
          if (!value) return;
          setManualSubmit(false);
          if (value.length > input.maxLength) {
            setError("localAccounts.excelCallbackInvalid");
            return;
          }
          input.value = value;
          if (input.validity.valid) void submit(input);
          else setError("localAccounts.excelCallbackInvalid");
        }} />
    </label>
    <span className={remote ? "account-sign-in-status" : "sr-only"} id={hint}>{help}</span>
    {error === "localAccounts.excelCallbackInvalid" ? <p className="account-sign-in-status" role="alert">{t(error)}</p>
      : error && <FailureNotice message={t(error)} />}
    {manualSubmit && <button type="submit" className="relay-button primary" disabled={busy}>{t("localAccounts.finishSignIn")}</button>}
  </form>;
}
