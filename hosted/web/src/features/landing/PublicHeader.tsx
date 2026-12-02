import { useState } from "react";
import { LandingLanguageSwitcher } from "../../components/LandingLanguageSwitcher";
import { SiteHomeLink } from "../../components/SiteBrand";
import { ThemeIcon } from "../../components/ThemeIcon";
import type { useTheme } from "../../components/useTheme";
import { useLocale } from "../../i18n/LocaleProvider";
import { PublicAccessButton, type PublicAccessAction } from "../public/PublicCustomerAccess";

export function PublicHeader({ theme, toggleTheme, action, inert, context }: Pick<ReturnType<typeof useTheme>, "theme" | "toggleTheme"> & {
  action: PublicAccessAction | undefined; inert?: boolean; context?: string | undefined;
}) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  return <header className="landing-header" inert={inert} aria-hidden={inert || undefined}><div className="landing-container landing-header-inner">
    <SiteHomeLink className="landing-brand" markClass="landing-mark" />
    {context && <span className="landing-header-context">{context}</span>}
    <div className="landing-header-actions">
      <LandingLanguageSwitcher open={open} onOpenChange={setOpen} />
      <button type="button" className="key-button key-secondary key-icon" data-theme-toggle aria-label={t(theme === "light" ? "theme.dark" : "theme.light")} onClick={toggleTheme}><ThemeIcon theme={theme} /></button>
      <PublicAccessButton action={action} className="landing-dashboard" />
    </div>
  </div></header>;
}
