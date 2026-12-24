import { useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { OwnerConfirmationCancelled, ownerConfirmationMessage } from "@/api/owner/ownerSession";
import { applyOwnerTotp, cancelOwnerTotp, prepareOwnerTotp, readOwnerTotp, type OwnerTotpAction, type OwnerTotpEnrollment } from "@/api/owner/ownerTotp";
import { Dialog } from "@/components/Dialog";
import { Shield, ShieldCheck } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import type { MessageKey } from "@/i18n/types";
import { ProfileSetting } from "@/features/public/CustomerProfile";
import { TotpEnrollment } from "@/features/public/CustomerTotp";
import { completeOwnerCode, OwnerCodeField } from "./OwnerCodeField";

type Flow = OwnerTotpEnrollment & { action: OwnerTotpAction };
const errors: Record<string, MessageKey> = {
  owner_totp_invalid: "ownerTotp.invalid",
  owner_totp_expired: "ownerTotp.settingsExpired",
  owner_totp_changed: "ownerTotp.settingsExpired",
  owner_totp_rate_limited: "ownerTotp.limited",
};

export function OwnerTotpSettings({ csrf, initiallyEnabled }: { csrf: string; initiallyEnabled: boolean }) {
  const { t } = useLocale();
  const [settings, setSettings] = useState<Awaited<ReturnType<typeof readOwnerTotp>>>();
  const [retry, setRetry] = useState(0);
  const [flow, setFlow] = useState<Flow>();
  const [manage, setManage] = useState(false);
  const [step, setStep] = useState<"qr" | "key" | "verify">("qr");
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const primary = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);

  useEffect(() => readControlOnce(readOwnerTotp, setSettings, err => {
    if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
    else setError(readFailure(err));
  }), [retry]);
  useEffect(() => { if (flow && (step === "verify" || !flow.setup)) field.current?.focus(); }, [flow, step]);

  function close() {
    setManage(false);
    setFlow(undefined);
    setCurrent("");
    setNext("");
    requestAnimationFrame(() => primary.current?.focus());
  }

  async function work(run: () => Promise<void>, submitted = false) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try { await run(); }
    catch (err) {
      if (err instanceof OwnerConfirmationCancelled) {
        if (submitted) close();
        return;
      }
      if (err instanceof ControlError && err.status === 401) location.replace("/admin/login");
      else if (err instanceof ControlError && err.code === "owner_totp_invalid") {
        setError("ownerTotp.invalid");
        setCurrent("");
        setNext("");
        field.current?.focus();
      } else {
        if (submitted) close();
        const reason = ownerConfirmationMessage(err) ?? (err instanceof ControlError && err.code && Object.hasOwn(errors, err.code)
          ? errors[err.code] : undefined);
        if (submitted && !reason) setSettings(undefined);
        setError(reason ?? (submitted ? changeFailure(err, "change.unknown") : readFailure(err)));
      }
    } finally { running.current = false; setBusy(false); }
  }

  function begin(action: OwnerTotpAction) {
    void work(async () => {
      setStep("qr");
      setManage(false);
      setFlow({ ...await prepareOwnerTotp(csrf, action), action });
    });
  }
  function cancel() {
    if (flow) void work(async () => {
      try { await cancelOwnerTotp(csrf, flow.id); }
      finally { close(); }
    });
  }
  function apply() {
    if (flow && (!flow.setup || step === "verify")) void work(async () => {
      await applyOwnerTotp(csrf, flow.id, flow.action, current, next);
      location.replace("/admin/login?security=changed");
    }, true);
  }

  if (settings && !settings.available && !settings.enabled) return null;
  const canManage = settings?.available;
  const enabled = settings?.enabled ?? (retry || error ? undefined : initiallyEnabled);
  const enrolling = flow?.setup && step !== "verify" ? flow.setup : undefined;
  const title = flow ? flow.action === "disable" ? "security.disable" : enrolling ? "security.addAccount" : "security.confirmSetup"
    : "security.title";
  return <div className="profile-security-factor" data-enabled={enabled} aria-busy={busy}>
    <ProfileSetting icon={enabled ? <ShieldCheck /> : <Shield />} label={t("security.title")}>
      {canManage && <button ref={primary} type="button" className="button quiet-button profile-setting-action"
        aria-haspopup="dialog" disabled={busy} onClick={() => enabled ? setManage(true) : begin("enable")}>
        {t(enabled ? "ownerProfile.manage" : "security.enableAction")}
      </button>}
    </ProfileSetting>
    {!flow && !manage && error && (settings ? <WorkspaceFailure message={t(error)} /> : <FailureNotice message={t(error)}>
      <button type="button" className="button quiet-button profile-setting-action" onClick={() => {
        setError(undefined);
        setRetry(count => count + 1);
      }}>{t("change.check")}</button>
    </FailureNotice>)}
    {(manage || flow) && <Dialog title={t(title)} onClose={() => flow ? cancel() : close()}
      dismissible={!busy} className="customer-account-dialog owner-factor-dialog">
      {manage && <div className="owner-factor-actions">
        <button className="button primary-button" type="button" disabled={busy} onClick={() => begin("replace")}>
          {t("ownerTotp.replace")}
        </button>
        <button className="button quiet-button" type="button" disabled={busy} onClick={() => begin("disable")}>
          {t("ownerTotp.disable")}
        </button>
      </div>}
      {enrolling && step !== "verify" && <TotpEnrollment setup={enrolling} method={step} busy={busy} select={setStep} />}
      {flow && !enrolling && <form className="owner-code-form" onSubmit={event => { event.preventDefault(); apply(); }}>
        {flow.action !== "enable" && <OwnerCodeField label={t("ownerTotp.currentCode")} field={field} code={current}
          setCode={setCurrent} busy={busy} invalid={error === "ownerTotp.invalid"} />}
        {flow.action !== "disable" && <OwnerCodeField label={t(flow.action === "replace" ? "ownerTotp.newCode" : "ownerTotp.code")}
          field={flow.action === "enable" ? field : undefined} code={next} setCode={setNext} busy={busy} invalid={error === "ownerTotp.invalid"} />}
        {error === "ownerTotp.invalid" ? <p className="profile-error" role="alert">{t(error)}</p>
          : error && <FailureNotice message={t(error)} />}
        <button type="submit" className={`button ${flow.action === "disable" ? "danger-button" : "primary-button"}`}
          disabled={busy || (flow.action !== "enable" && !completeOwnerCode(current)) || (flow.action !== "disable" && !completeOwnerCode(next))}>
          {t(flow.action === "disable" ? "ownerTotp.disable" : "common.save")}
        </button>
      </form>}
      {manage && error && <FailureNotice message={t(error)} />}
    </Dialog>}
  </div>;
}
