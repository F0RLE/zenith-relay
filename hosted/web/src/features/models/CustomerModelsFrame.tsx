import { useId, type ReactNode } from "react";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceTitle } from "../app/WorkspaceTitle";
import "./customer-models.css";

export function CustomerModelsFrame({ children }: { children: (heading: string) => ReactNode }) {
  const { t } = useLocale();
  const heading = useId();
  return <section className="customer-models-page" aria-labelledby={heading}>
    <header className="page-heading customer-page-heading"><WorkspaceTitle id={heading}>{t("nav.models")}</WorkspaceTitle></header>
    <div className="pricing-sheet">{children(heading)}</div>
  </section>;
}
