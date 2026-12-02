import { useState } from "react";
import type { ReactNode } from "react";
import { HeaderLanguageSwitcher } from "../../components/HeaderLanguageSwitcher";
import { SiteHomeLink, SiteMark, SiteWordmark, useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { useLocale } from "../../i18n/LocaleProvider";

export function EntryFrame({ title, children, workspace, standalone, className }: {
  title?: string; children: ReactNode; workspace?: boolean; standalone?: boolean; className?: string;
}) {
  const { theme } = useTheme();
  const [languageOpen, setLanguageOpen] = useState(false);
  useSiteTitle(title);
  return <div className={`relay-app landing hosted-entry${workspace ? " hosted-app hosted-report-entry" : ""}${className ? ` ${className}` : ""}`}
    data-theme={theme} style={{ colorScheme: theme }}>
    <header className="landing-header landing-header-inner hosted-entry-header">
      {standalone
        ? <span className="landing-brand"><SiteMark className="landing-mark" /><SiteWordmark /></span>
        : <SiteHomeLink className="landing-brand" markClass="landing-mark" />}
      <HeaderLanguageSwitcher align="end" open={languageOpen} onOpenChange={setLanguageOpen} />
    </header>
    <main className="integration-unavailable hosted-entry-content" tabIndex={-1}>{children}</main>
  </div>;
}

export function PendingSessionEntry({ title, workspace = false, failed, retry }: {
  title: string; workspace?: boolean; failed: boolean; retry: () => void;
}) {
  const { t } = useLocale();
  return <EntryFrame title={title} workspace={workspace}>
    <h1>{title}</h1>
    {failed ? <>
      <p role="alert">{t("unavailable.server")}</p>
      <button type="button" className="key-button key-secondary" onClick={retry}>{t("common.retry")}</button>
    </> : <p role="status">{t("unavailable.connecting")}</p>}
  </EntryFrame>;
}
