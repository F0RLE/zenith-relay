import { ArrowUp } from "@/components/Icons";
import { SiteWordmark } from "@/components/SiteBrand";
import { useLocale } from "@/i18n/LocaleProvider";
import { docsHref } from "../public/docsLinks";

export function PublicFooter({ status, current }: { status?: boolean | undefined; current?: "guide" | "legal" | "status" }) {
  const { t } = useLocale();
  return <footer className="landing-footer" id="contacts" role="contentinfo" tabIndex={-1}>
    <SiteWordmark className="landing-footer-brand" />
    <nav className="landing-footer-links" aria-label={t("public.pages")}>
      <a href={docsHref()} aria-current={current === "guide" ? "page" : undefined}>{t("public.guide")}</a>
      <a href="/legal" aria-current={current === "legal" ? "page" : undefined}>{t("public.legal")}</a>
      {status && <a href="/status" aria-current={current === "status" ? "page" : undefined}>{t("common.status")}</a>}
    </nav>
    <a className="landing-top-link" href="#top" aria-label={t("landing.top")}><span>{t("landing.top")}</span><ArrowUp aria-hidden="true" /></a>
  </footer>;
}
