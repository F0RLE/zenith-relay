import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { MouseEvent, ReactNode } from "react";
import { useWorkspaceMotion } from "@shared/hooks/useWorkspaceMotion";
import { SidebarGrip } from "@shared/ui/SidebarGrip";
import { ArrowUpRight, Bell, ChartColumn, CircleHelp, CreditCard, KeyRound, Layers, LayoutDashboard, Link, Menu, Models, Radio, Shield, Users, UserRound, Wallet, X } from "@/components/Icons";
import { desktopAppearance, readDesktopAppearance, subscribeToDesktopAppearance } from "@/components/desktopAppearance";
import { AppearanceControls } from "@/components/AppearanceControls";
import { HostedTooltips } from "@/components/HostedTooltips";
import { SiteHomeLink } from "@/components/SiteBrand";
import type { useTheme } from "@/components/useTheme";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatUsd } from "@/i18n/values";
import { docsHref } from "../public/docsLinks";
import { isPlainNavigationClick } from "./browserNavigation";
import { WorkspaceReads } from "./WorkspaceReads";
import { WorkspaceFeedback, WorkspaceFeedbackSlot } from "./WorkspaceFeedback";
import { overviewVisit } from "../overview/overviewVisit";
import { SidebarPageLabel } from "./WorkspaceTitle";
import { useNavigationDrawer } from "./useNavigationDrawer";
import "./workspace.css";

const icons = { overview: LayoutDashboard, usage: ChartColumn, models: Models, keys: KeyRound, profile: UserRound, status: Radio, connections: Link, pools: Layers, notifications: Bell, "payment-methods": CreditCard, referrals: Users, "customer-cabinet": ArrowUpRight, "owner-dashboard": Shield, help: CircleHelp };

export type HostedNavItem = {
  id: keyof typeof icons;
  name: Parameters<ReturnType<typeof useLocale>["t"]>[0];
  current?: "page" | "location" | undefined;
  busy?: boolean | undefined;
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
  if (!key) return undefined;
  try {
    const saved = sessionStorage.getItem(key);
    return saved === null ? undefined : saved === "true";
  } catch { return undefined; }
}

export function HostedShell({ page, section, navigation, accountNavigation = [], appearance,
  serverWorkspace, setup,
  beforeLanguage, onOpenLanguage, onNavigate, children, overlays }: {
  page: string;
  section?: string | undefined;
  navigation: readonly HostedNavItem[];
  accountNavigation?: readonly HostedNavItem[];
  appearance: ReturnType<typeof useTheme>;
  serverWorkspace?: "customer" | "owner";
  setup?: { request: number; render: (closeMenu: () => void) => ReactNode } | undefined;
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
  const reads = useMemo(() => new Map<string, unknown>(), [serverWorkspace]);
  const desktop = serverOwner && desktopAppearance !== undefined;
  const integrated = desktop && desktopAppearance?.integrated === true;
  const preferenceKey = serverWorkspace ? `relay-hosted-${serverWorkspace}-sidebar-collapsed` : undefined;
  const [preference, setPreference] = useState(() => savedCollapse(preferenceKey));
  const [compact, setCompact] = useState(() => matchMedia(compactSidebar).matches);
  const [languageOpen, setLanguageOpen] = useState(false);
  const [desktopSidebarCollapsed, setDesktopSidebarCollapsed] = useState(() => readDesktopAppearance()?.sidebarCollapsed);
  const rail = !mobile && (desktop ? preference ?? compact : compact || preference === true);
  const drawer = menu && mobile;
  const wideSidebar = !integrated && !mobile && !rail;
  const feedbackSpace = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(false);
  useLayoutEffect(() => {
    const gap = feedbackSpace.current;
    if (!gap) return;
    // Reserve up to four lines of translated text without moving the navigation.
    const measure = () => setFits(gap.clientHeight >= 96);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(gap);
    return () => observer.disconnect();
  }, [wideSidebar]);
  const sidebarShowsLabels = integrated ? desktopSidebarCollapsed === false : !rail && !mobile;
  const activePage = sidebarShowsLabels && (navigation.find(item => item.current === "page")
    ?? accountNavigation.find(item => item.current === "page"));
  const shell = useRef<HTMLDivElement>(null);
  useWorkspaceMotion(shell, page);
  const content = useRef<HTMLDivElement>(null);
  const main = useRef<HTMLElement>(null);
  const previousPage = useRef(page);
  const setupRequest = setup?.request ?? 0;
  const previousSetup = useRef(0);
  useLayoutEffect(() => {
    const requested = setupRequest > 0 && setupRequest !== previousSetup.current;
    previousSetup.current = setupRequest;
    if (requested && mobile) setMenu(true);
  }, [mobile, setupRequest, setMenu]);
  const clientNavigation = onNavigate !== undefined;
  useLayoutEffect(() => {
    if (integrated) return subscribeToDesktopAppearance(({ sidebarCollapsed }) => setDesktopSidebarCollapsed(sidebarCollapsed));
  }, [integrated]);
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
      const visit = page === "overview" ? overviewVisit(reads) : undefined;
      pane?.scrollTo(0, visit?.top ?? 0);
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
  }, [page, section, clientNavigation, reads]);
  useEffect(() => { setLanguageOpen(false); setMenu(false); }, [page, section, setMenu]);

  function toggleSidebar() {
    const next = !rail;
    setPreference(next);
    if (preferenceKey) {
      try { sessionStorage.setItem(preferenceKey, String(next)); } catch { /* Storage is optional. */ }
    }
  }

  function followLink(event: MouseEvent<HTMLDivElement>) {
    if (!onNavigate || !isPlainNavigationClick(event)) return;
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
      "aria-current": item.current, "aria-busy": item.busy || undefined, "data-relay-tooltip": rail ? accessibleLabel : undefined };
    const row = <><Icon aria-hidden="true" /><span>{label}</span></>;
    if ("href" in item) return <a key={item.id} {...props} href={item.href}
      target={newTab ? "_blank" : undefined} rel={newTab ? "noopener noreferrer" : undefined}>{row}</a>;
    return <button key={item.id} type="button" {...props} onClick={() => { setMenu(false); item.onSelect(); }}>{row}</button>;
  }

  const collapseLabel = t(rail ? "shell.expandMenu" : "shell.collapseMenu");
  const docked = !wideSidebar || !fits;
  return <div className={`relay-app hosted-app${serverOwner ? " hosted-entry" : ""}`} data-theme={theme} data-desktop-workspace={desktop || undefined} data-desktop-pane={integrated || undefined}
    data-workspace={serverWorkspace} style={{ colorScheme: theme }} lang={locale} onClick={onNavigate ? followLink : undefined}>
    <HostedTooltips />
    <WorkspaceFeedback key={serverWorkspace}>
    <a className="skip-link" href="#hosted-content" inert={drawer}>{t("shell.skipToContent")}</a>
    <div ref={shell} className={`relay-shell${rail ? " sidebar-collapsed" : ""}`} data-mode="hosted" data-page={page}>
      {!integrated && <aside ref={sidebar} id="hosted-sidebar" className="relay-sidebar" data-open={menu} role={drawer ? "dialog" : undefined} aria-modal={drawer || undefined} aria-label={drawer ? t("shell.navigation") : undefined}>
        <div className="mode-picker"><SiteHomeLink className="hosted-mode" markClass="hosted-brand-mark"
          nameClass="mode-picker-label" showTooltip={rail} /></div>
        {drawer && <button type="button" className="icon-button drawer-close" aria-label={t("shell.closeMenu")} onClick={() => setMenu(false)}><X aria-hidden="true" /></button>}
        <div className="sidebar-navigation"><nav className="sidebar-main-nav" aria-label={t("shell.sections")}>
          <div className="sidebar-nav-group">{navigation.map(navItem)}</div>
          {wideSidebar && <div className="sidebar-feedback-space" ref={feedbackSpace}>
            {!docked && <WorkspaceFeedbackSlot />}
          </div>}
          {setup?.render(() => setMenu(false))}
          <div className="sidebar-account-nav">
            <div className="sidebar-nav-group">
              {accountNavigation.map(navItem)}
              <div className="hosted-help-group">{navItem({ id: "help", name: "docs.apiDocs", href: docsHref(), ...(desktop && { newTab: true }) })}</div>
            </div>
          </div>
        </nav></div>
        {!mobile && (desktop || !compact) && <SidebarGrip shell={shell} sidebarId="hosted-sidebar"
          label={collapseLabel} expanded={!rail} onToggle={toggleSidebar} />}
      </aside>}
      {drawer && <div className="drawer-backdrop" onClick={() => setMenu(false)} aria-hidden="true" />}
      <div ref={content} className="relay-content" inert={drawer}>
        <header className="hosted-tools">
          {!integrated && <button ref={menuTrigger} type="button" className="icon-button mobile-menu" aria-label={t("shell.menu")} aria-expanded={menu} aria-controls="hosted-sidebar" onClick={() => setMenu(!menu)}><Menu aria-hidden="true" /></button>}
          {beforeLanguage?.(languageOpen)}
          {!integrated && <AppearanceControls workspace theme={theme} toggleTheme={toggleTheme}
            open={languageOpen && !drawer} keepClear=".owner-section-controls .relay-page-actions"
            onOpenChange={next => { setLanguageOpen(next); if (next) onOpenLanguage?.(); }} />}
        </header>
        <main ref={main} className={`relay-page${serverOwner ? " hosted-entry-content hosted-owner-page" : ""}`}
          id="hosted-content" tabIndex={-1}>
          <SidebarPageLabel.Provider value={activePage ? t(activePage.name) : undefined}>
            <WorkspaceReads.Provider key={serverWorkspace} value={reads}>{children}</WorkspaceReads.Provider>
          </SidebarPageLabel.Provider>
        </main>
      </div>
    </div>
    <div className="workspace-dock" hidden={drawer}>
      {docked && <WorkspaceFeedbackSlot />}
      {overlays}
    </div>
    </WorkspaceFeedback>
  </div>;
}
