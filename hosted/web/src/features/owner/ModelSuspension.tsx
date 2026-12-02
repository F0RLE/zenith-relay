import { useId, useRef, useState } from "react";
import type { Rule, SuspensionReason } from "../../api/catalog";
import { ChevronDown } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import type { ApplyRule } from "./useOwnerRules";

const reasons = {
  security: "catalog.suspensionSecurity",
  capacity: "catalog.suspensionCapacity",
  authorization: "catalog.suspensionAuthorization",
} satisfies Record<SuspensionReason, MessageKey>;

export function ModelSuspension({ offer, busy, apply }: { offer: Rule; busy: boolean; apply: ApplyRule }) {
  const { t } = useLocale();
  const [reason, setReason] = useState<SuspensionReason | "" | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const hint = useId();
  if (reason === null) return <button type="button" ref={trigger} className="key-button key-secondary" disabled={busy}
    onClick={() => setReason("")}>{t("catalog.suspend")}</button>;
  return <div className="catalog-suspension" role="group" aria-label={t("catalog.suspend")}>
    <small className="catalog-price-hint" id={hint}>{t("catalog.suspensionImpact")}</small>
    <div className="catalog-actions">
      <label className="catalog-suspension-reason">
        <span>{t("catalog.suspensionReason")}</span>
        <span className="catalog-select">
          <select autoFocus disabled={busy} value={reason} aria-describedby={hint}
            onChange={e => setReason(e.currentTarget.value as SuspensionReason | "")}>
            <option value="" disabled>{t("catalog.suspensionPrompt")}</option>
            {Object.entries(reasons).map(([value, key]) => <option key={value} value={value}>{t(key)}</option>)}
          </select>
          <ChevronDown aria-hidden="true" />
        </span>
      </label>
      <div className="catalog-suspension-buttons">
        <button type="button" className="key-button key-secondary" disabled={busy} onClick={() => {
          setReason(null); requestAnimationFrame(() => trigger.current?.focus());
        }}>{t("common.cancel")}</button>
        <button type="button" className="key-button key-secondary catalog-confirm-suspension" disabled={busy || !reason}
          onClick={() => { if (reason) void apply(offer, "suspend", { suspension_reason: reason }); }}>
          {t("catalog.confirmSuspend")}
        </button>
      </div>
    </div>
  </div>;
}
