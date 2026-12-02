import { useEffect, useRef, useState } from "react";
import { ControlError, control, controlResponse, record } from "../../api/control";
import { createPasskey, getAssertion, supportsOwnerPasskey } from "../../api/ownerSession";
import { KeyRound, ShieldCheck } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { EntryFrame } from "../public/EntryFrame";
import "./owner-setup.css";

type SetupEntry = { mode: "installer"; takeToken: (() => string | undefined) | undefined }
  | { mode: "local" | "recovery" };
type Step = { kind: "start" | "done" | "failed" }
  | { kind: "create"; token: string; options: PublicKeyCredentialCreationOptionsJSON }
  | { kind: "verify"; token: string; options: PublicKeyCredentialRequestOptionsJSON };

export function readSetupEntry(): SetupEntry | undefined {
  const path = location.pathname + location.search;
  const installer = path === "/admin/login?setup=owner";
  let secret: string | undefined;
  if (location.hash.startsWith("#owner-setup=")) {
    if (installer) secret = /^#owner-setup=([a-f0-9]{64})$/.exec(location.hash)?.[1];
    history.replaceState(history.state, "", path);
  }
  if (installer) return { mode: "installer", takeToken: secret ? () => {
    const token = secret;
    secret = undefined;
    return token;
  } : undefined };
  if (location.pathname === "/setup/owner") return { mode: "local" };
  if (location.pathname === "/setup/recovery") return { mode: "recovery" };
}

function send(
  step: "start" | "register" | "prove", token: string, data: unknown, acceptCookie = false,
) {
  return control(`setup/${step}`, {
    method: "POST", credentials: acceptCookie ? "same-origin" : "omit",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(data),
  });
}

export function OwnerSetup({ entry }: { entry: SetupEntry }) {
  const { t } = useLocale();
  const installer = entry.mode === "installer";
  const recovery = entry.mode === "recovery";
  const supported = supportsOwnerPasskey()
    && typeof PublicKeyCredential.parseCreationOptionsFromJSON === "function"
    && typeof PublicKeyCredential.prototype.toJSON === "function"
    && typeof navigator.credentials?.create === "function"
    && typeof navigator.credentials?.get === "function";
  const code = useRef<HTMLInputElement>(null);
  const action = useRef<HTMLButtonElement>(null);
  const [step, setStep] = useState<Step>({ kind: "start" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const running = useRef(false);
  const verify = step.kind === "verify";
  const missing = installer && !entry.takeToken;
  const done = step.kind === "done";
  const failed = step.kind === "failed";
  const active = supported && !missing && !done && !failed;
  const title = t(recovery ? "setup.recovery" : installer ? "setup.installTitle" : "setup.owner");

  useEffect(() => {
    if (verify && !busy) action.current?.focus();
  }, [verify, busy]);

  async function proceed() {
    if (running.current || !active) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    let prompt = false;
    try {
      if (step.kind === "verify") {
        prompt = true;
        const key = await getAssertion(step.options);
        prompt = false;
        const saved = await send("prove", step.token, key, !recovery);
        if (saved.owner_bound !== true) throw new Error("Owner not confirmed");
        if (saved.continue_to_admin === true && !recovery) {
          // If the exchange fails after enrollment, /admin still offers normal passkey sign-in.
          setStep({ kind: "done" });
          await controlResponse("auth/admin/sign-in/first-owner", { method: "POST" }).catch(() => undefined);
          location.replace("/admin");
          return;
        }
        setStep({ kind: "done" });
        return;
      }
      let creation = step.kind === "create" ? step : undefined;
      if (!creation) {
        const token = installer ? entry.takeToken?.() : code.current?.value.trim();
        if (code.current) code.current.value = "";
        if (!token) throw new Error("Missing setup authorization");
        const begin = await send("start", token, {});
        if (typeof begin.session !== "string" || !/^[a-f0-9]{64}$/.test(begin.session)
          || !record(begin.options) || !record(begin.options.publicKey)) throw new Error("Invalid setup options");
        creation = { kind: "create", token: begin.session,
          options: begin.options.publicKey as unknown as PublicKeyCredentialCreationOptionsJSON };
        setStep(creation);
      }
      prompt = true;
      const key = await createPasskey(creation.options);
      prompt = false;
      const options = await send("register", creation.token, key);
      if (!record(options.publicKey)) throw new Error("Invalid passkey verification options");
      setStep({ kind: "verify", token: creation.token,
        options: options.publicKey as unknown as PublicKeyCredentialRequestOptionsJSON });
    } catch (err) {
      if (prompt && err instanceof DOMException && (err.name === "NotAllowedError" || err.name === "AbortError")) {
        setError("setup.promptCancelled");
      } else {
        setStep({ kind: "failed" });
        setError(installer
          ? err instanceof ControlError && [403, 404, 409].includes(err.status) ? "setup.linkExpired" : "setup.installFailed"
          : recovery ? "setup.recoveryFailed" : "setup.failed");
      }
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  return <EntryFrame title={title} standalone>
    <section className="owner-enrollment" aria-labelledby="owner-enrollment-title">
      <h1 id="owner-enrollment-title">{title}</h1>
      {done ? <p role="status">{t(recovery ? "setup.recovered" : "setup.saved")}</p>
        : missing ? <p>{t("setup.linkRequired")}</p>
        : failed ? <p role="alert">{error && t(error)}</p>
        : !supported ? <p>{t(installer ? "setup.linkUnsupported" : "owner.passkeyUnsupported")}</p>
        : <>
          <p>{t(verify ? "setup.verifyHint" : recovery ? "setup.recoveryHint" : "setup.createHint")}</p>
          <ol className="owner-enrollment-steps" role="list" aria-label={t("setup.steps")}>
            <li aria-current={verify ? undefined : "step"}>{t("setup.stepCreate")}</li>
            <li aria-current={verify ? "step" : undefined}>{t("setup.stepVerify")}</li>
          </ol>
          {error && <p role="alert">{t(error)}</p>}
          <form className="owner-setup-form" onSubmit={event => { event.preventDefault(); void proceed(); }} aria-busy={busy}>
            {!installer && step.kind === "start" && <label>{t(recovery ? "setup.recoveryCode" : "setup.code")}
              <input ref={code} type="password" autoComplete="off" spellCheck={false} required maxLength={64} disabled={busy} />
            </label>}
            <button ref={action} className="key-button key-primary" type="submit" disabled={busy}>
              {verify ? <ShieldCheck /> : <KeyRound />}
              {t(busy ? "setup.waiting" : verify ? recovery ? "setup.replace" : "setup.confirm" : "setup.register")}
            </button>
          </form>
        </>}
      {installer && (missing || failed) && <a className="entry-account-link" href="/admin/login">{t("setup.adminSignIn")}</a>}
    </section>
  </EntryFrame>;
}
