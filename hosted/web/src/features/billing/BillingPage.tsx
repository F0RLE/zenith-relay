import { useEffect, useId, useRef, useState, type CSSProperties } from "react";
import { CreditCard, Wallet } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { useFormatters } from "../../i18n/format";
import { useLocale } from "../../i18n/LocaleProvider";
import { BillingHistory } from "./BillingHistory";
import { parseTopUpAmount, quickTopUpAmounts, topUpLimits } from "./model";
import type { PaymentMethod, TopUpRequest } from "./model";
import { playTopUpChime } from "./topUpChime";

export interface PaymentOperation { id: string; at: string; kind: string; amount: bigint; status: string }
const creditFeedbackMs = 1_750;
const creditFeedbackTiming = { "--topup-feedback-duration": `${creditFeedbackMs}ms` } as CSSProperties;

export function BillingPage({ balance, operations, paymentMethods, asOf, onTopUp, active = true }: { balance: bigint; operations: PaymentOperation[]; paymentMethods: readonly PaymentMethod[]; asOf: string; onTopUp: (request: TopUpRequest) => bigint | null; active?: boolean }) {
  const { t, localize } = useLocale();
  const { formatMoney, formatUsd } = useFormatters();
  const [amount, setAmount] = useState("25");
  const [methodId, setMethodId] = useState(paymentMethods[0]?.id ?? "");
  const [credit, setCredit] = useState<bigint | null>(null);
  const amountInput = useRef<HTMLInputElement>(null);
  const restoreAmountFocus = useRef(false);
  const formId = useId();
  const parsedAmount = parseTopUpAmount(amount);
  const selectedMethod = paymentMethods.find(method => method.id === methodId);
  const ready = parsedAmount !== null && selectedMethod !== undefined;
  const invalidAmount = amount !== "" && parsedAmount === null;
  const creditedText = active && credit !== null ? formatUsd(credit) : null;

  useEffect(() => {
    if (!active) {
      restoreAmountFocus.current = false;
      setCredit(null);
      return;
    }
    if (credit !== null) {
      const timer = window.setTimeout(() => setCredit(null), creditFeedbackMs);
      return () => window.clearTimeout(timer);
    }
    if (restoreAmountFocus.current && document.activeElement === document.body)
      amountInput.current?.focus({ preventScroll: true });
    restoreAmountFocus.current = false;
  }, [active, credit]);

  function submitTopUp(form: HTMLFormElement) {
    if (!active || credit !== null || !ready) return;
    const credited = onTopUp({ microUsd: parsedAmount, methodId: selectedMethod.id });
    if (credited === null) return;
    restoreAmountFocus.current = !!form.querySelector(":focus-visible");
    setCredit(credited);
    setAmount("");
    void playTopUpChime();
  }
  return <div className="billing-layout">
    <div className="balance-panel" data-confirming-topup={creditedText !== null || undefined}
      style={creditedText === null ? undefined : creditFeedbackTiming}>
      <div inert={creditedText !== null}>
      <div className="topup-balance-row"><p>{t("billing.availableBalance")}</p><strong>{formatUsd(balance)}</strong></div>
      <form className="balance-topup-form" aria-label={t("billing.topUpBalance")} aria-describedby={!paymentMethods.length ? `${formId}-unavailable` : undefined} noValidate onSubmit={event => { event.preventDefault(); submitTopUp(event.currentTarget); }}>
        <div className="topup-amount-field">
          <label htmlFor={`${formId}-amount`}>{t("billing.amountUsd")}</label>
          <div className="topup-amount-input">
            <span aria-hidden="true">$</span>
            <input ref={amountInput} id={`${formId}-amount`} type="number" inputMode="numeric"
              min={topUpLimits.min} max={topUpLimits.max} step={topUpLimits.step} required
              placeholder={t("billing.amountPlaceholder")} value={amount}
              aria-invalid={invalidAmount} aria-describedby={invalidAmount ? `${formId}-error` : undefined}
              onChange={event => setAmount(event.target.value)} />
          </div>
          {invalidAmount && <p className="topup-error" id={`${formId}-error`} role="alert">{t("billing.invalidAmount")}</p>}
          <div className="topup-presets" role="group" aria-label={t("billing.quickAmount")}>
            {quickTopUpAmounts.map(preset => <button key={preset} type="button"
              aria-pressed={parsedAmount === BigInt(preset) * 1_000_000n} onClick={() => setAmount(String(preset))}>
              ${preset}
            </button>)}
          </div>
        </div>
        <div className="topup-method-field">
          <span aria-hidden="true">{t("billing.paymentMethod")}</span>
          <OptionMenu label={t("billing.paymentMethod")} value={selectedMethod?.id ?? ""} listClassName="topup-method-options"
            options={[{ value: "", label: t(paymentMethods.length ? "billing.chooseAMethod" : "billing.notAvailableYet") },
              ...paymentMethods.map(method => ({ value: method.id, label: localize(method.label),
                icon: method.id === "card" ? <CreditCard aria-hidden="true" /> : method.id === "crypto" ? <Wallet aria-hidden="true" /> : undefined }))]}
            disabled={!paymentMethods.length} onChange={setMethodId} />
        </div>
        <button type="submit" className="button primary-button" disabled={!ready}>
          {ready ? t("billing.topUpAmount", { amount: `$${formatMoney(parsedAmount, 0)}` }) : t("billing.topUp")}
        </button>
        {!paymentMethods.length && <p className="topup-error" id={`${formId}-unavailable`}>{t("billing.paymentMethodsAreNotAvailableYet")}</p>}
      </form>
      </div>
      {creditedText !== null && <span className="topup-confirmation" aria-hidden="true"><span>+{creditedText}</span></span>}
      <span className="sr-only" role="status">{creditedText && t("billing.receipt", { amount: creditedText })}</span>
    </div>
    <BillingHistory operations={operations} asOf={asOf} />
  </div>;
}
