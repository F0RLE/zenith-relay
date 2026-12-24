import { useEffect, useEffectEvent, useRef, useState } from "react";
import { readControlOnce } from "@/api/control";
import { beginOwnerProfileSignIn } from "@/api/customer/customer";
import { cancelOwnerCode, OwnerApiError, readOwnerOverview, signInOwner, supportsOwnerPasskey, verifyOwnerCode } from "@/api/owner/ownerSession";
import { beginOwnerIdentity, finishOwnerIdentity, ownerMethodLabel, readOwnerMethods, type OwnerMethod } from "@/api/owner/ownerIdentity";
import { ownerSignInDestination } from "@/api/owner/ownerNavigation";
import { readOwnerProfileMethods, type OwnerProfileMethod } from "@/api/owner/ownerProfile";
import { KeyRound } from "@/components/Icons";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { desktopAppearance } from "@/components/desktopAppearance";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { useReloadOnPageRestore } from "@/features/app/useReloadOnPageRestore";
import { EntryFrame } from "@/features/public/EntryFrame";
import { CustomerEmailForm } from "@/features/public/CustomerEmailForm";
import { CustomerProviderMark } from "@/features/public/CustomerProviderMark";
import { completeOwnerCode, OwnerCodeField } from "./OwnerCodeField";
import { publishDesktopOwnerState } from "../desktop/desktopOwnerState";
import { localOwnerOrigin } from "../localHosted";
import "./owner-sign-in.css";

const localTestOwner = import.meta.env.VITE_RELAY_LOCAL_TEST_OWNER === "1" && location.origin === localOwnerOrigin;

async function readMethods(signal: AbortSignal) {
  const [profile, legacy] = await Promise.allSettled([readOwnerProfileMethods(signal), readOwnerMethods(signal)]);
  if (profile.status === "rejected" && legacy.status === "rejected") throw profile.reason;
  return {
    profile: profile.status === "fulfilled" ? profile.value : [],
    legacy: legacy.status === "fulfilled" ? legacy.value : [],
  };
}

export function OwnerSignIn({ localCabinet = false }: { localCabinet?: boolean }) {
  const { t } = useLocale();
  useReloadOnPageRestore();
  const supported = supportsOwnerPasskey();
  const [identityReturn] = useState(new URLSearchParams(location.search).get("identity"));
  const [reauth] = useState(new URLSearchParams(location.search).get("reauth") === "passkey");
  const securityChanged = new URLSearchParams(location.search).get("security") === "changed";
  const desktop = desktopAppearance !== undefined;
  const regularLogin = !reauth && identityReturn === null && !securityChanged;
  const signInPage = desktopAppearance?.integrated && desktopAppearance.signInPage;
  const inline = desktopAppearance?.integrated === true && regularLogin && !signInPage;
  const checkSessionOnEntry = (localCabinet || desktop) && regularLogin;
  const [checkingSession, setCheckingSession] = useState(checkSessionOnEntry);
  const [stage, setStage] = useState<"passkey" | "code" | "return" | "email">(
    identityReturn === "finish" || identityReturn === "link" ? "return" : identityReturn === "profile-code" ? "code" : "passkey",
  );
  const [methods, setMethods] = useState<Awaited<ReturnType<typeof readMethods>> | null>();
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [localRequest, setLocalRequest] = useState("");
  const [error, setError] = useState<MessageKey | undefined>(identityReturn === "failed" ? "ownerIdentity.failed" : undefined);
  const destination = useRef(ownerSignInDestination(location.search, reauth));
  const running = useRef(false);
  const passkey = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const emailChoice = useRef<HTMLButtonElement>(null);
  const returnFromEmail = useRef(false);
  const prompted = useRef(false);
  const announcedGuest = useRef(false);

  useEffect(() => reauth || inline ? undefined : readControlOnce(readMethods, setMethods, () => setMethods(null)), [reauth, inline]);

  useEffect(() => {
    if (identityReturn === "failed" || identityReturn === "profile-code") history.replaceState(null, "", "/admin/login");
    if (identityReturn !== "finish" && identityReturn !== "link") return;
    let active = true;
    const controller = new AbortController();
    void (async () => {
      try {
        const csrf = identityReturn === "link" ? (await readOwnerOverview(controller.signal)).csrf : undefined;
        if (!active) return;
        const result = await finishOwnerIdentity(csrf);
        if (!active) return;
        if (result.step === "linked") { location.replace("/admin/login?security=changed"); return; }
        destination.current = result.target;
        setStage("code");
      } catch {
        if (!active) return;
        setError(identityReturn === "link" ? "ownerIdentity.linkFailed" : "ownerIdentity.failed");
        setStage("passkey");
      }
      history.replaceState(null, "", "/admin/login");
    })();
    return () => { active = false; controller.abort(); };
  }, [identityReturn]);

  useEffect(() => {
    if (!checkSessionOnEntry || stage !== "passkey" || busy) return;
    let cancel: (() => void) | undefined;
    function checkSession() {
      if (document.hidden || running.current) return;
      cancel?.();
      cancel = readControlOnce(readOwnerOverview, () => {
        if (!running.current) location.replace(destination.current);
      }, problem => {
        if ((inline || signInPage) && !(problem instanceof OwnerApiError && problem.status === 401)) setError("unavailable.server");
        setCheckingSession(false);
      });
    }
    checkSession();
    window.addEventListener("focus", checkSession);
    document.addEventListener("visibilitychange", checkSession);
    return () => {
      cancel?.();
      window.removeEventListener("focus", checkSession);
      document.removeEventListener("visibilitychange", checkSession);
    };
  }, [checkSessionOnEntry, stage, busy, inline, signInPage]);

  useEffect(() => {
    if (stage === "code") {
      prompted.current = true;
      field.current?.focus();
    } else if (stage === "passkey" && returnFromEmail.current) {
      returnFromEmail.current = false;
      emailChoice.current?.focus();
    } else if (prompted.current) passkey.current?.focus();
  }, [stage]);

  async function act(cancel = false, method?: OwnerProfileMethod) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try {
      if (cancel) {
        await cancelOwnerCode();
        setCode("");
        setStage("passkey");
        if (inline) publishDesktopOwnerState({ kind: "cancelled" });
        return;
      }
      if (method) {
        if (method === "email") setStage("email");
        else if (methods?.profile.includes(method)) await beginOwnerProfileSignIn(method);
        else location.assign(await beginOwnerIdentity(method as OwnerMethod, "?" + new URLSearchParams({ return: destination.current })));
        return;
      }
      if (stage === "passkey") {
        const assertion = import.meta.env.VITE_RELAY_LOCAL_TEST_OWNER === "1" && localTestOwner && inline
          ? (await import("../../../../scripts/local-owner-handoff.mjs")).receiveLocalOwnerProof
          : undefined;
        if (await signInOwner(assertion && (options => assertion(options, setLocalRequest))) === "code") {
          setStage("code");
          return;
        }
      }
      if (stage === "code") await verifyOwnerCode(code);
      location.replace(destination.current);
    } catch (err) {
      if (inline && stage === "passkey") {
        publishDesktopOwnerState({
          kind: err instanceof DOMException && err.name === "NotAllowedError" ? "cancelled"
            : err instanceof OwnerApiError && err.status === 503 ? "unavailable" : "rejected",
        });
      }
      if (err instanceof OwnerApiError && err.code === "owner_totp_invalid") {
        setError("ownerTotp.invalid");
        setCode("");
        field.current?.focus();
      } else if (err instanceof OwnerApiError && err.code === "owner_totp_expired") {
        setError("ownerTotp.expired");
        setCode("");
        setStage("passkey");
        if (inline) publishDesktopOwnerState({ kind: "rejected" });
      } else if (err instanceof OwnerApiError && err.status === 429) {
        setError(stage === "code" ? "ownerTotp.limited" : "owner.loginBusy");
        setCode("");
        setStage("passkey");
        if (inline && stage === "code") publishDesktopOwnerState({ kind: "rejected" });
      } else {
        setError(stage === "code" || (err instanceof OwnerApiError && err.status === 503) ? "unavailable.server"
          : method ? "ownerIdentity.failed" : "owner.loginFailed");
      }
    } finally { running.current = false; setBusy(false); }
  }

  const startPasskey = useEffectEvent(() => void act());
  const readyForPasskey = regularLogin && supported && !checkingSession && stage === "passkey" && !busy;
  useEffect(() => {
    if (!desktop || signInPage) return;
    const pending = document.documentElement.dataset;
    function start() {
      if (!readyForPasskey || document.hidden || !document.hasFocus() || pending.relayHostedPasskey !== "true") return;
      delete pending.relayHostedPasskey;
      startPasskey();
    }
    function visibilityChanged() {
      if (document.hidden) delete pending.relayHostedPasskey;
      else start();
    }
    window.addEventListener("relay-hosted-passkey", start);
    window.addEventListener("focus", start);
    document.addEventListener("visibilitychange", visibilityChanged);
    start();
    return () => {
      window.removeEventListener("relay-hosted-passkey", start);
      window.removeEventListener("focus", start);
      document.removeEventListener("visibilitychange", visibilityChanged);
    };
  }, [desktop, readyForPasskey, signInPage]);

  useEffect(() => {
    if (desktopAppearance?.integrated && securityChanged) publishDesktopOwnerState({ kind: "guest" });
    if (signInPage && regularLogin && !checkingSession && !announcedGuest.current) {
      announcedGuest.current = true;
      publishDesktopOwnerState({ kind: error ? "unavailable" : "guest" });
    }
    if (!inline || checkingSession || busy) return;
    if (stage === "code") {
      publishDesktopOwnerState({ kind: "code" });
    } else if (stage === "passkey" && !announcedGuest.current) {
      announcedGuest.current = true;
      publishDesktopOwnerState({ kind: error ? "unavailable" : supported ? "guest" : "unsupported" });
    }
  }, [inline, signInPage, regularLogin, checkingSession, busy, stage, supported, securityChanged, error]);

  useEffect(() => {
    if (desktop && stage === "passkey" && error && !busy) passkey.current?.focus();
  }, [desktop, stage, error, busy]);

  if (checkingSession || stage === "return") return null;
  const desktopSigningIn = desktop && stage === "passkey" && busy;
  const alternatives = methods && [...new Set([...methods.profile, ...methods.legacy])];
  const title = t(reauth ? "ownerConfirmation.signInAgain" : "owner.login");
  const hint = stage === "code" ? "ownerTotp.loginHint"
    : !supported && (reauth || alternatives?.length === 0) ? "owner.passkeyUnsupported"
    : securityChanged ? "ownerTotp.signInAgain" : undefined;
  const problem = error ?? (!supported && stage === "passkey" && methods === null ? "unavailable.server" : undefined);
  const feedback = problem && <FailureNotice message={t(problem)} />;
  const codeForm = <form className="owner-login-form" onSubmit={event => { event.preventDefault(); void act(); }}>
    <OwnerCodeField label={t("ownerTotp.code")} code={code} setCode={setCode} field={field}
      busy={busy} invalid={error === "ownerTotp.invalid"} complete />
    {feedback}
    <div className="owner-login-actions">
      <button className="key-button key-primary" type="submit" disabled={busy || !completeOwnerCode(code)}>{t("ownerTotp.verify")}</button>
      <button className="key-button key-secondary" type="button" disabled={busy} onClick={() => void act(true)}>{t(inline ? "common.cancel" : "ownerTotp.back")}</button>
    </div>
  </form>;
  if (desktopAppearance?.integrated && securityChanged) return null;
  if (inline) return stage === "code" ? <EntryFrame title={title} className="owner-sign-in owner-inline-code" hideHeader>
    <section className="owner-login-panel" aria-label={t("ownerTotp.code")} aria-busy={busy}>
      <p className="owner-login-hint">{t("ownerTotp.loginHint")}</p>
      {codeForm}
    </section>
  </EntryFrame> : localRequest ? <output className="sr-only" id="owner-request">{localRequest}</output> : null;
  return <EntryFrame title={title} className="owner-sign-in" hideHeader={desktop}>
    <section className="owner-login-panel" aria-labelledby="owner-login-title" aria-busy={busy && !desktopSigningIn}>
      <h1 id="owner-login-title">{title}</h1>
      {hint && <p className="owner-login-hint">{t(hint)}</p>}
      {stage === "email" && <div className="owner-login-actions">
        <CustomerEmailForm intent={{ ownerSignIn: true }} previewEnabled={false} />
        <button type="button" className="key-button key-secondary" onClick={() => {
          returnFromEmail.current = true;
          setStage("passkey");
        }}>{t("ownerTotp.back")}</button>
      </div>}
      {stage === "code" && codeForm}
      {desktopSigningIn && <p className="owner-login-status" role="status">{t("common.loading")}</p>}
      {stage === "passkey" && !desktopSigningIn && <div className="owner-login-actions">
        {supported && <button ref={passkey} type="button" className="key-button key-primary" disabled={busy}
          onClick={() => void act()}>
          <KeyRound aria-hidden="true" /><span>{t("owner.signInPasskey")}</span>
        </button>}
        {feedback}
        {alternatives && alternatives.length > 0 && <div className="owner-login-alternatives">
          {alternatives.map(method => <button key={method} ref={method === "email" ? emailChoice : undefined}
            type="button" className="key-button key-secondary" disabled={busy}
            onClick={() => void act(false, method)}>
            <CustomerProviderMark method={method} size={18} />
            <span>{method === "email" ? t("customer.signInEmail") : t("ownerIdentity.continue", { provider: ownerMethodLabel(method) })}</span>
          </button>)}
        </div>}
        {reauth && !busy && <a className="key-button key-secondary" href={destination.current}>{t("common.cancel")}</a>}
      </div>}
    </section>
  </EntryFrame>;
}
