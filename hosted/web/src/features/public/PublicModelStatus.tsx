import { HostedTooltips } from "@/components/HostedTooltips";
import { useLocale } from "@/i18n/LocaleProvider";
import "../app/workspace.css";
import { StatusPage } from "../status/StatusPage";

export function PublicModelStatus({ support }: { support?: string | undefined }) {
  const { t } = useLocale();
  return <>
    <HostedTooltips />
    <StatusPage audience="public" />
    {support && <a className="public-status-support" href={support} rel="noreferrer">{t("public.policy.support")}</a>}
  </>;
}
