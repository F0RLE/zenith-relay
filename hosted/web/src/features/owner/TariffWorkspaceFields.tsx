import { useId } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatModelPrice } from "../models/model";
import { modelRate } from "../models/retailRate";
import "./owner-model-catalog.css";

type Choice<Value extends string> = { value: Value; label: string; detail?: string | undefined };

export function TariffChoices<Value extends string>({ label, options, value, onChange, disabled }: {
  label: string; options: readonly Choice<Value>[]; value: Value; onChange: (value: Value) => void; disabled?: boolean;
}) {
  const name = useId();
  return <fieldset className="owner-tariff-choices" disabled={disabled}>
    <legend>{label}</legend>
    <div className="owner-tariff-options">
      {options.map(option => <label key={option.value} className="owner-tariff-option">
        <input type="radio" name={name} value={option.value} checked={option.value === value}
          onChange={() => onChange(option.value)} />
        <span><bdi>{option.label}</bdi>{option.detail && <small><bdi>{option.detail}</bdi></small>}</span>
      </label>)}
    </div>
  </fieldset>;
}

export type TariffRateRow = {
  key: string;
  label: string;
  reference: string | null | undefined;
  source?: string | undefined;
  value?: string | null | undefined;
  field?: {
    value: string;
    change: (value: string) => void;
    maxLength: number;
    invalid?: boolean;
    changed?: boolean;
    inherited?: string | undefined;
  };
};

export function TariffPriceDiff({ rows }: {
  rows: readonly (Pick<TariffRateRow, "key" | "label" | "reference" | "value">)[];
}) {
  const { t } = useLocale();
  return <TariffRateLedger reference={t("ownerCatalog.liveRates")} next={t("ownerCatalog.newRate")}
    rows={rows.flatMap(({ key, label, reference, value }) =>
      modelRate(reference) === modelRate(value) ? [] : [{ key, label, reference, value }])} />;
}

export function TariffRateLedger({ rows, reference, next }: {
  rows: readonly TariffRateRow[]; reference: string; next?: string;
}) {
  const { t, locale } = useLocale();
  return <div className="owner-rate-ledger">
    <table className="owner-rate-table">
      <thead><tr>
        <th scope="col">{t("modelRules.units")}</th>
        <th scope="col">{reference}</th>
        {next && <th scope="col">{next}</th>}
      </tr></thead>
      <tbody>{rows.map(({ key, label, reference, source, value, field }) => <tr key={key} data-component={key}>
        <th scope="row">{label}</th>
        <td className="owner-rate-reference">
          <bdi>{formatModelPrice(reference ?? null, locale)}</bdi>
          {source && <small><bdi>{source}</bdi></small>}
        </td>
        {next && <td className="owner-rate-entry" data-changed={field?.changed || undefined}>
          {field ? <input aria-label={label} className="owner-rate-input"
            value={field.value} inputMode="decimal" autoComplete="off" spellCheck={false} maxLength={field.maxLength}
            aria-invalid={field.invalid || undefined} placeholder={field.inherited ?? "—"}
            onChange={event => field.change(event.currentTarget.value)} />
          : <bdi>{formatModelPrice(value ?? null, locale)}</bdi>}
        </td>}
      </tr>)}</tbody>
    </table>
  </div>;
}
