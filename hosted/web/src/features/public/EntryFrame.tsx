import type { ReactNode } from "react";
import { LanguageSwitcher } from "../../components/LanguageSwitcher";
import { SiteHomeLink, SiteMark, SiteWordmark, useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";

export function EntryFrame({ title, children, workspace, standalone }: {
  title?: string; children: ReactNode; workspace?: boolean; standalone?: boolean;
}) {
  const { theme } = useTheme();
  useSiteTitle(title);
  return <div className={workspace ? "relay-app landing hosted-entry hosted-app hosted-report-entry" : "relay-app landing hosted-entry"}
    data-theme={theme} style={{ colorScheme: theme }}>
    <header className="hosted-entry-header">
      {standalone
        ? <span className="landing-brand"><SiteMark className="landing-mark" /><SiteWordmark /></span>
        : <SiteHomeLink className="landing-brand" markClass="landing-mark" />}
      <LanguageSwitcher />
    </header>
    <main className="integration-unavailable hosted-entry-content" tabIndex={-1}>{children}</main>
  </div>;
}
