import { Bell, ChartColumn, Check, ChevronDown, CircleHelp, Cloud, CreditCard, History, Laptop, Layers, LayoutDashboard, Link, Plug, Settings, Upload, UserRound, Users } from "@shared/ui/Icons";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { revealStartupShell } from "@/platform/startup";
import { useWorkspaceMotion } from "@shared/hooks/useWorkspaceMotion";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { HostedOwnerSection } from "@shared/hosted/hostedOwnerWorkspace";
import { SidebarGrip } from "@shared/ui/SidebarGrip";
import { lazyNamed } from "@shared/ui/lazyNamed";
import type { PageId, RelayMode } from "../api/types";
import type { HostedGrant } from "../pages/hosted/HostedServerPage";
import { OverviewPage } from "../pages/overview/OverviewPage";
import { loadHelp } from "../help/loadHelp";
import { useRelayState } from "../state/RelayStateProvider";
import { readRelayPreference, RELAY_STORAGE_KEYS, writeRelayPreference } from "../state/relayPreferences";
import { Button } from "../components/ui/buttons";
import { useAppUpdates, type UpdateCheckState } from "../hooks/useAppUpdates";
import type { HostedAdmin } from "./useHostedAdmin";
import type { SetupTarget } from "./setupNavigation";

const connectionsPage = lazyNamed(async () => (await import("../pages/connections/ConnectionsPage")).ConnectionsPage);
const loadHostedWorkspace = () => import("../pages/hosted/HostedServerPage");
const hostedPage = lazyNamed(async () => (await loadHostedWorkspace()).HostedServerPage);
const hostedController = lazyNamed(async () => (await loadHostedWorkspace()).HostedAdminController);
const importDialog = lazyNamed(async () => (await import("../pages/connections/ImportDialog")).ImportDialog);
const poolPage = lazyNamed(async () => (await import("../pages/pool/PoolPage")).PoolPage);
const integrationsPage = lazyNamed(async () => (await import("../pages/integrations/IntegrationsPage")).IntegrationsPage);
const usagePage = lazyNamed(async () => (await import("../pages/usage/UsagePage")).UsagePage);
const profilesPage = lazyNamed(async () => (await import("../pages/profiles/ProfilesPage")).ProfilesPage);
const settingsPage = lazyNamed(async () => (await import("../pages/settings/SettingsPage")).SettingsPage);
const helpCenter = lazyNamed(async () => (await loadHelp()).HelpCenter);
const updateDialog = lazyNamed(async () => (await import("./UpdateDialog")).UpdateDialog);
const appearanceDialog = lazyNamed(async () => (await import("../pages/settings/AppearanceSettings")).AppearanceSettings);
const SidebarNotices = lazy(() => import("./SidebarNotices"));
const SidebarSetup = lazy(() => import("./SidebarSetup"));
const pageModules = { connections: connectionsPage, pool: poolPage, usage: usagePage, integrations: integrationsPage, profiles: profilesPage, settings: settingsPage, help: helpCenter };

const mainPages: PageId[] = ["overview", "connections", "pool", "integrations", "usage"];
const utilityPages: PageId[] = ["profiles", "settings"];
const sidebarItems = {
  overview: ["nav.overview", LayoutDashboard],
  connections: ["nav.connections", Link],
  pool: ["nav.pool", Layers],
  integrations: ["nav.integrations", Plug],
  usage: ["nav.usage", ChartColumn],
  profiles: ["nav.profiles", History],
  settings: ["nav.settings", Settings],
  appearance: ["settings.appearance", Settings],
  help: ["common.help", CircleHelp],
  notifications: ["hosted.notifications", Bell],
  "payment-methods": ["hosted.paymentMethods", CreditCard],
  referrals: ["hosted.referrals", Users],
  profile: ["hosted.profile", UserRound],
} as const;

const pageModule = (mode: RelayMode, page: PageId) =>
  mode === "hosted" && page !== "help" ? hostedPage : page === "overview" ? undefined : pageModules[page];

function useSidebar() {
  const [compact, setCompact] = useState(() => {
    const saved = readRelayPreference(RELAY_STORAGE_KEYS.sidebarCollapsed, "");
    // Never restore a wide sidebar below Desktop's minimum window width.
    return saved === "true" ? null : window.matchMedia(saved === "false" ? "(max-width: 839px)" : "(max-width: 1023px)");
  });
  const [collapsed, setCollapsed] = useState(compact?.matches ?? true);
  useEffect(() => {
    if (!compact) return;
    compact.onchange = () => setCollapsed(compact.matches);
    return () => { compact.onchange = null; };
  }, [compact]);
  const toggle = () => {
    setCompact(null);
    setCollapsed(!collapsed);
    writeRelayPreference(RELAY_STORAGE_KEYS.sidebarCollapsed, String(!collapsed));
  };
  return { collapsed, toggle };
}

export function RelayShell() {
  const { t } = useTranslation();
  const { mode, setMode, page, setPage, feedback, loading, runtime, runtimeReady, runtimeStale } = useRelayState();
  const [hostedGrant, setHostedGrant] = useState<HostedGrant>();
  const [appearanceOpen, setAppearanceOpen] = useState(false);
  const [hostedPanel, setHostedPanel] = useState<"connection" | "workspace" | "navigation">("connection");
  const [hosted, setHosted] = useState<HostedAdmin>();
  const [keepHostedController, setKeepHostedController] = useState(mode === "hosted");
  const ownerWorkspace = mode === "hosted" ? hosted?.workspace : undefined;
  const hasDeviceAccess = hostedGrant !== undefined && hostedGrant.expires > Date.now();
  const showOwnerPane = mode === "hosted" && hostedPanel === "workspace" && (!!ownerWorkspace || !!hosted?.signInPage);
  const showHostedConnection = mode === "hosted" && !showOwnerPane
    && (hostedPanel !== "navigation" || (page !== "help" && !hasDeviceAccess));
  const showMainNavigation = mode === "local" || !!ownerWorkspace || hasDeviceAccess;
  const displayedPage = showOwnerPane ? ownerWorkspace?.section : showHostedConnection ? "server" : page;
  const pageNeedsRuntime = mode === "local" && page !== "settings" && page !== "help";
  const navigationRevision = useRef(0);
  const [openUsage, setOpenUsage] = useState<() => void>();
  const [setupRequest, setSetupRequest] = useState<number | null>(0);
  const dismissSetup = useCallback(() => setSetupRequest(null), []);
  const [setupTarget, setSetupTarget] = useState<SetupTarget>();
  const [navigationFailure, setNavigationFailure] = useState<PageId | "server" | null>(null);
  const showWorkspace = useCallback(() => {
    navigationRevision.current += 1;
    setNavigationFailure(null);
    setHostedPanel("workspace");
  }, []);
  const showConnection = useCallback(() => {
    navigationRevision.current += 1;
    setNavigationFailure(null);
    setHostedPanel("connection");
  }, []);
  const navigate = useCallback((target: PageId, highlight?: SetupTarget) => {
    const revision = ++navigationRevision.current;
    setOpenUsage(undefined);
    setNavigationFailure(null);
    const showPage = () => {
      setSetupTarget(highlight);
      setPage(target);
      if (mode === "hosted") setHostedPanel("navigation");
    };
    const module = pageModule(mode, target);
    if (!module) { showPage(); return; }
    // Keep the actual current screen until both the target JS and CSS are ready.
    void module.prepare().then(
      () => {
        if (navigationRevision.current !== revision) return;
        if (mode === "local" && target === "usage" && page !== "usage" && runtimeReady) {
          setOpenUsage(() => () => {
            if (navigationRevision.current !== revision) return;
            setOpenUsage(undefined);
            showPage();
          });
        } else showPage();
      },
      () => { if (navigationRevision.current === revision) setNavigationFailure(target); },
    );
  }, [mode, page, runtimeReady, setPage]);
  useEffect(() => () => { navigationRevision.current += 1; }, [mode, page]);
  useEffect(() => {
    let secondFrame = 0;
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(revealStartupShell);
    });
    return () => {
      cancelAnimationFrame(firstFrame);
      cancelAnimationFrame(secondFrame);
    };
  }, []);
  const { collapsed, toggle } = useSidebar();
  const shellRef = useRef<HTMLDivElement>(null);
  useWorkspaceMotion(shellRef, displayedPage ?? undefined);
  const [modeOpen, setModeOpen] = useState(false);
  const [importRequest, setImportRequest] = useState<{ id: number; source: HTMLElement | string[] } | null>(null);
  const [importDragActive, setImportDragActive] = useState(false);
  const nextImportRequest = useRef(0);
  const modePickerRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const {
    availableUpdate,
    updateDialogOpen,
    updateCheckState,
    installingUpdate,
    updateProgress,
    updateInstallError,
    checkUpdates,
    applyUpdate,
    skipUpdate,
    openUpdateDialog,
    closeUpdateDialog,
  } = useAppUpdates();
  const sidebarButton = (id: PageId | HostedOwnerSection | "appearance", onClick: () => void, preload?: () => void) => {
    const [key, Icon] = sidebarItems[id === "pools" ? "pool" : id];
    const label = t(key);
    return <button
      key={id}
      type="button"
      className="sidebar-link"
      aria-label={label}
      aria-current={displayedPage === id ? "page" : undefined}
      data-relay-tooltip={label}
      onClick={onClick}
      onPointerEnter={preload}
      onFocus={preload}
    >
      <Icon aria-hidden />
      <span>{label}</span>
    </button>;
  };
  const navigationButton = (id: PageId) => mode === "hosted" && id === "integrations"
    ? null : sidebarButton(id, () => navigate(id), pageModule(mode, id)?.preload);
  const ownerButton = (id: HostedOwnerSection) => sidebarButton(id, () => hosted?.navigate(id));
  const focusModePicker = useCallback(() => {
    modePickerRef.current?.querySelector<HTMLButtonElement>("button")?.focus({ preventScroll: true });
  }, []);
  const selectMode = async (next: RelayMode) => {
    const revision = ++navigationRevision.current;
    setOpenUsage(undefined);
    setNavigationFailure(null);
    setModeOpen(false);
    focusModePicker();
    if (next === mode) {
      if (next === "hosted") showConnection();
      return;
    }
    if (next === "hosted") {
      try {
        await Promise.all([hostedPage.prepare(), hostedController.prepare()]);
      } catch {
        if (navigationRevision.current === revision) setNavigationFailure("server");
        return;
      }
      if (navigationRevision.current !== revision) return;
      setKeepHostedController(true);
    }
    setHostedGrant(undefined);
    setHostedPanel("connection");
    setSetupTarget(undefined);
    setMode(next);
    setImportRequest(null);
    setImportDragActive(false);
  };
  const openImport = useCallback((source: HTMLElement | string[]) => {
    if (mode === "hosted") return;
    navigationRevision.current += 1;
    importDialog.preload();
    navigate("connections");
    const id = ++nextImportRequest.current;
    setImportRequest(previous => previous?.source === source ? null : { id, source });
  }, [mode, navigate]);

  useEffect(() => {
    if (contentRef.current) {
      contentRef.current.scrollTop = 0;
      contentRef.current.scrollLeft = 0;
    }
  }, [mode, displayedPage]);

  useEffect(() => {
    if (!modeOpen) return;
    const controller = new AbortController();
    const { signal } = controller;
    const closeMenu = () => setModeOpen(false);
    // A click inside the native Hosted view does not bubble to the shell DOM.
    window.addEventListener("blur", closeMenu, { signal });
    document.addEventListener("pointerdown", (event) => {
      if (!modePickerRef.current?.contains(event.target as Node)) closeMenu();
    }, { signal });
    document.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      closeMenu();
      focusModePicker();
    }, { signal });
    return () => controller.abort();
  }, [modeOpen, focusModePicker]);

  useEffect(() => {
    if (mode === "hosted") return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    try {
      void getCurrentWebview().onDragDropEvent((event) => {
        const dialogs = document.querySelectorAll("[data-relay-dialog]");
        const top = dialogs.item(dialogs.length - 1);
        if (top && !top.querySelector("[data-import-file-target]")) {
          setImportDragActive(false);
          return;
        }
        if (event.payload.type === "enter" || event.payload.type === "over") {
          setImportDragActive(true);
          return;
        }
        setImportDragActive(false);
        if (event.payload.type === "drop" && event.payload.paths.length) {
          openImport(event.payload.paths);
        }
      }).then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      }).catch(() => undefined);
    } catch {
      // Browser previews do not expose Tauri webview metadata.
    }
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [mode, openImport]);

  const modeLabel = `${t("common.mode")}: ${t(`modes.${mode}`)}`;
  return (
    <div ref={shellRef} className={`relay-shell ${collapsed ? "sidebar-collapsed" : ""}`} data-mode={mode} data-page={displayedPage}>
      {(mode === "hosted" || keepHostedController) && <Suspense fallback={null}>
        <hostedController.Component sidebarCollapsed={collapsed} connectionVisible={showHostedConnection} showWorkspace={showWorkspace}
          showConnection={showConnection} onChange={setHosted} />
      </Suspense>}
      <aside id="desktop-sidebar" className="relay-sidebar">
        <div className="sidebar-header mode-picker" ref={modePickerRef}>
          <button
            type="button"
            className="mode-picker-trigger"
            aria-label={modeLabel}
            data-relay-tooltip={collapsed && !modeOpen ? modeLabel : undefined}
            aria-haspopup="menu"
            aria-expanded={modeOpen}
            onClick={() => setModeOpen(!modeOpen)}
          >
            <ModeIcon mode={mode} />
            <span className="mode-picker-label">{t(`modes.${mode}`)}</span>
            <ChevronDown aria-hidden />
          </button>
          {modeOpen && (
            <div className="mode-menu relay-popover-panel" role="menu">
              {(["local", "hosted"] as const).map((option) => {
                const label = t(`modes.${option}`);
                const selected = mode === option;
                return <button className="relay-popover-item" role="menuitemradio" aria-label={label}
                  aria-checked={selected} data-relay-tooltip={collapsed ? label : undefined} key={option} type="button"
                  onClick={() => void selectMode(option)}>
                  <ModeIcon mode={option} />
                  <span>{label}</span>
                  {selected && <Check className="mode-check" aria-hidden />}
                </button>;
              })}
            </div>
          )}
        </div>
        {showMainNavigation && <div className="sidebar-navigation">
          <nav className="sidebar-main-nav sidebar-nav-group" aria-label={t("nav.label")}>
            {ownerWorkspace
              ? ownerWorkspace.sections.filter(section => section !== "profile").map(ownerButton) : mainPages.map(navigationButton)}
          </nav>
        </div>}
        <div className="sidebar-bottom">
          {feedback || availableUpdate ? <Suspense fallback={null}>
            <SidebarNotices focusAfterClose={focusModePicker} version={availableUpdate?.version}
              onUpdate={openUpdateDialog} preload={updateDialog.preload} />
          </Suspense> : null}
          {mode === "local" && runtimeReady && runtime && setupRequest !== null && <Suspense fallback={null}>
            <SidebarSetup request={setupRequest} runtime={runtime} navigate={navigate}
              onDismiss={dismissSetup} />
          </Suspense>}
          <div className="sidebar-bottom-actions">
            {(mode === "local" || ownerWorkspace?.sections.includes("profile")) &&
              <nav className="sidebar-nav-utilities" aria-label={t("nav.utilities")}>
                {mode === "local" ? utilityPages.map(navigationButton) : ownerButton("profile")}
              </nav>}
            {mode === "hosted" && sidebarButton("appearance", () => setAppearanceOpen(true), appearanceDialog.preload)}
            {navigationButton("help")}
          </div>
        </div>
        <SidebarGrip shell={shellRef} sidebarId="desktop-sidebar"
          label={t(collapsed ? "shell.expand" : "shell.collapse")} expanded={!collapsed} onToggle={toggle} />
      </aside>
      <div className="relay-content" ref={contentRef}>
        {runtimeStale && <FailureNotice warning message={t("feedback.runtimeStale")} />}
        {navigationFailure ? <FailureNotice message={t("feedback.pageFailed")}>
          <Button variant="secondary"
            onClick={() => navigationFailure === "server" ? void selectMode("hosted") : navigate(navigationFailure)}>{t("common.retry")}</Button>
        </FailureNotice> : null}
        {/* Keep the Hosted grant in memory across sidebar pages, not across mode switches. */}
        {pageNeedsRuntime && !runtime && page !== "overview" ? (
          loading ? null : <RuntimeUnavailable />
        ) : (
          <div inert={pageNeedsRuntime && !runtimeReady} style={{ display: "contents" }}>
            <Suspense key={mode === "hosted" ? mode : page} fallback={null}>
              {mode === "hosted" ? <hostedPage.Component grant={hostedGrant} onGrantChange={setHostedGrant} admin={hosted}
                showOwnerPane={showOwnerPane} showConnection={showHostedConnection} onOpenConnection={showConnection}
                onOpenDevicePage={navigate} coverPane={updateDialogOpen || appearanceOpen}>
                {displayedPage === "help" && <helpCenter.Component />}
              </hostedPage.Component> : page !== "usage" && <LocalPage
                page={page}
                setupTarget={setupTarget}
                onSetup={() => setSetupRequest(previous => (previous ?? 0) + 1)}
                onImport={openImport}
                updateCheckState={updateCheckState}
                updateVersion={availableUpdate?.version ?? null}
                onCheckUpdates={() => checkUpdates({ openWhenAvailable: true, includeSkipped: true })}
              />}
            </Suspense>
            {mode === "local" && (page === "usage" || openUsage) && <Suspense fallback={null}>
              <usagePage.Component onReady={openUsage} />
            </Suspense>}
          </div>
        )}
        {pageNeedsRuntime && (runtime || page === "overview") && !runtimeReady && !loading ? <RuntimeUnavailable /> : null}
      </div>
      {importDragActive ? (
        <div className="import-drop-overlay" role="status">
          <span className="import-drop-visual"><Upload aria-hidden /></span>
          <strong>{t("accounts.dropImportFiles")}</strong>
        </div>
      ) : null}
      {importRequest ? (
        <Suspense fallback={null}>
          <importDialog.Component
            key={importRequest.id}
            initialSource={importRequest.source}
            onClose={() => setImportRequest(null)}
          />
        </Suspense>
      ) : null}
      {appearanceOpen && <Suspense fallback={null}>
        <appearanceDialog.Component onClose={() => setAppearanceOpen(false)} />
      </Suspense>}
      {updateDialogOpen && availableUpdate ? (
        <Suspense fallback={null}>
          <updateDialog.Component
            update={availableUpdate}
            installing={installingUpdate}
            progress={updateProgress}
            installError={updateInstallError}
            onInstall={() => void applyUpdate()}
            onSkip={skipUpdate}
            onClose={closeUpdateDialog}
          />
        </Suspense>
      ) : null}
    </div>
  );
}

function RuntimeUnavailable() {
  const { t } = useTranslation();
  const { refresh } = useRelayState();
  const [retrying, setRetrying] = useState(false);
  const retry = async () => {
    if (retrying) return;
    setRetrying(true);
    try {
      await refresh();
    } catch {
      // Keep the failed state visible; an unsuccessful retry is not empty data.
    } finally {
      setRetrying(false);
    }
  };
  return <div className="relay-page"><FailureNotice message={t("feedback.refreshFailed")}>
    <Button variant="secondary" busy={retrying} onClick={() => void retry()}>{t("common.retry")}</Button>
  </FailureNotice></div>;
}

function ModeIcon({ mode }: { mode: RelayMode }) {
  return mode === "local" ? <Laptop aria-hidden /> : <Cloud aria-hidden />;
}

function LocalPage({ page, setupTarget, onSetup, onImport, updateCheckState, updateVersion, onCheckUpdates }: {
  page: PageId;
  setupTarget: SetupTarget | undefined;
  onSetup: () => void;
  onImport: (anchor: HTMLElement) => void;
  updateCheckState: UpdateCheckState;
  updateVersion: string | null;
  onCheckUpdates: () => Promise<UpdateCheckState>;
}) {
  if (page === "overview") return <OverviewPage />;
  if (page === "connections") return <connectionsPage.Component onImport={onImport} setupTarget={setupTarget} />;
  if (page === "pool") return <poolPage.Component setupTarget={setupTarget} />;
  if (page === "integrations") return <integrationsPage.Component />;
  if (page === "profiles") return <profilesPage.Component />;
  if (page === "help") return <helpCenter.Component onSetup={onSetup} />;
  return <settingsPage.Component updateCheckState={updateCheckState} updateVersion={updateVersion} onCheckUpdates={onCheckUpdates} />;
}
