import { useState } from "react";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { catalogCompanyLabel, groupCatalogCompanies, type CatalogCompany } from "./catalogOrder";

export function useCatalogCompany<T extends CatalogCompany>(
  models: readonly T[], onChange: () => void, initialModel?: T,
) {
  const { t } = useLocale();
  const groups = groupCatalogCompanies(models);
  const [company, setCompany] = useState(() => initialModel && groups.find(g => g.models.includes(initialModel))?.id);
  const group = groups.find(item => item.id === company) ?? groups[0];
  const label = group && (groups.length > 1 || group.provider !== "other") ? catalogCompanyLabel(group, t) : undefined;
  const menu = group && groups.length > 1 ? <OptionMenu label={t("modelStatus.companies")} triggerClassName="model-company-trigger"
    value={group.id} options={groups.map(item => ({ value: item.id, label: catalogCompanyLabel(item, t) }))}
    onChange={value => {
      if (value === group.id) return;
      setCompany(value);
      onChange();
    }} /> : null;
  return { group, menu, label };
}
