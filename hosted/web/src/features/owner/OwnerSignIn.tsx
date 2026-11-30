import { useEffect, useRef, useState } from "react";
import { cancelOwnerCode, OwnerApiError, readOwnerOverview, signInOwner, supportsOwnerPasskey, verifyOwnerCode } from "../../api/ownerSession";
import { beginOwnerIdentity, finishOwnerIdentity, ownerMethodLabel, readOwnerMethods, type OwnerMethod } from "../../api/ownerIdentity";
import { ownerSignInDestination } from "../../api/ownerUsage";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { EntryFrame } from "../public/EntryFrame";
import { completeOwnerCode, OwnerCodeField } from "./OwnerCodeField";

export function OwnerSignIn() {
  const { t } = useLocale();
  const supported = supportsOwnerPasskey();
  const [identityReturn] = useState(new URLSearchParams(location.search).get("identity"));
  const [reauth] = useState(new URLSearchParams(location.search).get("reauth") === "passkey");
  const [stage, setStage] = useState<"passkey" | "code" | "return">(
    identityReturn === "finish" || identityReturn === "link" ? "return" : "passkey",
  );
  const [methods, setMethods] = useState<OwnerMethod[]>([]);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey | undefined>(identityReturn === "failed" ? "ownerIdentity.failed" : undefined);
  const destination = useRef(ownerSignInDestination(location.search, reauth));
  const running = useRef(false);
  const passkey = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const prompted = useRef(false);
  const securityChanged = new URLSearchParams(location.search).get("security") === "changed";

  useEffect(() => {
    if (reauth) return;
    const controller = new AbortController();
    void readOwnerMethods(controller.signal).then(setMethods).catch(() => {});
    return () => controller.abort();
  }, [reauth]);

  useEffect(() => {
    if (identityReturn === "failed") history.replaceState(null, "", "/admin/login");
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
        if (result.step === "signed-in") { location.replace(result.target); return; }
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
    if (stage === "code") {
      prompted.current = true;
      field.current?.focus();
    } else if (prompted.current) passkey.current?.focus();
  }, [stage]);

  async function act(cancel = false, method?: OwnerMethod) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try {
      if (cancel) {
        await cancelOwnerCode();
        setCode("");
        setStage("passkey");
        return;
      }
      if (method) {
        location.assign(await beginOwnerIdentity(method, "?" + new URLSearchParams({ return: destination.current })));
        return;
      }
      if (stage === "passkey" && await signInOwner() === "code") {
        setStage("code");
        return;
      }
      if (stage === "code") await verifyOwnerCode(code);
      location.replace(destination.current);
    } catch (err) {
      if (err instanceof OwnerApiError && err.code === "owner_totp_invalid") {
        setError("ownerTotp.invalid");
        setCode("");
        field.current?.focus();
      } else if (err instanceof OwnerApiError && err.code === "owner_totp_expired") {
        setError("ownerTotp.expired");
        setCode("");
        setStage("passkey");
      } else if (err instanceof OwnerApiError && err.status === 429) {
        setError(stage === "code" ? "ownerTotp.limited" : "owner.loginBusy");
        setCode("");
        setStage("passkey");
      } else {
        setError(stage === "code" || (err instanceof OwnerApiError && err.status === 503) ? "unavailable.server"
          : method ? "ownerIdentity.failed" : "owner.loginFailed");
      }
    } finally { running.current = false; setBusy(false); }
  }

  const title = t(reauth ? "ownerConfirmation.signInAgain" : "owner.login");
  return <EntryFrame title={title}><section className="owner-login-panel" aria-labelledby="owner-login-title" aria-busy={busy || stage === "return"}>
    <h1 id="owner-login-title">{title}</h1>
    {stage === "return" ? <p role="status">{t("ownerIdentity.finishing")}</p> : stage === "code" ? <>
      <p>{t("ownerTotp.loginHint")}</p>
      <form className="owner-code-form" onSubmit={event => { event.preventDefault(); void act(); }}>
        <OwnerCodeField label={t("ownerTotp.code")} code={code} setCode={setCode} field={field}
          busy={busy} invalid={error === "ownerTotp.invalid"} complete />
        {error && <p role="alert">{t(error)}</p>}
        <div className="owner-code-actions">
          <button className="key-button key-primary" type="submit" disabled={busy || !completeOwnerCode(code)}>{t("ownerTotp.verify")}</button>
          <button className="key-button key-secondary" type="button" disabled={busy} onClick={() => void act(true)}>{t("ownerTotp.back")}</button>
        </div>
      </form>
    </> : <>
      <p>{t(securityChanged ? "ownerTotp.signInAgain" : methods.length ? "ownerIdentity.choose"
        : supported ? "owner.loginHint" : "owner.passkeyUnsupported")}</p>
      {error && <p role="alert">{t(error)}</p>}
      <div className="owner-code-actions">
        {supported && <button ref={passkey} className="key-button key-primary" disabled={busy}
          onClick={() => void act()}>{t("owner.signInPasskey")}</button>}
        {methods.map(method => <button key={method} type="button" className="key-button key-secondary" disabled={busy}
          onClick={() => void act(false, method)}>{t("ownerIdentity.continue", { provider: ownerMethodLabel(method) })}</button>)}
        {reauth && !busy && <a className="key-button key-secondary" href={destination.current}>{t("common.cancel")}</a>}
      </div>
    </>}
  </section></EntryFrame>;
}
