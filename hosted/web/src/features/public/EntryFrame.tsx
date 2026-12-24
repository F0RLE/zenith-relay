import type { ReactNode } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { AppearanceControls } from "@/components/AppearanceControls";
import { desktopAppearance } from "@/components/desktopAppearance";
import { SiteHomeLink, SiteMark, SiteWordmark, useSiteTitle } from "@/components/SiteBrand";
import { useTheme } from "@/components/useTheme";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";

export function EntryFrame({ title, children, workspace, standalone, hideHeader, className }: {
  title?: string; children: ReactNode; workspace?: boolean; standalone?: boolean; hideHeader?: boolean; className?: string;
}) {
  const { theme, toggleTheme } = useTheme();
  useSiteTitle(title);
  return <div className={`relay-app landing hosted-entry${workspace ? " hosted-app hosted-report-entry" : ""}${className ? ` ${className}` : ""}`}
    data-theme={theme} data-desktop-workspace={desktopAppearance ? true : undefined} style={{ colorScheme: theme }}>
    {!hideHeader && <header className="landing-header landing-header-inner hosted-entry-header">
      {standalone
        ? <span className="landing-brand"><SiteMark className="landing-mark" /><SiteWordmark /></span>
        : <SiteHomeLink className="landing-brand" markClass="landing-mark" />}
      {!desktopAppearance?.integrated && <div className="landing-header-actions">
        <AppearanceControls theme={theme} toggleTheme={toggleTheme} />
      </div>}
    </header>}
    <main className="integration-unavailable hosted-entry-content" tabIndex={-1}>{children}</main>
  </div>;
}

export function UnavailableEntry({ reason = "notFound" }: { reason?: "notFound" | "server" }) {
  const { t } = useLocale();
  const notFound = reason === "notFound";
  return <EntryFrame className={notFound ? "hosted-not-found" : ""}>
    <h1>{t(notFound ? "shell.pageNotFound" : "unavailable.server")}</h1>
    <div className="hosted-entry-actions">
      <a className="key-button key-primary" href="/">{t("unavailable.home")}</a>
    </div>
  </EntryFrame>;
}

export function SessionEntryError({ title, workspace = false, retry, problem = "unavailable.server" }: {
  title: string; workspace?: boolean; retry: () => void; problem?: MessageKey;
}) {
  const { t } = useLocale();
  return <EntryFrame title={title} workspace={workspace}>
    <h1>{title}</h1>
    <FailureNotice message={t(problem)}>
      <button type="button" className="key-button key-primary" onClick={retry}>{t("common.retry")}</button>
    </FailureNotice>
  </EntryFrame>;
}
