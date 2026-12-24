import { lazy, Suspense } from "react";
import { useSiteBrand, useSiteTitle } from "@/components/SiteBrand";
import { useTheme } from "@/components/useTheme";
import { WorkspacePending } from "@/components/WorkspacePending";
import type { ClosedSite } from "@/api/public/publicConfig";
import { useLocale } from "@/i18n/LocaleProvider";
import { hostedApiBase } from "@/installation";
import { PublicFooter } from "../landing/PublicFooter";
import { PublicHeader } from "../landing/PublicHeader";
import { CustomerSignIn } from "./CustomerSignIn";
import { LegalPage } from "./LegalPage";
import { PublicModelStatus } from "./PublicModelStatus";
import type { PublicAccessAction, PublicSignIn } from "./PublicCustomerAccess";
import "./public.css";

const DocsPage = lazy(async () => ({ default: (await import("./DocsPage")).DocsPage }));

export function PublicPage({ kind, site, action, signIn }: {
  kind: "guide" | "legal" | "status"; site: ClosedSite; action?: PublicAccessAction | undefined; signIn?: PublicSignIn | undefined;
}) {
  const { t } = useLocale();
  const { theme, toggleTheme } = useTheme();
  const { displayName: name } = useSiteBrand();
  const guide = kind === "guide";
  const documentKey = kind === "legal" ? new URLSearchParams(location.search).get("document") : null;
  const document = site.policyDocuments?.find(key => key === documentKey);
  const title = t(guide ? "public.guide" : kind === "status" ? "modelStatus.title"
    : document ? `public.policy.${document}` : "public.legal");
  useSiteTitle(title);
  return <div id="top" className={`relay-app landing landing-home public-reading${guide ? " public-docs" : ""}`}
    data-theme={theme} style={{ colorScheme: theme }}>
    <a className="skip-link" href="#main-content">{t("landing.skip")}</a>
    <PublicHeader theme={theme} toggleTheme={toggleTheme} action={action}
      context={guide ? title : undefined} />
    {guide ? <Suspense fallback={<main id="main-content" className="public-reader" tabIndex={-1}>
      <WorkspacePending />
    </main>}>
      <DocsPage base={hostedApiBase()} name={name}
        showKeyLink={!!site.loginMethods?.length || action?.kind === "cabinet"} />
    </Suspense> : kind === "status" ?
    <main id="main-content" className="relay-app hosted-app public-status" data-theme={theme} tabIndex={-1}>
      <PublicModelStatus support={site.policyLinks?.support} />
    </main> : <LegalPage site={site} selected={document} />}
    <PublicFooter status={site.modelStatus} current={kind} />
    {signIn && <CustomerSignIn {...signIn} />}
  </div>;
}
