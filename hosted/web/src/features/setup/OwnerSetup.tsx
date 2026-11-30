import { useRef, useState } from "react";
import { createPasskey, getAssertion } from "../../api/ownerSession";
import { useLocale } from "../../i18n/LocaleProvider";
import { EntryFrame } from "../public/EntryFrame";

type Proof = { token: string; options: PublicKeyCredentialRequestOptionsJSON };

async function send<T>(
  step: "start" | "register" | "prove", token: string, data: unknown, acceptCookie = false,
): Promise<T> {
  const r = await fetch(`/api/hosted/v1/setup/${step}`, {
    method: "POST", credentials: acceptCookie ? "same-origin" : "omit",
    mode: "same-origin", redirect: "error", cache: "no-store",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(data), signal: AbortSignal.timeout(10000),
  });
  if (!r.ok || !r.headers.get("Content-Type")?.startsWith("application/json")) throw new Error("Setup unavailable");
  const result = await r.json();
  if (result?.meta?.api_version !== "1" || !result.data) throw new Error("Incompatible setup API");
  return result.data;
}

export function OwnerSetup({ recovery = false }: { recovery?: boolean }) {
  const { t } = useLocale();
  const title = t(recovery ? "setup.recovery" : "setup.owner");
  const code = useRef<HTMLInputElement>(null);
  const [proof, setProof] = useState<Proof>();
  const [phase, setPhase] = useState<"ready" | "busy" | "done" | "failed">("ready");
  const running = useRef(false);
  async function proceed() {
    if (running.current) return;
    running.current = true;
    setPhase("busy");
    try {
      if (!proof) {
        const token = code.current?.value.trim();
        if (code.current) code.current.value = "";
        if (!token) throw new Error("Missing setup code");
        const begin = await send<{ session: string; options: { publicKey: PublicKeyCredentialCreationOptionsJSON } }>("start", token, {});
        const key = await createPasskey(begin.options.publicKey);
        const options = await send<{ publicKey: PublicKeyCredentialRequestOptionsJSON }>("register", begin.session, key);
        setProof({ token: begin.session, options: options.publicKey });
        setPhase("ready");
      } else {
        const key = await getAssertion(proof.options);
        setProof(undefined);
        const saved = await send<{ owner_bound: boolean; continue_to_admin?: true }>(
          "prove", proof.token, key, !recovery,
        );
        if (saved.owner_bound !== true) throw new Error("Owner not confirmed");
        if (saved.continue_to_admin === true && !recovery) {
          // If the exchange fails after enrollment, /admin still offers normal passkey sign-in.
          await fetch("/api/hosted/v1/auth/admin/sign-in/first-owner", {
            method: "POST", credentials: "same-origin", mode: "same-origin", redirect: "error",
            cache: "no-store", signal: AbortSignal.timeout(10000),
          }).catch(() => undefined);
          location.replace("/admin");
          return;
        }
        setPhase("done");
      }
    } catch {
      setProof(undefined);
      setPhase("failed");
    } finally {
      running.current = false;
    }
  }
  return <EntryFrame title={title} standalone>
      <h1>{title}</h1>
      {phase === "done" ? <p role="status">{t(recovery ? "setup.recovered" : "setup.saved")}</p>
        : phase === "failed" ? <p role="alert">{t(recovery ? "setup.recoveryFailed" : "setup.failed")}</p>
        : <form className="owner-setup-form" onSubmit={event => { event.preventDefault(); void proceed(); }} aria-busy={phase === "busy"}>
          {!proof && <label>{t(recovery ? "setup.recoveryCode" : "setup.code")}<input ref={code} type="password" autoComplete="off" spellCheck={false} required maxLength={64} disabled={phase === "busy"} /></label>}
          <button className="key-button key-primary" type="submit" disabled={phase === "busy"}>{t(!proof ? "setup.register" : recovery ? "setup.replace" : "setup.confirm")}</button>
        </form>}
  </EntryFrame>;
}
