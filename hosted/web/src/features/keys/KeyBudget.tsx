import { useId, useState, type ReactNode } from "react";
import type { KeyBudget } from "@/api/customer/keys";
import { formatMicroUsdInput, parseMicroUsdInput } from "@/api/moneyInput";
import { maxI64 } from "@/api/wireDecimal";
import { Dialog } from "@/components/Dialog";
import { Pencil } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";

export function useKeyLimit(initial?: string | null) {
  const [text, setText] = useState(() => initial ? formatMicroUsdInput(BigInt(initial)) : "");
  const parsed = parseMicroUsdInput(text);
  const amount = parsed !== null && parsed > 0n && parsed <= maxI64 ? parsed.toString() : null;
  return { text, setText, amount, valid: !text.trim() || amount !== null };
}

export function KeyLimitField({ limit, disabled, standalone = false }: {
  limit: ReturnType<typeof useKeyLimit>; disabled: boolean; standalone?: boolean;
}) {
  const { t } = useLocale();
  const id = useId();
  const [touched, setTouched] = useState(false);
  const invalid = touched && !limit.valid;
  return <div className="key-setting">
    <label className={standalone ? "sr-only" : undefined} htmlFor={id}>{t("keys.monthlyLimit")}</label>
    <div className="key-limit-input">
      <input id={id} data-initial-focus={standalone || undefined} disabled={disabled} value={limit.text}
        inputMode="decimal" autoComplete="off" placeholder={t("keys.unlimited")}
        ref={input => input?.setCustomValidity(limit.valid ? "" : t("keys.invalidLimit"))}
        onInvalid={() => setTouched(true)}
        onChange={e => limit.setText(e.target.value)} onBlur={() => setTouched(true)}
        aria-invalid={invalid || undefined} aria-describedby={invalid ? `${id}-unit ${id}-hint` : `${id}-unit`} />
      <label htmlFor={id} aria-hidden="true"><span id={`${id}-unit`}>{t("chart.usd")}</span>{!standalone && <Pencil />}</label>
    </div>
    {invalid && <small id={`${id}-hint`} role="alert">{t("keys.invalidLimit")}</small>}
  </div>;
}

export function KeyBudgetEditor({ budget, name, disabled, error, onSave, onCancel }: {
  budget: KeyBudget; name: string; disabled: boolean; error: ReactNode;
  onSave: (amount: string | null) => void; onCancel: () => void;
}) {
  const { t } = useLocale();
  const limit = useKeyLimit(budget.monthly_limit_micro_usd);
  const canSave = !disabled && limit.valid && limit.amount !== budget.monthly_limit_micro_usd;
  const removing = budget.monthly_limit_micro_usd !== null && !limit.text.trim();
  return <Dialog className="key-dialog key-limit-dialog" title={t("keys.monthlyLimit")}
    subtitle={name} onClose={onCancel} dismissible={!disabled}>
    <form className="key-editor" onSubmit={e => { e.preventDefault(); if (canSave) onSave(limit.amount); }}>
      <KeyLimitField limit={limit} disabled={disabled} standalone />
      {error}
      <div className="key-editor-actions">
        <button className="button quiet-button" type="button" onClick={onCancel} disabled={disabled}>{t("common.cancel")}</button>
        <button className="button primary-button" type="submit" disabled={!canSave}>
          {t(removing ? "keys.removeLimit" : "common.save")}
        </button>
      </div>
    </form>
  </Dialog>;
}

export function KeySpending({ budget, edit, disabled }: {
  budget: KeyBudget; edit: (() => void) | undefined; disabled: boolean;
}) {
  const { t, locale } = useLocale();
  const { formatUsd } = useFormatters();
  const total = BigInt(budget.month_charged_micro_usd), held = BigInt(budget.month_reserved_micro_usd);
  const limit = budget.monthly_limit_micro_usd === null ? null : BigInt(budget.monthly_limit_micro_usd);
  const month = new Date(`${budget.month_utc}-01T00:00:00`).toLocaleString(locale, { month: "long" });
  const width = (amount: bigint) => limit ? `${Number((amount > limit ? limit : amount) * 10000n / limit) / 100}%` : "0%";
  return <div className="key-spending">
    <div className="key-detail-line">
      <span>{t("keys.spending", { month })}</span>
      {edit && <button type="button" className="key-edit-limit" onClick={edit} disabled={disabled}>
        <Pencil /><span>{t(limit ? "keys.editLimit" : "keys.addLimit")}</span>
      </button>}
    </div>
    <div className="key-amount"><strong>{formatUsd(total)}</strong>
      {limit ? t("keys.ofLimit", { limit: formatUsd(limit) }) : t("keys.unlimited")}</div>
    {limit && <div className="key-budget-track" aria-hidden="true" data-full={total + held >= limit}>
      <span style={{ width: width(total) }} /><span style={{ width: width(held) }} />
    </div>}
    {held > 0n && <p className="key-note">{t("keys.reserved", { amount: formatUsd(held) })}</p>}
  </div>;
}
