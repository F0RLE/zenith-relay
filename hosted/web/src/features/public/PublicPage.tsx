import { lazy, Suspense } from "react";
import { useSiteBrand, useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { policyKinds, type ClosedSite } from "../../api/publicConfig";
import { useLocale } from "../../i18n/LocaleProvider";
import { hostedApiBase } from "../../installation";
import { PublicFooter } from "../landing/PublicFooter";
import { PublicHeader } from "../landing/PublicHeader";
import { CustomerSignIn } from "./CustomerSignIn";
import type { PublicAccessAction, PublicSignIn } from "./PublicCustomerAccess";
import { docsHref } from "./docsLinks";
import "./public.css";

const DocsPage = lazy(async () => ({ default: (await import("./DocsPage")).DocsPage }));

export function PublicPage({ kind, site, action, signIn }: {
  kind: "guide" | "legal"; site?: ClosedSite; action?: PublicAccessAction | undefined; signIn?: PublicSignIn | undefined;
}) {
  const { t } = useLocale();
  const { theme, toggleTheme } = useTheme();
  const legal = kind === "legal";
  const { displayName: name } = useSiteBrand();
  useSiteTitle(t(legal ? "public.legal" : "public.guide"));
  const links = policyKinds.flatMap(key => site?.policyLinks?.[key] ? [{ key, href: site.policyLinks[key] }] : []);
  return <div id="top" className={`relay-app landing landing-home public-reading${legal ? "" : " public-docs"}`}
    data-theme={theme} style={{ colorScheme: theme }}>
    <a className="skip-link" href="#main-content">{t("landing.skip")}</a>
    <PublicHeader theme={theme} toggleTheme={toggleTheme} action={site ? action : { kind: "cabinet" }}
      context={legal ? undefined : t("public.guide")} />
    {!legal ? <Suspense fallback={<main id="main-content" className="public-reader" role="status" tabIndex={-1}>
      {t("unavailable.connecting")}
    </main>}>
      <DocsPage base={hostedApiBase(!site)} name={name} keysAvailable={!site || !!site.loginMethods} />
    </Suspense> :
    <main id="main-content" className="public-reader" tabIndex={-1}>
      <nav aria-label={t("public.pages")} className="public-nav">
        <a href={docsHref()}>{t("public.guide")}</a>
        <a href="/legal" aria-current="page">{t("public.legal")}</a>
      </nav>
      <h1>{t("public.legal")}</h1>
      {links.length ? <ul className="public-policy-links">{links.map(({ key, href }) =>
        <li key={key}><a href={href} rel="noreferrer">{t(`public.policy.${key}`)}<span aria-hidden="true">↗</span></a></li>)}</ul>
        : <p>{t("public.noPolicies")}</p>}
    </main>}
    {!legal && <PublicFooter />}
    {signIn?.open && <CustomerSignIn methods={signIn.methods} invite={signIn.invite}
      referralsEnabled={signIn.referralsEnabled} onClose={signIn.onClose} />}
  </div>;
}
