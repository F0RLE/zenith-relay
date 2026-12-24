import { ArrowUpRight } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";

export const connectionGuideHref = "/#connection";

export function KeysGuideLink({ detail = false }: { detail?: boolean }) {
  const { t } = useLocale();
  const label = t(detail ? "keys.connect" : "keys.guide");
  return <a className={detail ? "button keys-guide-link" : "keys-guide-link"} href={connectionGuideHref} target="_blank" rel="noopener noreferrer"
    aria-label={t("shell.opensInNewTab", { label })}>
    {label}<ArrowUpRight aria-hidden="true" />
  </a>;
}
