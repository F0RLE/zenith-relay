import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { ModelPriceUnit } from "./model";

export const priceUnits = {
  million: { label: "modelRules.units", short: "modelRules.million" },
  thousand: { label: "modelRules.unitsThousand", short: "modelRules.thousand" },
} as const;

export type PriceUnitSelection = { value: ModelPriceUnit; onChange: (unit: ModelPriceUnit) => void };

export function PriceUnitMenu({ value, onChange, triggerClassName }: PriceUnitSelection & { triggerClassName: string }) {
  const { t } = useLocale();
  return <OptionMenu label={t("modelRules.priceUnit")} value={value} tooltip={t(priceUnits[value].label)}
    triggerClassName={triggerClassName}
    options={Object.entries(priceUnits).map(([unit, keys]) => ({
      value: unit, label: t(keys.label), shortLabel: t(keys.short),
    }))}
    onChange={unit => { if (unit === "million" || unit === "thousand") onChange(unit); }} />;
}
