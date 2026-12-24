import { useId } from "react";
import { Pause, Wallet } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";

export function AccountMemberSettings({ mode, stopped, setStopped, cost, setCost, invalid, disabled = false, focusCost = false }: {
  mode: "pause" | "drain"; stopped: boolean; setStopped: (value: boolean) => void;
  cost: string; setCost: (value: string) => void; invalid: boolean; disabled?: boolean; focusCost?: boolean;
}) {
  const { t } = useLocale();
  const id = useId();
  const drain = mode === "drain";
  const stopLabel = t(drain ? "accountPricing.assign" : "pool.pauseMember");
  return <div className="owner-member-settings">
    <label className="owner-member-setting" data-member-setting={mode}>
      <span className="owner-member-setting-label"><Pause aria-hidden="true" /><span>{stopLabel}</span></span>
      <input className="owner-member-switch" type="checkbox" role="switch" checked={drain ? !stopped : stopped} disabled={disabled}
        onChange={event => setStopped(drain ? !event.currentTarget.checked : event.currentTarget.checked)} />
    </label>
    <div className="owner-member-setting" data-member-setting="cost">
      <label className="owner-member-setting-label" htmlFor={`${id}-cost`}>
        <Wallet aria-hidden="true" /><span>{t(drain ? "accountPricing.subscriptionCost" : "pool.purchaseCost")}</span>
      </label>
      <span className="owner-member-cost"><span aria-hidden="true">$</span>
        <input id={`${id}-cost`} type="text" inputMode="decimal" autoComplete="off" spellCheck={false} autoFocus={focusCost}
          aria-invalid={invalid || undefined} aria-describedby={invalid ? `${id}-cost-error` : undefined}
          value={cost} disabled={disabled} onChange={event => setCost(event.currentTarget.value)}
          placeholder={t("pool.purchaseCostNotSet")} />
      </span>
    </div>
    {invalid && <p className="owner-member-error" id={`${id}-cost-error`} role="alert">{t("pool.invalidPurchaseCost")}</p>}
  </div>;
}
