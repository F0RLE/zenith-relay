import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MouseEvent, ReactNode } from "react";
import { Activity, ArrowUpRight, Bell, Cable, CircleHelp, CreditCard, KeyRound, Layers2, LayoutDashboard, Menu, Models, Radio, Shield, UserRound, Wallet, X } from "../../components/Icons";
import { HeaderLanguageSwitcher } from "../../components/HeaderLanguageSwitcher";
import { HostedTooltips } from "../../components/HostedTooltips";
import { SiteHomeLink } from "../../components/SiteBrand";
import { ThemeIcon } from "../../components/ThemeIcon";
import type { useTheme } from "../../components/useTheme";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatUsd } from "../../i18n/values";
import { docsHref } from "../public/docsLinks";
import { SidebarGrip } from "./SidebarGrip";
import { useNavigationDrawer } from "./useNavigationDrawer";
import "./hosted.css";
import "./cabinet-base.css";
import "./workspace-theme.css";
import "./workspace-content.css";
import "./workspace-menus.css";

const icons = { overview: LayoutDashboard, usage: Activity, models: Models, keys: KeyRound, profile: UserRound, status: Radio, connections: Cable, pools: Layers2, notifications: Bell, "payment-methods": CreditCard, "customer-cabinet": ArrowUpRight, "owner-dashboard": Shield, help: CircleHelp };

export type HostedNavItem = {
  id: keyof typeof icons;
  name: Parameters<ReturnType<typeof useLocale>["t"]>[0];
  current?: "page" | "location" | undefined;
} & ({ href: string; newTab?: true } | { onSelect: () => void });

export function BalanceShortcut(props: { balance: bigint | null } & ({ href: string } | { onSelect: () => void })) {
  const { t, locale } = useLocale();
  const { balance } = props;
  const label = balance === null
    ? t("shell.balanceUnavailable")
    : t("shell.balanceAmount", { amount: formatUsd(balance, locale, "decimal") });
  const content = <><Wallet aria-hidden="true" /><span>{formatUsd(balance, locale)}</span></>;
  return "href" in props
    ? <a className="hosted-balance" href={props.href} aria-label={label} data-relay-tooltip={label}>{content}</a>
    : <button type="button" className="hosted-balance" aria-label={label} onClick={props.onSelect}>{content}</button>;
}

const compactSidebar = "(width < 1024px)";

function savedCollapse(key: string | undefined) {
  if (!key) return false;
  try {
    return sessionStorage.getItem(key) === "true";
  } catch { return false; }
}

export function HostedShell({ page, section, navigation, accountNavigation = [], appearance,
  serverWorkspace,
  beforeLanguage, onOpenLanguage, onNavigate, children, overlays }: {
  page: string;
  section?: string | undefined;
  navigation: readonly HostedNavItem[];
  accountNavigation?: readonly HostedNavItem[];
  appearance: ReturnType<typeof useTheme>;
  serverWorkspace?: "customer" | "owner";
  beforeLanguage?: (languageOpen: boolean) => ReactNode;
  onOpenLanguage?: () => void;
  onNavigate?: ((url: URL) => boolean) | undefined;
  children: ReactNode;
  overlays?: ReactNode;
}) {
  const { t, locale } = useLocale();
  const { theme, toggleTheme } = appearance;
  const { open: menu, setOpen: setMenu, mobile, sidebar, trigger: menuTrigger } = useNavigationDrawer();
  const serverOwner = serverWorkspace === "owner";
  const preferenceKey = serverWorkspace ? `relay-hosted-${serverWorkspace}-sidebar-collapsed` : undefined;
  const [preference, setPreference] = useState(() => savedCollapse(preferenceKey));
  const [compact, setCompact] = useState(() => matchMedia(compactSidebar).matches);
  const [languageOpen, setLanguageOpen] = useState(false);
  const rail = !mobile && (compact || preference);
  const drawer = menu && mobile;
  const shell = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const main = useRef<HTMLElement>(null);
  const previousPage = useRef(page);
  const clientNavigation = onNavigate !== undefined;
  useEffect(() => {
    const media = matchMedia(compactSidebar);
    const resize = () => setCompact(media.matches);
    media.addEventListener("change", resize);
    resize();
    return () => media.removeEventListener("change", resize);
  }, []);
  useLayoutEffect(() => {
    const pageChanged = previousPage.current !== page;
    previousPage.current = page;
    const target = section && document.getElementById(section);
    const pane = content.current;
    const body = main.current;
    if (!target || !pane || !body?.contains(target)) {
      pane?.scrollTo(0, 0);
      if (pageChanged && clientNavigation && !pane?.inert) body?.focus({ preventScroll: true });
      return;
    }
    const reveal = () => target.scrollIntoView({ block: "start" });
    reveal();
    target.focus({ preventScroll: true });
    if (document.activeElement !== target) return;

    // Checkout and history can expand above the bookmark after the initial render.
    const observer = new ResizeObserver(reveal);
    const interactions = ["wheel", "pointerdown", "touchstart", "keydown", "focusout"] as const;
    function release() {
      observer.disconnect();
      for (const type of interactions) pane?.removeEventListener(type, release, true);
    }
    for (const type of interactions) pane.addEventListener(type, release, { capture: true, passive: true });
    observer.observe(body);
    return release;
  }, [page, section, clientNavigation]);
  useEffect(() => { setLanguageOpen(false); setMenu(false); }, [page, section, setMenu]);

  function toggleSidebar() {
    const next = !rail;
    setPreference(next);
    if (preferenceKey) {
      try { sessionStorage.setItem(preferenceKey, String(next)); } catch { /* Storage is optional. */ }
    }
  }

  function followLink(event: MouseEvent<HTMLDivElement>) {
    if (!onNavigate || event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
    if (!(link instanceof HTMLAnchorElement) || (link.target && link.target !== "_self") ||
      link.hasAttribute("download") || link.getAttribute("href")?.startsWith("#")) return;
    const url = new URL(link.href);
    if (url.origin !== location.origin || !onNavigate(url)) return;
    event.preventDefault();
    if (menu) setMenu(false);
  }

  function navItem(item: HostedNavItem) {
    const Icon = icons[item.id];
    const label = t(item.name);
    const newTab = "href" in item && item.newTab;
    const accessibleLabel = newTab ? t("shell.opensInNewTab", { label }) : label;
    const props = { className: item.current ? "active" : undefined, "aria-label": accessibleLabel,
      "aria-current": item.current, "data-relay-tooltip": rail ? accessibleLabel : undefined };
    const row = <><Icon aria-hidden="true" /><span>{label}</span></>;
    if ("href" in item) return <a key={item.id} {...props} href={item.href}
      target={newTab ? "_blank" : undefined} rel={newTab ? "noopener noreferrer" : undefined}>{row}</a>;
    return <button key={item.id} type="button" {...props} onClick={() => { setMenu(false); item.onSelect(); }}>{row}</button>;
  }

  return <div className={`relay-app hosted-app${serverOwner ? " hosted-entry" : ""}`} data-theme={theme}
    data-workspace={serverWorkspace} style={{ colorScheme: theme }} lang={locale} onClick={onNavigate ? followLink : undefined}>
    <HostedTooltips />
    <a className="skip-link" href="#hosted-content" inert={drawer}>{t("shell.skipToContent")}</a>
    <div ref={shell} className={`relay-shell${rail ? " sidebar-collapsed" : ""}`} data-mode="hosted" data-page={page}>
      <aside ref={sidebar} id="hosted-sidebar" className="relay-sidebar" data-open={menu} role={drawer ? "dialog" : undefined} aria-modal={drawer || undefined} aria-label={drawer ? t("shell.navigation") : undefined}>
        <div className="mode-picker"><SiteHomeLink className="hosted-mode" markClass="hosted-brand-mark"
          nameClass="mode-picker-label" showTooltip={rail} fullSizeName /></div>
        {drawer && <button type="button" className="icon-button drawer-close" aria-label={t("shell.closeMenu")} onClick={() => setMenu(false)}><X aria-hidden="true" /></button>}
        <div className="sidebar-navigation"><nav className="sidebar-main-nav" aria-label={t("shell.sections")}>
          <div className="sidebar-nav-group">{navigation.map(navItem)}</div>
          <div className="sidebar-nav-group sidebar-account-nav">
            {accountNavigation.map(navItem)}
            <div className="hosted-help-group">{navItem({ id: "help", name: "docs.help", href: docsHref() })}</div>
          </div>
        </nav></div>
        {!compact && !mobile && <SidebarGrip shell={shell} expanded={!rail} onToggle={toggleSidebar} />}
      </aside>
      {drawer && <div className="drawer-backdrop" onClick={() => setMenu(false)} aria-hidden="true" />}
      <div ref={content} className="relay-content" inert={drawer}>
        <header className="hosted-tools" data-language-open={languageOpen}>
          <button ref={menuTrigger} type="button" className="icon-button mobile-menu" aria-label={t("shell.menu")} aria-expanded={menu} aria-controls="hosted-sidebar" onClick={() => setMenu(!menu)}><Menu aria-hidden="true" /></button>
          {beforeLanguage?.(languageOpen)}
          <HeaderLanguageSwitcher open={languageOpen} onOpenChange={next => { setLanguageOpen(next); if (next) onOpenLanguage?.(); }} />
          <button type="button" className="icon-button" data-theme-toggle data-language-companion inert={languageOpen} aria-hidden={languageOpen || undefined} aria-label={t(theme === "light" ? "theme.dark" : "theme.light")} data-relay-tooltip={t(theme === "light" ? "theme.dark" : "theme.light")} onClick={toggleTheme}><ThemeIcon theme={theme} /></button>
        </header>
        <main ref={main} className={`relay-page${serverOwner ? " hosted-entry-content hosted-owner-page" : ""}`}
          id="hosted-content" tabIndex={-1}>{children}</main>
      </div>
    </div>
    {overlays}
  </div>;
}
