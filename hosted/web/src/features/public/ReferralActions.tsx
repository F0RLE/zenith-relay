import { useCallback, useId, useRef, useState } from "react";
import type { CustomerReferralsData, PayoutState, ReferralAction } from "../../api/customerReferrals";
import { ControlError } from "../../api/control";
import { formatMicroUsdInput, parseMicroUsdInput } from "../../api/moneyInput";
import { maxI64 } from "../../api/wireDecimal";
import { Dialog } from "../../components/Dialog";
import { Check } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { formatUsd } from "../../i18n/values";

export const payoutLabels = {
  requested: "referral.payoutRequested", processing: "referral.payoutProcessing", paid: "referral.payoutPaid",
  declined: "referral.payoutDeclined", failed: "referral.payoutFailed",
} as const satisfies Record<PayoutState, MessageKey>;

const payoutMinimum = 50_000_000n;
const centsUnit = 10_000n;
type Mode = "api" | "payout";
function actionError(error: unknown): MessageKey | undefined {
  if (!(error instanceof ControlError)) return;
  switch (error.code) {
    case "referral_invalid": return "referral.invalidAmount";
    case "referral_closed": return "referral.closed";
    case "referral_balance": return "referral.insufficient";
    case "referral_changed": return "referral.changed";
  }
}

export function ReferralActions({ data, apply }: {
  data: CustomerReferralsData; apply: (action: ReferralAction) => Promise<void>;
}) {
  const { t, locale } = useLocale();
  const field = useId();
  const [mode, setMode] = useState<Mode>();
  const [text, setText] = useState("");
  const [method, setMethod] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ key: MessageKey; error: boolean }>();
  const [retry, setRetry] = useState<ReferralAction>();
  const toolbar = useRef<HTMLDivElement>(null);
  const running = useRef(false);
  const choices = data.methods.map(m => ({ value: m.code, label: t(m.code === "card" ? "referral.card" : "referral.usdt") }));
  const selected = data.methods.find(m => m.code === method) ?? data.methods[0];
  const amount = parseMicroUsdInput(text) ?? 0n;
  const openPayout = data.payouts.some(p => p.state === "requested" || p.state === "processing");
  const canTransfer = data.canRedeem && data.available > 0n;
  const payoutBlock = !data.canRedeem ? "referral.payoutUnavailable"
    : openPayout ? "referral.payoutPending"
    : !selected ? "referral.payoutNoMethod"
    : data.available < payoutMinimum ? "referral.payoutFrom" : undefined;
  const retryMode = retry && (retry.method === "api" ? "api" : "payout");
  const pending = retryMode === mode ? retry : undefined;
  const valid = Boolean(pending) || (canTransfer
    && amount > 0n && amount <= data.available && amount <= maxI64
    && (mode === "api" || (!payoutBlock && selected && amount >= payoutMinimum && amount % centsUnit === 0n)));
  const locked = busy || Boolean(pending);
  const maxAmount = data.available < maxI64 ? data.available : maxI64;
  const usd = (n: bigint) => formatUsd(n, locale);
  const minimum = usd(payoutMinimum);
  const focusFallback = useCallback(() => {
    const target = toolbar.current?.querySelector<HTMLButtonElement>("button:enabled") ?? toolbar.current?.closest<HTMLElement>("#referrals");
    target?.focus({ preventScroll: true });
  }, []);
  function show(next: Mode) {
    setNotice(undefined);
    setText(retry ? formatMicroUsdInput(retry.amount) : "");
    setMethod(retry?.method ?? "");
    setMode(next);
  }
  function close() {
    if (running.current) return;
    setNotice(undefined);
    setMode(undefined);
  }
  async function submit() {
    if (!valid || !mode || running.current) return;
    const action = pending ?? {
      operation: crypto.randomUUID(), amount,
      fee: mode === "payout" ? selected!.fee : 0n, method: mode === "payout" ? selected!.code : "api",
      due: mode === "payout" ? data.nextPayout : 0,
    };
    running.current = true;
    setBusy(true); setNotice(undefined);
    try {
      await apply(action);
      setRetry(undefined);
      setMode(undefined);
      setNotice({ key: mode === "api" ? "referral.transferred" : "referral.payoutRequested", error: false });
    } catch (e) {
      const key = actionError(e);
      setRetry(key ? undefined : action);
      if (key) setNotice({ key, error: true });
    } finally { running.current = false; setBusy(false); }
  }
  const success = notice && !notice.error ? notice.key : undefined;
  const showSuccess = success && !(success === "referral.payoutRequested" && openPayout && data.reserved > 0n);
  const error = notice?.error ? notice.key : pending && !busy ? "referral.unconfirmed" : undefined;
  const withMethod = mode === "payout" && selected;
  const blocked = retryMode ? "referral.unconfirmed" : payoutBlock;
  return <div className="profile-referral-actions">
    <div ref={toolbar} className="profile-referral-buttons" role="group" aria-label={t("referral.action")}>
      <button type="button" className="button" data-referral-action="api" aria-haspopup="dialog"
        disabled={retryMode ? retryMode !== "api" : !canTransfer}
        aria-describedby={retryMode === "payout" ? `${field}-availability` : undefined}
        onClick={() => show("api")}>{t("referral.toApiMode")}</button>
      <button type="button" className="button" data-referral-action="payout" aria-haspopup="dialog"
        disabled={retryMode ? retryMode !== "payout" : Boolean(payoutBlock)}
        aria-describedby={blocked && retryMode !== "payout" ? `${field}-availability` : undefined}
        onClick={() => show("payout")}>{t("referral.withdraw")}</button>
    </div>
    {blocked && <p id={`${field}-availability`} className="profile-referral-availability">{t(blocked, { amount: minimum })}</p>}
    <p className={showSuccess ? "profile-referral-success" : "sr-only"} role="status">
      {showSuccess && <Check aria-hidden="true" />}{success && t(success)}
    </p>
    {mode && <Dialog title={t(mode === "api" ? "referral.toApi" : "referral.withdraw")} onClose={close}
      className="profile-referral-dialog" dismissible={!busy} focusFallback={focusFallback}>
      <form className="profile-referral-form" onSubmit={e => { e.preventDefault(); void submit(); }}>
        <div className="profile-referral-fields" data-payout={!!withMethod}>
          <div className="profile-referral-field">
            <label htmlFor={field}>{t("billing.amountUsd")}</label>
            <div className="profile-referral-input">
              <input id={field} dir="ltr" autoComplete="off" disabled={locked} inputMode="decimal"
                placeholder={mode === "payout" ? t("referral.fromAmount", { amount: minimum }) : undefined}
                maxLength={20} value={text}
                onChange={e => { setText(e.target.value); setNotice(undefined); }} />
              <button type="button" className="text-button" disabled={locked || (mode === "payout" ? Boolean(payoutBlock) : !canTransfer)}
                onClick={() => {
                  setText(formatMicroUsdInput(mode === "payout" ? maxAmount / centsUnit * centsUnit : maxAmount));
                  setNotice(undefined);
                }}>{t("referral.max")}</button>
            </div>
          </div>
          {withMethod && <div className="profile-referral-field">
            <span aria-hidden="true">{t("referral.method")}</span>
            <OptionMenu label={t("referral.method")} options={choices} value={withMethod.code} disabled={locked}
              onChange={v => { setMethod(v); setNotice(undefined); }} />
          </div>}
        </div>
        {mode === "api" && <p className="customer-profile-note">{t("referral.apiNote")}</p>}
        {withMethod && !pending && <p className="customer-profile-note">{valid ? t("referral.payoutQuote", {
          amount: usd(amount - withMethod.fee), fee: usd(withMethod.fee),
          date: new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(data.nextPayout * 1000),
        }) : t("referral.payoutMinimum", { amount: minimum })}</p>}
        {error && <p className="profile-error" role="alert">{t(error)}</p>}
        <div className="profile-referral-form-actions">
          <button type="button" className="text-button profile-referral-cancel" data-initial-focus disabled={busy} onClick={close}>{t("common.cancel")}</button>
          <button type="submit" className="button primary-button" disabled={busy || !valid}>
            {t(pending ? "referral.checkResult" : mode === "api" ? "referral.toApi" : "referral.requestPayout")}
          </button>
        </div>
      </form>
    </Dialog>}
  </div>;
}
