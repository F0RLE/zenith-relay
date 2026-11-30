import { ArrowUpRight } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { docsHref } from "../public/docsLinks";

export function KeysGuideLink() {
  const { t } = useLocale();
  const label = t("docs.useKey");
  return <a className="keys-guide-link" href={docsHref()} target="_blank" rel="noopener noreferrer"
    aria-label={t("shell.opensInNewTab", { label })}>
    <span className="keys-guide-full">{label}</span><span className="keys-guide-compact">{t("docs.useKeyShort")}</span>
    <ArrowUpRight aria-hidden="true" />
  </a>;
}
