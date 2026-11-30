import { useEffect, useId, useMemo, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { changeCustomerTotp, prepareCustomerTotp, readCustomerTotp, securityError } from "../../api/customerSecurity";
import { CopyButton } from "../../components/CopyButton";
import { Dialog } from "../../components/Dialog";
import { Shield, ShieldCheck } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { ProfileAction, ProfileSetting } from "./CustomerProfile";
import { TotpPrompt } from "./TotpPrompt";

type PreparedSetup = Awaited<ReturnType<typeof prepareCustomerTotp>>;
type Setup = Omit<PreparedSetup, "enrollment" | "recovery"> & { enrollment?: string; recovery?: string };
type Method = "qr" | "key";
type Flow = { mode: "enable"; setup: Setup; method: Method; step: "add" | "verify" } | { mode: "disable" };

type TotpActions = {
  read: (signal: AbortSignal) => Promise<boolean>;
  prepare: () => Promise<Setup>;
  change: (enable: boolean, code: string, enrollment?: string) => Promise<void>;
};

function TotpEnrollment({ setup, preview, method, select, next }: {
  setup: Setup;
  preview: boolean;
  method: Method;
  select: (method: Method) => void;
  next: () => void;
}) {
  const { t } = useLocale();
  const intro = useRef<HTMLParagraphElement>(null);
  useEffect(() => { intro.current?.focus({ preventScroll: true }); }, []);
  const cells = useMemo(() => Array.from(setup.modules, (v, i) =>
    v === "1" ? `M${i % setup.size} ${Math.floor(i / setup.size)}h1v1h-1z` : "").join(""), [setup]);
  return <div className="customer-totp-setup">
    <p ref={intro} className="customer-profile-note" tabIndex={-1} data-initial-focus>
      {t(preview ? "security.previewSetup" : "security.setupInstructions")}
    </p>
    <div className="profile-segmented customer-totp-methods" role="group" aria-label={t("security.setupMethod")}>
      <button type="button" aria-pressed={method === "key"} onClick={() => select("key")}>
        {t("security.setupKey")}
      </button>
      <button type="button" aria-pressed={method === "qr"} onClick={() => select("qr")}>
        {t("security.setupQr")}
      </button>
    </div>
    {method === "qr"
      ? <div className="customer-totp-qr">
        <svg viewBox={`-4 -4 ${setup.size + 8} ${setup.size + 8}`} role="img"
          aria-label={t(preview ? "security.previewQr" : "security.qr")} shapeRendering="crispEdges">
          <rect x="-4" y="-4" width={setup.size + 8} height={setup.size + 8} fill="white" /><path d={cells} fill="black" />
        </svg>
      </div>
      : <div className="customer-totp-copy customer-totp-key">
        <code dir="ltr">{setup.secret}</code><CopyButton text={setup.secret} label={t("security.copySetupKey")} compact />
      </div>}
    <button type="button" className="button primary-button customer-totp-next" onClick={next}>{t("security.setupNext")}</button>
  </div>;
}

export function CustomerTotp({ csrf, onChange }: { csrf: string; onChange: () => void }) {
  const actions = useMemo<TotpActions>(() => ({
    read: readCustomerTotp,
    prepare: () => prepareCustomerTotp(csrf),
    change: (enable, code, enrollment) => changeCustomerTotp(csrf, enable, code, enrollment),
  }), [csrf]);
  return <CustomerTotpSettings actions={actions} onChange={onChange} />;
}

export function CustomerTotpSettings({ actions, onChange, previewCode }: {
  actions: TotpActions; onChange?: () => void; previewCode?: string;
}) {
  const { t } = useLocale();
  const description = useId();
  const [enabled, setEnabled] = useState<boolean>();
  const [flow, setFlow] = useState<Flow>();
  const [error, setError] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const running = useRef(false);

  useEffect(() => {
    const request = new AbortController();
    void actions.read(request.signal).then(value => {
      if (!request.signal.aborted) setEnabled(value);
    }).catch(err => { if (!request.signal.aborted) fail(err); });
    return () => request.abort();
  }, [actions, revision]);

  function fail(err: unknown) {
    if (err instanceof ControlError && err.status === 401) location.replace("/login");
    else setError(securityError(err));
  }
  async function act(fn: () => Promise<void>) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    try { await fn(); }
    catch (err) { fail(err); }
    finally { running.current = false; setBusy(false); }
  }
  function finish() {
    setFlow(undefined);
    setError(undefined);
    requestAnimationFrame(() => trigger.current?.focus());
  }
  const close = () => { if (!running.current) finish(); };
  const enrollment = flow?.mode === "enable" ? flow : undefined;
  const recovery = enrollment?.setup.recovery;
  const add = enrollment?.step === "add";
  const title = enrollment ? (add ? "security.addAccount" : "security.confirmSetup") : "security.disable";
  return <div className="profile-security-factor" data-enabled={enabled}>
    <ProfileSetting icon={enabled ? <ShieldCheck /> : <Shield />}
      label={<>
        <h3>{t("security.title")}</h3>
        {enabled === undefined && !error && <p className="customer-profile-note" role="status">{t("unavailable.connecting")}</p>}
      </>}>
      {enabled !== undefined && <ProfileAction ref={trigger}
        aria-label={t(enabled ? "security.disable" : "security.enable")} aria-describedby={description}
        aria-disabled={busy || undefined} aria-busy={busy || undefined} onClick={() => void act(async () => {
          setFlow(enabled ? { mode: "disable" } : { mode: "enable", step: "add", method: "qr", setup: await actions.prepare() });
        })}>{t(enabled ? "security.confirmDisable" : "security.enableAction")}</ProfileAction>}
    </ProfileSetting>
    <span className="sr-only" id={description}>{t("security.signInCode")}</span>
    {enabled !== undefined && <span className="sr-only" role="status">{t(enabled ? "security.enabled" : "security.disabled")}</span>}
    {!flow && error && <div className="profile-inline">
      <p className="profile-error" role="alert">{t(error)}</p>
      {error === "security.reauthenticate" && <a className="button" href="/login">{t("security.signInAgain")}</a>}
      {enabled === undefined && <button type="button" className="button" onClick={() => {
        setError(undefined); setRevision(n => n + 1);
      }}>{t("common.retry")}</button>}
    </div>}
    {flow && <Dialog title={t(title)} onClose={close} dismissible={!busy} className="customer-totp-dialog">
      {add && enrollment ? <TotpEnrollment setup={enrollment.setup} preview={!!previewCode} method={enrollment.method}
        select={method => setFlow({ ...enrollment, method })} next={() => setFlow({ ...enrollment, step: "verify" })} />
        : <>
          {recovery && <div className="profile-recovery">
            <strong>{t("security.recoveryCode")}</strong>
            <p>{t("security.keepRecovery")}</p>
            <div className="customer-totp-copy"><code dir="ltr">{recovery}</code>
              <CopyButton text={recovery} label={t("security.copyRecovery")} compact /></div>
          </div>}
          {!enrollment && <p className="customer-profile-note">{t("security.disableNote")}</p>}
          <TotpPrompt destructive={!enrollment} acceptRecovery={!enrollment && !previewCode}
            submitLabel={enrollment ? "security.confirmEnable" : "security.confirmDisable"}
            hint={previewCode ? t("security.previewCode", { code: previewCode }) : undefined}
            busy={busy} error={error} cancelLabel={enrollment ? "security.setupBack" : undefined}
            cancel={enrollment ? () => { setError(undefined); setFlow({ ...enrollment, step: "add" }); } : close}
            submit={code => void act(async () => {
              await actions.change(!!enrollment, code, enrollment?.setup.enrollment);
              setEnabled(!!enrollment);
              finish();
              onChange?.();
            })} />
          {error === "security.reauthenticate" && <a className="button" href="/login">{t("security.signInAgain")}</a>}
        </>}
    </Dialog>}
  </div>;
}
