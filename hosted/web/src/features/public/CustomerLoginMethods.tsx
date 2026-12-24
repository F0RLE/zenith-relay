import { useCallback, useEffect, useId, useRef, useState } from "react";
import { ControlError, isUuid, readControlOnce } from "@/api/control";
import {
  beginCustomerLink, customerMethodName, finishCustomerLink, namedCustomerMethod, readCustomerLoginMethods,
  type CustomerLoginMethod, type CustomerProofMethod, type LoginMethodScope,
} from "@/api/customer/customer";
import { ownerLoginHref, redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { unlinkOwnerProfileMethod } from "@/api/owner/ownerProfile";
import { Dialog } from "@/components/Dialog";
import { Check } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceFailure } from "../app/WorkspaceFeedback";
import type { MessageKey, Translator } from "@/i18n/types";
import { ProfileSetting } from "./CustomerProfile";
import { CustomerEmailForm } from "./CustomerEmailForm";
import { CustomerProviderMark } from "./CustomerProviderMark";

type LinkStatus = Awaited<ReturnType<typeof readCustomerLoginMethods>>;
type Panel = "confirm" | "reauthenticate" | "email" | "unlink";

export type CustomerLinkOptions = {
  csrf: string; methods: readonly CustomerLoginMethod[]; paused: boolean; result: string | null; confirmation: string | null;
  scope?: LoginMethodScope;
  onChanged?: () => void;
};

function linkError(error: unknown, submitted: boolean): MessageKey {
  if (error instanceof ControlError) {
    if (error.code === "service_paused") return "customer.maintenance";
    if (error.status === 429) return "customer.rateLimited";
    if (error.code === "customer_recent_login_required") return "customer.linkReauthenticate";
    if (error.code === "customer_login_method_conflict") return "customer.linkConflict";
    if (error.code === "customer_login_link_expired") return "customer.linkExpired";
  }
  return submitted ? "customer.linkUnknown" : "customer.linkFailed";
}

function resultProblem(result: string | null | undefined): MessageKey | undefined {
  if (result === "denied") return "customer.linkFailed";
  if (result === "unavailable") return "unavailable.server";
  if (result === "busy") return "customer.rateLimited";
}

function proofFor(method: CustomerLoginMethod): CustomerProofMethod {
  return method.kind === "email" && method.id !== "email" ? "oidc" : method.kind;
}

function providerName(method: CustomerLoginMethod, t: Translator, nativeEmail: boolean) {
  if (namedCustomerMethod(method.kind)) return customerMethodName(method.kind);
  return t(method.kind === "email"
    ? nativeEmail && method.id !== "email" ? "customer.emailViaProvider" : "customer.email"
    : "customer.externalMethod");
}

export function CustomerLoginMethods({ csrf, methods, paused, result, confirmation, scope = "customer", onChanged }: CustomerLinkOptions) {
  const { t } = useLocale();
  const heading = useId();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const running = useRef(false);
  const [proofId, setProofId] = useState(() => result === "finish" && isUuid(confirmation) ? confirmation : undefined);
  const readStatus = methods.length > 0 || proofId !== undefined;
  const [panel, setPanel] = useState<Panel | undefined>(() => result === "finish" ? "confirm" : undefined);
  const [status, setStatus] = useState<LinkStatus>();
  const [readFailed, setReadFailed] = useState(false);
  const [completed, setCompleted] = useState<CustomerLoginMethod>();
  const [problem, setProblem] = useState<MessageKey | undefined>(() => resultProblem(result));
  const [busy, setBusy] = useState<string>();
  const [revision, setRevision] = useState(0);
  const [unlink, setUnlink] = useState<CustomerLoginMethod>();
  const focusHeading = useCallback(() => headingRef.current?.focus({ preventScroll: true }), []);
  const signIn = scope === "owner" ? ownerLoginHref({ pathname: "/admin/profile", search: "" }, true) : "/login";
  const sessionExpired = useCallback(() => { location.replace(signIn); }, [signIn]);
  const onUnauthorized = useCallback((error: unknown) => {
    if (scope === "owner") return redirectOnOwnerUnauthorized(error);
    if (!(error instanceof ControlError) || error.status !== 401) return false;
    sessionExpired();
    return true;
  }, [scope, sessionExpired]);

  useEffect(() => {
    if (result === null && confirmation === null) return;
    const url = new URL(location.href);
    url.searchParams.delete("login_link");
    url.searchParams.delete("link_confirmation");
    history.replaceState(history.state, "", url);
  }, [result, confirmation]);

  useEffect(() => {
    if (!readStatus) return;
    return readControlOnce(signal => readCustomerLoginMethods(signal, proofId, scope), setStatus, error => {
      if (!onUnauthorized(error)) setReadFailed(true);
    });
  }, [readStatus, csrf, proofId, revision, scope, onUnauthorized, methods.length]);

  const listed = methods.filter(({ kind }) => kind !== "oidc" || status?.linked.includes("oidc"));
  const nativeEmail = methods.find(method => method.id === "email");
  const isConfirm = panel === "confirm";
  const pending = status?.pending;
  const candidate = pending && methods.find(method => method.kind !== "oidc" && proofFor(method) === pending);
  const expired = isConfirm && result === "finish" && (!proofId || (!!status && !candidate)) && !completed;
  const recentNeeded = panel === "reauthenticate" || (isConfirm && !paused && !!candidate && !status?.recentLogin)
    || panel === "unlink" && !status?.recentLogin;
  const issue = problem ?? (expired ? "customer.linkExpired" : undefined);
  const unconfirmed = issue === "customer.linkUnknown";

  useEffect(() => {
    if (isConfirm && (completed || issue || (proofId && readFailed))) content.current?.focus({ preventScroll: true });
  }, [isConfirm, completed, issue, proofId, readFailed]);

  function close() {
    if (running.current) return;
    if (unconfirmed) {
      // Refresh the list without reusing the confirmation or repeating a write.
      setProofId(undefined);
      setStatus(undefined);
      setReadFailed(false);
      setRevision(value => value + 1);
    }
    setPanel(undefined);
    setProblem(undefined);
    setCompleted(undefined);
    setUnlink(undefined);
  }

  function retry() {
    if (panel) content.current?.focus({ preventScroll: true });
    else focusHeading();
    setReadFailed(false);
    setRevision(value => value + 1);
  }

  async function run(action: { id: string } | { method: CustomerLoginMethod; confirmation: string }) {
    if (paused || !status || running.current) return;
    if (!status.recentLogin) {
      setPanel("reauthenticate");
      return;
    }
    if ("id" in action && action.id === "email") {
      setProblem(undefined);
      setPanel("email");
      return;
    }
    running.current = true;
    setBusy("id" in action ? action.id : "confirm");
    if (!isConfirm) setProblem(undefined);
    try {
      if ("id" in action) {
        await beginCustomerLink(action.id, csrf, scope);
        return;
      }
      const proof = proofFor(action.method);
      await finishCustomerLink(csrf, action.confirmation, proof, scope);
      setStatus({ ...status, pending: null, linked: [...new Set([...status.linked, proof])] });
      setCompleted(action.method);
      onChanged?.();
    } catch (error) {
      if (!onUnauthorized(error)) {
        const errorKey = linkError(error, !("id" in action));
        setProblem(errorKey);
        if (errorKey === "customer.linkReauthenticate") {
          setStatus({ ...status, recentLogin: false });
          if (!isConfirm) setPanel("reauthenticate");
        }
      }
    }
    running.current = false;
    setBusy(undefined);
  }

  async function disconnect() {
    const kind = unlink?.kind;
    if (!status?.recentLogin || running.current || !kind || kind === "oidc") return;
    running.current = true;
    setBusy("unlink");
    setProblem(undefined);
    try {
      if (await unlinkOwnerProfileMethod(csrf, kind)) {
        location.replace("/admin/login?security=changed");
        return;
      }
      setStatus({ ...status, linked: status.linked.filter(method => method !== kind) });
      setPanel(undefined);
      setUnlink(undefined);
      onChanged?.();
      requestAnimationFrame(focusHeading);
    } catch (error) {
      if (!onUnauthorized(error)) {
        const message = linkError(error, true);
        setProblem(message);
        if (message === "customer.linkReauthenticate") setStatus({ ...status, recentLogin: false });
      }
    } finally {
      running.current = false;
      setBusy(undefined);
    }
  }

  return <>
    {!panel && !readFailed && problem && <WorkspaceFailure message={t(problem)} />}
    {(listed.length > 0 || (methods.length > 0 && !status) || (!panel && readFailed)) && <section className="profile-login-section" aria-labelledby={heading}>
      <header className="profile-login-heading">
        <h3 id={heading} ref={headingRef} tabIndex={-1}>{t("customer.loginMethods")}</h3>
        {readStatus && !status && !readFailed && <WorkspacePending />}
      </header>
      {listed.length > 0 && <ul className="profile-login-methods" role="list">
        {listed.map(method => {
          const { id, kind } = method;
          const name = providerName(method, t, !!nativeEmail);
          return <li key={id}>
            <ProfileSetting icon={<CustomerProviderMark method={kind} size={16} />} label={name}>
              {status && (status.linked.includes(proofFor(method))
                ? scope === "owner" && kind !== "oidc"
                  ? <button type="button" className="button quiet-button profile-setting-action profile-login-linked"
                    aria-label={t("ownerIdentity.unlink", { provider: name })} aria-haspopup="dialog"
                    disabled={!!busy} onClick={() => { setProblem(undefined); setUnlink(method); setPanel("unlink"); }}>
                      <Check aria-hidden="true" />{t("customer.methodLinked")}
                    </button>
                  : <span className="profile-login-linked" role="status"><Check aria-hidden="true" />{t("customer.methodLinked")}</span>
                : <button type="button" className="button quiet-button profile-setting-action"
                    aria-label={kind === "email" && (id === "email" || !nativeEmail) ? t("customer.linkEmail") : t("customer.linkMethod", { provider: name })}
                    aria-haspopup={id === "email" || !status.recentLogin ? "dialog" : undefined}
                    aria-busy={busy === id || undefined} aria-disabled={!!busy || undefined}
                    disabled={paused} onClick={() => void run({ id })}>{t(busy === id ? "unavailable.connecting" : "customer.linkAction")}</button>)}
            </ProfileSetting>
          </li>;
        })}
      </ul>}
      {!panel && readFailed && <FailureNotice message={t("customer.methodsLoadFailed")}>
        <button type="button" className="button quiet-button profile-setting-action"
          onClick={retry}>{t("common.retry")}</button>
      </FailureNotice>}
    </section>}
    {panel === "email" && nativeEmail && <Dialog title={t("customer.linkEmail")} onClose={close}
      className="customer-account-dialog" focusFallback={focusHeading}>
      <CustomerEmailForm intent={{ csrf, scope }} previewEnabled={nativeEmail.preview === true} onSessionExpired={sessionExpired} />
    </Dialog>}
    {panel === "unlink" && unlink && <Dialog title={t("ownerIdentity.unlink", { provider: providerName(unlink, t, !!nativeEmail) })}
      onClose={close} dismissible={!busy} className="customer-account-dialog" focusFallback={focusHeading}>
      {!unconfirmed && <p className="customer-profile-note" tabIndex={-1} data-initial-focus>
        {t(recentNeeded ? "customer.linkReauthenticate" : "ownerProfile.unlinkHint")}
      </p>}
      {issue && !recentNeeded && <FailureNotice message={t(issue)} />}
      <div className="profile-account-dialog-actions">
        <button type="button" className="button quiet-button" disabled={!!busy} onClick={close}>
          {t(unconfirmed ? "customer.refreshMethods" : "common.cancel")}
        </button>
        {!unconfirmed && (recentNeeded ? <a className="button primary-button" href={signIn}>{t("security.signInAgain")}</a>
          : <button type="button" className="button danger-button" disabled={!!busy} onClick={() => void disconnect()}>
              {t("ownerProfile.unlink")}
            </button>)}
      </div>
    </Dialog>}
    {panel && panel !== "email" && panel !== "unlink" && <Dialog title={t(isConfirm ? "customer.linkConfirm" : "security.signInAgain")}
      onClose={close} dismissible={!busy} className="customer-account-dialog" focusFallback={focusHeading}>
      <div className="customer-link-dialog-content" tabIndex={-1} data-initial-focus ref={content}>
        {completed && <p className="customer-profile-note" role="status">
          {t("customer.linkSuccess", { provider: providerName(completed, t, !!nativeEmail) })}
        </p>}
        {isConfirm && paused && !completed && <p className="customer-profile-note">{t("customer.maintenance")}</p>}
        {recentNeeded && <p className="customer-profile-note">{t("customer.linkReauthenticate")}</p>}
        {isConfirm && proofId && !status && !paused && !readFailed && <WorkspacePending className="customer-profile-note" />}
        {isConfirm && proofId && readFailed && <FailureNotice message={t("customer.methodsLoadFailed")} />}
        {isConfirm && candidate && !recentNeeded && !paused && !issue && <p className="customer-profile-note">
          {t(scope === "owner" ? "ownerProfile.linkToAccount" : "customer.linkToAccount", { provider: providerName(candidate, t, !!nativeEmail) })}
        </p>}
        {issue && issue !== "customer.linkReauthenticate" && !(paused && issue === "customer.maintenance")
          && <FailureNotice message={t(issue)} />}
      </div>
      <div className="profile-account-dialog-actions">
        <button type="button" className="button quiet-button" disabled={!!busy} onClick={close}>
          {t(unconfirmed ? "customer.refreshMethods" : completed ? "common.done" : "common.cancel")}
        </button>
        {recentNeeded && <a className="button primary-button" href={signIn}>{t("security.signInAgain")}</a>}
        {isConfirm && proofId && readFailed && <button type="button" className="button" onClick={retry}>{t("common.retry")}</button>}
        {isConfirm && candidate && proofId && !recentNeeded && !paused && !unconfirmed && (issue
          ? <button type="button" className="button" disabled={!!busy}
              onClick={() => void run({ id: candidate.id })}>{t("customer.linkRestart")}</button>
          : <button type="button" className="button primary-button" disabled={!!busy}
              onClick={() => void run({ method: candidate, confirmation: proofId })}>{t("customer.linkConfirm")}</button>)}
      </div>
    </Dialog>}
  </>;
}
