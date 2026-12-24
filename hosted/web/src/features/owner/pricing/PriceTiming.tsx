import { useState } from "react";
import { priceRangeStarts } from "@shared/pricing/pricing";
import { supplierComponents, type PriceTiming, type SupplierTerms } from "@/api/models/catalog";
import { CatalogChoice } from "@/features/models/CatalogChoice";
import { priceThresholds } from "@/features/models/priceChange";
import { termsAt } from "@/features/models/supplierTerms";
import { useLocale } from "@/i18n/LocaleProvider";
import { higherRate } from "@/pricing/retailRate";
import "./price-timing.css";

// Match text_terms_increase across the entire tariff, not just the visible band.
export function raisesPrice(current: SupplierTerms | undefined, next: SupplierTerms) {
  return !!current && priceRangeStarts(priceThresholds(current, next)).some(after => {
    const from = termsAt(current, after + 1), to = termsAt(next, after + 1);
    return supplierComponents.some(key => to[key] !== undefined && higherRate(to[key], from[key] ?? "0"));
  });
}

function localInput(ms: number) {
  const date = new Date(ms);
  return new Date(ms - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export function usePriceTiming(seconds?: number, initialNotify = true) {
  const [scheduled, schedule] = useState(seconds !== undefined);
  const [notify, setNotify] = useState(initialNotify);
  const [date, setDate] = useState(() => localInput(seconds === undefined ? Date.now() + 3_600_000 : seconds * 1000));
  const ms = new Date(date).getTime();
  // Reject local times in a daylight-saving gap instead of silently moving them.
  const valid = ms > Date.now() && ms < 253402300800000 && localInput(ms) === date;
  const timing: PriceTiming | null = !scheduled ? { mode: "now", notify }
    : valid ? { mode: "scheduled", effective_at_s: ms / 1000, notify } : null;
  return { scheduled, schedule, date, setDate, notify, setNotify, timing };
}

export function TimingFields({ state, disabled, chooseMode = false, editing = true, increasesOnly = false }: {
  state: ReturnType<typeof usePriceTiming>; disabled: boolean; chooseMode?: boolean | "compact"; editing?: boolean;
  increasesOnly?: boolean;
}) {
  const { t } = useLocale();
  const label = t(increasesOnly ? "catalog.onIncrease" : "catalog.applyWhen");
  return <fieldset disabled={disabled} className="price-timing">
    {chooseMode && <>
      {chooseMode !== "compact" && <strong>{label}</strong>}
      <CatalogChoice label={label} value={state.scheduled ? "scheduled" : "now"}
        options={[{ value: "now", label: t("catalog.now") },
          { value: "scheduled", label: t(chooseMode === "compact" ? "catalog.later" : "catalog.schedule") }]}
        onChange={mode => state.schedule(mode === "scheduled")} />
    </>}
    {state.scheduled && editing && <label className="price-time-input">
      <input type="datetime-local" aria-label={t("catalog.localTime")} value={state.date}
        min={localInput(Date.now() + 60_000)} required aria-invalid={!state.timing}
        onChange={event => state.setDate(event.currentTarget.value)} />
      {!state.timing && <small role="alert">{t("catalog.futureTime")}</small>}
    </label>}
    <label className="price-notify">
      <input className="owner-member-switch" role="switch" type="checkbox" checked={state.notify}
        onChange={event => state.setNotify(event.currentTarget.checked)} />
      {t("catalog.notifyCustomers")}
    </label>
  </fieldset>;
}
