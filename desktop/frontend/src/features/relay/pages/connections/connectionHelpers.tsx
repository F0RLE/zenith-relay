import { useTranslation } from "react-i18next";
import { EmptyState } from "../../components/Ui";

export function NoResults() {
  const { t } = useTranslation();
  return <EmptyState title={t("common.noResults")} description={t("common.noResultsHint")} />;
}
