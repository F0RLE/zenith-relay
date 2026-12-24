import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { WorkspacePending } from "@/components/WorkspacePending";
import { ControlError, isUuid } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceFailure } from "../app/WorkspaceFeedback";
import type { CustomerEmailReceipt } from "@/api/customer/customer";
import { beginCustomerTotp, changeCustomerTotp, prepareCustomerTotp, readCustomerTotp, securityError } from "@/api/customer/customerSecurity";
import { CopyButton } from "@/components/CopyButton";
import { Dialog } from "@/components/Dialog";
import { Shield, ShieldCheck } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { CustomerEmailForm } from "./CustomerEmailForm";
import { ProfileAction, ProfileSetting } from "./CustomerProfile";
import { TotpPrompt } from "./TotpPrompt";

type PreparedSetup = Awaited<ReturnType<typeof prepareCustomerTotp>>;
type Setup = Omit<PreparedSetup, "enrollment"> & { enrollment?: string };
type Method = "qr" | "key";
type EnrollmentStep = Method | "verify";
type Flow = { mode: "enable"; setup: Setup; step: EnrollmentStep } | { mode: "disable"; codeRequired: boolean }
  | { mode: "email"; receipt: CustomerEmailReceipt | undefined };

type TotpActions = {
  read: (signal?: AbortSignal) => ReturnType<typeof readCustomerTotp>;
  prepare: (confirmation?: string) => Promise<Setup>;
  change: (enable: boolean, code?: string, enrollment?: string) => Promise<void>;
};

type Verification = {
  result: string | null;
  confirmation: string | null;
  previewEnabled: boolean;
  begin: (locale: string, email?: string, signal?: AbortSignal) => ReturnType<typeof beginCustomerTotp>;
};

export function TotpEnrollment({ setup, method, busy, select }: {
  setup: Setup;
  method: Method;
  busy: boolean;
  select: (step: EnrollmentStep) => void;
}) {
  const { t } = useLocale();
  const intro = useRef<HTMLParagraphElement>(null);
  useEffect(() => { intro.current?.focus({ preventScroll: true }); }, []);
  const cells = useMemo(() => Array.from(setup.modules, (v, i) =>
    v === "1" ? `M${i % setup.size} ${Math.floor(i / setup.size)}h1v1h-1z` : "").join(""), [setup]);
  return <div className="customer-totp-setup">
    <p ref={intro} className="customer-profile-note" tabIndex={-1} data-initial-focus aria-live="polite">
      {t(method === "key" ? "security.enterSetupKey" : "security.scanSetupQr")}
    </p>
    <div className="profile-segmented customer-totp-methods" role="group" aria-label={t("security.setupMethod")}>
      <button type="button" aria-pressed={method === "key"} disabled={busy} onClick={() => select("key")}>
        {t("security.setupKey")}
      </button>
      <button type="button" aria-pressed={method === "qr"} disabled={busy} onClick={() => select("qr")}>
        {t("security.setupQr")}
      </button>
    </div>
    {method === "qr"
      ? <div className="customer-totp-qr">
        <svg viewBox={`-4 -4 ${setup.size + 8} ${setup.size + 8}`} role="img"
          aria-label={t("security.qr")} shapeRendering="crispEdges">
          <rect x="-4" y="-4" width={setup.size + 8} height={setup.size + 8} fill="white" /><path d={cells} fill="black" />
        </svg>
      </div>
      : <div className="customer-totp-key">
        <code dir="ltr">{setup.secret}</code><CopyButton text={setup.secret} label={t("security.copySetupKey")} compact />
      </div>}
    <button type="button" className="button primary-button customer-totp-next" onClick={() => select("verify")}>
      {t("security.setupNext")}
    </button>
  </div>;
}

export function CustomerTotp({ csrf, result, confirmation, previewEnabled }: {
  csrf: string; result: string | null; confirmation: string | null; previewEnabled: boolean;
}) {
  const actions = useMemo<TotpActions>(() => ({
    read: readCustomerTotp,
    prepare: confirmation => prepareCustomerTotp(csrf, confirmation ?? ""),
    change: (enable, code, enrollment) => changeCustomerTotp(csrf, enable, code, enrollment),
  }), [csrf]);
  return <CustomerTotpSettings actions={actions} verification={{ result, confirmation, previewEnabled,
    begin: (locale, email, signal) => beginCustomerTotp(csrf, locale, previewEnabled, email, signal) }} />;
}

function CustomerTotpSettings({ actions, verification }: {
  actions: TotpActions; verification: Verification;
}) {
  const { locale, t } = useLocale();
  const description = useId();
  const [enabled, setEnabled] = useState<boolean>();
  const [flow, setFlow] = useState<Flow>();
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const running = useRef(false);
  const returned = useRef(false);
  const result = verification.result;
  const confirmation = verification.confirmation;
  const fail = useCallback((err: unknown) => {
    if (err instanceof ControlError && err.status === 401) location.replace("/login");
    else setError(securityError(err, readFailure(err)));
  }, []);

  useEffect(() => {
    const request = new AbortController();
    void actions.read(request.signal).then(status => {
      if (!request.signal.aborted) setEnabled(status.enabled);
    }).catch(err => { if (!request.signal.aborted) fail(err); });
    return () => request.abort();
  }, [actions, revision, fail]);

  const act = useCallback(async (fn: () => Promise<void>) => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try { await fn(); }
    catch (err) { fail(err); }
    finally { running.current = false; setBusy(false); }
  }, [fail]);
  useEffect(() => {
    if (!result || returned.current || (result === "finish" && enabled === undefined)) return;
    returned.current = true;
    const url = new URL(location.href);
    url.searchParams.delete("totp");
    url.searchParams.delete("totp_confirmation");
    history.replaceState(history.state, "", url);
    if (result === "finish" && isUuid(confirmation) && enabled === false) {
      void act(async () => setFlow({ mode: "enable", step: "qr", setup: await actions.prepare(confirmation) }));
    } else {
      setError(result === "denied" ? "security.confirmationCancelled" : result === "busy" ? "customer.rateLimited"
        : result === "unavailable" ? "unavailable.server" : "security.expired");
    }
  }, [actions, act, confirmation, enabled, result]);
  function finish() {
    setFlow(undefined);
    setError(undefined);
    requestAnimationFrame(() => trigger.current?.focus());
  }
  const close = () => { if (!running.current) finish(); };
  const enrollment = flow?.mode === "enable" ? flow : undefined;
  const unlink = flow?.mode === "disable" ? flow : undefined;
  const step = enrollment?.step;
  const add = step === "qr" || step === "key";
  const title = enrollment ? (add ? "security.addAccount" : "security.confirmSetup") : "security.disable";
  function select(step: EnrollmentStep) {
    if (!enrollment || enrollment.step === step || running.current) return;
    setError(undefined);
    setFlow({ ...enrollment, step });
  }
  async function begin() {
    if (enabled) {
      const status = await actions.read();
      setEnabled(status.enabled);
      if (status.enabled) setFlow({ mode: "disable", codeRequired: !status.canUnlinkWithoutCode });
    } else {
      const next = await verification.begin(locale);
      if (next.kind === "provider") location.assign(next.url);
      else setFlow({ mode: "email", receipt: next.receipt });
    }
  }
  const save = (code?: string) => void act(async () => {
    const enable = !!enrollment;
    try {
      await actions.change(enable, code, enrollment?.setup.enrollment);
    } catch (err) {
      if (!enable && code === undefined && err instanceof ControlError && err.code === "customer_totp_code_required") {
        setFlow({ mode: "disable", codeRequired: true });
        return;
      }
      if (err instanceof ControlError && err.status === 401) throw err;
      const problem = securityError(err, changeFailure(err, "change.unknown"));
      if (problem === "change.unknown" || problem === "change.timeout" || problem === "change.invalidReply"
        || problem === "change.conflict" || problem === "read.missing") {
        setFlow(undefined);
        setEnabled(undefined);
      }
      setError(problem);
      return;
    }
    setEnabled(enable);
    finish();
  });
  return <div className="profile-security-factor" data-enabled={enabled}>
    <ProfileSetting icon={enabled ? <ShieldCheck /> : <Shield />}
      label={<>
        <h3>{t("security.title")}</h3>
        {enabled === undefined && !error && <WorkspacePending className="customer-profile-note" />}
      </>}>
      {enabled !== undefined && <ProfileAction ref={trigger}
        aria-label={t(enabled ? "security.disable" : "security.enable")} aria-describedby={description}
        aria-disabled={busy || undefined} aria-busy={busy || undefined} onClick={() => void act(begin)}>
        {t(enabled ? "security.confirmDisable" : busy ? "unavailable.connecting" : "security.enableAction")}
      </ProfileAction>}
    </ProfileSetting>
    <span className="sr-only" id={description}>{t("security.signInCode")}</span>
    {enabled !== undefined && <span className="sr-only" role="status">{t(enabled ? "security.enabled" : "security.disabled")}</span>}
    {!flow && error && (enabled !== undefined ? <WorkspaceFailure message={t(error)} /> : <FailureNotice message={t(error)}>
      <button type="button" className="button" onClick={() => {
        setError(undefined); setRevision(n => n + 1);
      }}>{t("change.check")}</button>
    </FailureNotice>)}
    {flow?.mode === "email" && <Dialog title={t("security.confirmIdentity")} onClose={close} className="customer-account-dialog">
      <CustomerEmailForm previewEnabled={verification.previewEnabled} confirmation={{
        initial: flow.receipt,
        send: async (email, locale, signal) => {
          const next = await verification.begin(locale, email, signal);
          if (next.kind !== "email" || !next.receipt) throw new Error("Email not acknowledged");
          return next.receipt;
        },
      }} onSessionExpired={() => location.replace("/login")} />
    </Dialog>}
    {flow && flow.mode !== "email" && <Dialog title={t(title)} onClose={close} dismissible={!busy} className="customer-totp-dialog">
      {add && enrollment && <TotpEnrollment setup={enrollment.setup}
        method={step} busy={busy} select={select} />}
      {unlink && <p className="customer-profile-note">{t("security.disableNote")}</p>}
      {unlink && !unlink.codeRequired && <>
        {error && <p className="profile-error" role="alert">{t(error)}</p>}
        <div className="profile-inline">
          <button type="button" className="button danger-button" data-initial-focus disabled={busy} onClick={() => save()}>
            {t("security.confirmDisable")}
          </button>
        </div>
      </>}
      {(step === "verify" || unlink?.codeRequired) && <TotpPrompt destructive={!!unlink} acceptRecovery={!!unlink}
        submitLabel={enrollment ? "common.save" : "security.confirmDisable"}
        busy={busy} error={error} {...(unlink && { cancel: close })} submit={save} />}
    </Dialog>}
  </div>;
}
