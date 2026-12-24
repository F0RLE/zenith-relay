import { useEffect, useId, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { beginCustomerEmail, type CustomerEmailReceipt } from "@/api/customer/customer";
import { CopyButton } from "@/components/CopyButton";
import { Dialog } from "@/components/Dialog";
import { ArrowRight } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import "./customer-email.css";

type EmailIntent = Parameters<typeof beginCustomerEmail>[2];
const RESEND_DELAY_MS = 30_000;

function sendProblem(error: unknown): MessageKey {
  if (error instanceof ControlError) {
    if (error.status === 429) return "customer.rateLimited";
    if (error.code === "customer_email_preview_address") return "customer.emailPreviewHint";
    if (error.code === "invalid_customer_email") return "customer.emailInvalid";
    if (error.code === "customer_email_delivery") return "customer.emailSendFailed";
    if (error.code === "customer_totp_email_mismatch") return "security.emailMismatch";
    if (error.code === "service_paused") return "customer.maintenance";
    if (error.code === "customer_recent_login_required") return "customer.linkReauthenticate";
    if (error.code === "customer_login_method_conflict") return "customer.linkConflict";
  }
  return "customer.emailSendUnknown";
}

type Confirmation = {
  initial: CustomerEmailReceipt | undefined;
  send: (email: string | undefined, locale: string, signal: AbortSignal) => Promise<CustomerEmailReceipt>;
};

export function CustomerEmailForm({ intent, confirmation, previewEnabled, onSessionExpired }: {
  previewEnabled: boolean; onSessionExpired?: () => void;
} & ({ intent: EmailIntent; confirmation?: never } | { confirmation: Confirmation; intent?: never })) {
  const { locale, t } = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const status = useRef<HTMLHeadingElement>(null);
  const request = useRef<AbortController | undefined>(undefined);
  const [address, setAddress] = useState("");
  const [receipt, setReceipt] = useState(confirmation?.initial);
  const [working, setWorking] = useState(false);
  const [cooldown, setCooldown] = useState(!!confirmation?.initial);
  const [problem, setProblem] = useState<MessageKey>();
  const [showPreview, setShowPreview] = useState(false);
  const waiting = receipt !== undefined;
  const invalid = problem === "customer.emailInvalid" || problem === "customer.emailPreviewHint" || problem === "security.emailMismatch";
  useEffect(() => {
    if (waiting) status.current?.focus({ preventScroll: true });
    else input.current?.focus({ preventScroll: true });
  }, [waiting]);
  useEffect(() => () => request.current?.abort(), []);
  useEffect(() => {
    if (!receipt) return;
    const timer = window.setTimeout(() => setCooldown(false), RESEND_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [receipt]);

  async function send(email: string | undefined) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setWorking(true);
    setProblem(undefined);
    try {
      const next = confirmation ? await confirmation.send(email, locale, controller.signal)
        : { ...(email && { email }), preview: await beginCustomerEmail(email ?? "", locale, intent, previewEnabled, controller.signal) };
      if (controller.signal.aborted) return;
      setReceipt(next);
      setCooldown(true);
    } catch (error) {
      if (!controller.signal.aborted) {
        if (onSessionExpired && error instanceof ControlError && error.status === 401) onSessionExpired();
        else setProblem(sendProblem(error));
      }
    } finally {
      request.current = undefined;
      if (!controller.signal.aborted) setWorking(false);
    }
  }

  const problemText = problem && <p id={`${id}-error`} className="customer-email-error" role="alert">{t(problem)}</p>;
  if (receipt) return <div className="customer-email-flow">
    <div className="customer-email-receipt">
      <h3 tabIndex={-1} ref={status} data-initial-focus>{t(receipt.preview ? "customer.emailPreviewReady" : "customer.emailSent")}</h3>
      {receipt.email && <p className="customer-email-address" dir="ltr">{receipt.email}</p>}
      <p className="customer-email-help">{t("customer.emailSameBrowser")}</p>
    </div>
    {problemText}
    {receipt.preview && <button type="button" className="customer-email-action key-button key-primary" aria-haspopup="dialog"
      onClick={() => setShowPreview(true)}>{t("customer.emailPreview")}<ArrowRight aria-hidden="true" /></button>}
    <div className="customer-email-tools">
      {!confirmation && <button className="customer-email-text-action" type="button" aria-disabled={working} onClick={() => {
        if (working) return;
        setProblem(undefined);
        setReceipt(undefined);
      }}>{t("customer.emailChange")}</button>}
      <button className="customer-email-text-action" type="button" aria-disabled={working || cooldown}
        onClick={() => { if (!working && !cooldown) void send(receipt.email); }}>
        {t(working ? "customer.emailSending" : "customer.emailResend")}
      </button>
    </div>
    {receipt.preview && showPreview && <Dialog className="customer-email-preview" title={t("customer.emailPreview")}
      onClose={() => setShowPreview(false)} footer={<>
        <CopyButton label={t("customer.emailCopyLink")} text={receipt.preview.url} />
        <a className="key-button key-primary" href={receipt.preview.url} target={confirmation ? undefined : "_blank"} rel="noreferrer">
          {t("customer.emailOpenLink")}
        </a>
      </>}>
      <p className="customer-email-subject">{receipt.preview.subject}</p>
      <iframe title={t("customer.emailPreview")} sandbox="allow-popups allow-popups-to-escape-sandbox"
        srcDoc={receipt.preview.html} />
    </Dialog>}
  </div>;

  return <form className="customer-email-flow" noValidate aria-busy={working} onSubmit={event => {
    event.preventDefault();
    if (working) return;
    if (!input.current?.validity.valid) { setProblem("customer.emailInvalid"); input.current?.focus(); return; }
    void send(address.trim());
  }}>
    <div className="customer-email-field">
      <label htmlFor={id}>{t(confirmation ? "security.linkedEmail" : "customer.emailAddress")}</label>
      <input id={id} ref={input} data-initial-focus dir="ltr" type="email" autoComplete="email" inputMode="email"
        autoCapitalize="none" spellCheck={false} required maxLength={254}
        placeholder={t("customer.emailPlaceholder", { domain: previewEnabled ? "example.test" : "example.com" })}
        readOnly={working} value={address} aria-invalid={invalid || undefined}
        aria-describedby={invalid ? `${id}-error` : previewEnabled ? `${id}-hint` : undefined}
        onChange={event => { setAddress(event.target.value); setProblem(undefined); }} />
      {previewEnabled && problem !== "customer.emailPreviewHint" &&
        <p id={`${id}-hint`} className="customer-email-help">{t("customer.emailPreviewHint")}</p>}
    </div>
    {problemText}
    <button type="submit" className="customer-email-action key-button key-primary" aria-disabled={working}>
      {t(working ? "customer.emailSending" : "customer.emailSend")}<ArrowRight aria-hidden="true" />
    </button>
  </form>;
}
