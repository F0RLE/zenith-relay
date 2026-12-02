import { ArrowUp } from "../../components/Icons";
import { SiteWordmark } from "../../components/SiteBrand";
import { useLocale } from "../../i18n/LocaleProvider";
import { docsHref } from "../public/docsLinks";

export function PublicFooter() {
  const { t } = useLocale();
  return <footer className="landing-footer" id="contacts" role="contentinfo" tabIndex={-1}>
    <SiteWordmark className="landing-footer-brand" />
    <nav className="landing-footer-links" aria-label={t("public.pages")}>
      <a href={docsHref()}>{t("public.guide")}</a>
      <a href="/legal">{t("public.legal")}</a>
    </nav>
    <a className="landing-top-link" href="#top" aria-label={t("landing.top")}><span>{t("landing.top")}</span><ArrowUp aria-hidden="true" /></a>
  </footer>;
}
