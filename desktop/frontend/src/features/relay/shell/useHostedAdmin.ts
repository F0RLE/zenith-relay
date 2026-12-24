import { memo, useCallback, useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { HostedOwnerSection } from "@shared/hosted/hostedOwnerWorkspace";
import {
  closeHostedAdmin, navigateHostedAdmin, onHostedAdminOrigin, onHostedAdminState,
  openHostedAdmin, setHostedAdminAppearance, type HostedAdminAppearance, type HostedAdminState,
} from "../api/hostedDevice";
import { subscribeToEvent } from "../api/eventSubscription";
import { useRelayState } from "../state/RelayStateProvider";
import { RELAY_STORAGE_KEYS, readRelayPreference, writeRelayPreference } from "../state/relayPreferences";

type Active = {
  id: string; state?: HostedAdminState; origin?: string; stop?: () => void; timer?: number; closing?: Promise<void>;
  appearance?: HostedAdminAppearance; appearanceRevision: number; accountMove?: true; reconnecting: boolean;
};
type Reconnect = { address: string; delay: number };
const systemColorScheme = "(prefers-color-scheme: dark)";
let pendingClose: Promise<void> | undefined;
function hostedAppearance(theme: "system" | "light" | "dark", locale: string, systemDark: boolean, sidebarCollapsed: boolean): HostedAdminAppearance {
  return { theme: theme === "system" ? systemDark ? "dark" : "light" : theme, locale, sidebarCollapsed };
}

function useHostedAdmin(sidebarCollapsed: boolean, connectionVisible: boolean, showWorkspace: () => void, showConnection: () => void) {
  const { mode, theme } = useRelayState();
  const { i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const [savedAddress, setSavedAddress] = useState(() => readRelayPreference(RELAY_STORAGE_KEYS.hostedAdminAddress, ""));
  const [restoring, setRestoring] = useState(() => !!savedAddress);
  const [view, setView] = useState<{ id: string; state?: HostedAdminState }>();
  const [external, setExternal] = useState<{ id: string; origin: string }>();
  const [error, setError] = useState<unknown>();
  const [retry, setRetry] = useState<Reconnect>();
  const active = useRef<Active>(undefined);
  const workspace = view?.state?.kind === "workspace" ? view.state : undefined;
  const signInPage = view?.state?.kind === "sign-in";
  const code = view?.state?.kind === "code" ? view.id : undefined;
  const externalOrigin = external?.id === view?.id && external?.origin !== savedAddress ? external?.origin : undefined;

  const release = useCallback((current = active.current) => {
    if (!current) return Promise.resolve();
    if (current.closing) return current.closing;
    current.stop?.();
    window.clearTimeout(current.timer);
    const closing = closeHostedAdmin(current.id).catch(() => undefined).finally(() => {
      if (pendingClose === closing) pendingClose = undefined;
      if (active.current !== current) return;
      active.current = undefined;
      setView(undefined);
      setExternal(undefined);
    });
    return (pendingClose = current.closing = closing);
  }, []);

  const dismissError = useCallback(() => {
    if (active.current?.reconnecting) void release();
    setRetry(undefined);
    setError(undefined);
  }, [release]);

  async function start(address: string, intent: "sign-in" | "restore" | "retry") {
    const promptPasskey = intent === "sign-in";
    const prior = active.current;
    // A quick mode switch can return while the previous pane is still closing.
    // Wait for that close below; only a live pane can be reused.
    if (prior && !prior.closing && !prior.reconnecting) {
      if (prior.state?.kind !== "workspace" && !(promptPasskey && prior.state?.kind === "sign-in")) return;
      if (prior.origin === address) {
        showWorkspace();
        return;
      }
    }
    const current: Active = { id: crypto.randomUUID(), appearanceRevision: 0, reconnecting: intent === "retry" };
    active.current = current;
    // A silent retry must not replace the form, lock the field or steal focus.
    if (!current.reconnecting) {
      setRestoring(!promptPasskey);
      setView({ id: current.id });
      setExternal(undefined);
      dismissError();
    }
    if (prior) await release(prior);
    else if (pendingClose) await pendingClose;
    if (current.closing || active.current !== current) return;
    function end(cause?: unknown) {
      if (active.current !== current || current.closing) return;
      setRestoring(false);
      setError(cause);
      setRetry(previous => cause === "device_server_unavailable"
        ? { address: current.origin ?? address, delay: previous ? Math.min(previous.delay * 2, 30_000) : 2_000 }
        : undefined);
      showConnection();
      void release(current);
    }
    try {
      current.stop = await onHostedAdminState((id, state) => {
        if (id !== current.id || active.current !== current || current.closing) return;
        window.clearTimeout(current.timer);
        setRestoring(false);
        const previous = current.state;
        current.state = state;
        if (state.kind === "workspace" || state.kind === "sign-in" || state.kind === "prompting" || state.kind === "code") {
          current.reconnecting = false;
          setRetry(undefined);
          setError(undefined);
          setView({ id, state });
          if ((state.kind === "workspace" || state.kind === "sign-in") && previous?.kind !== state.kind) showWorkspace();
          if (state.kind === "code" && previous?.kind !== "code") showConnection();
        } else {
          const cause = state.kind === "rejected" ? "hosted_admin_sign_in_failed"
            : state.kind === "unsupported" ? "hosted_admin_passkey_unsupported"
            : state.kind === "unavailable" ? "device_server_unavailable" : undefined;
          end(cause);
        }
      });
      if (current.closing || active.current !== current) { current.stop(); return; }
      current.appearance = hostedAppearance(theme, locale, matchMedia(systemColorScheme).matches, sidebarCollapsed);
      const target = await openHostedAdmin(current.id, address, current.appearance, promptPasskey);
      if (active.current !== current || current.closing) {
        void closeHostedAdmin(current.id).catch(() => undefined);
        return;
      }
      current.origin = target.origin;
      if (target.account_move) current.accountMove = target.account_move;
      setSavedAddress(target.origin);
      writeRelayPreference(RELAY_STORAGE_KEYS.hostedAdminAddress, target.origin);
      if (!current.state) current.timer = window.setTimeout(() => end("hosted_admin_window_unavailable"), 15_000);
    } catch (cause) {
      end(cause);
    }
  }

  const restore = useEffectEvent(() => {
    if (active.current?.state?.kind === "workspace" && !active.current.closing) showWorkspace();
    else if (savedAddress) void start(savedAddress, "restore");
  });
  const reconnect = useEffectEvent(() => {
    if (retry && connectionVisible) void start(retry.address, "retry");
  });
  useEffect(() => {
    if (!connectionVisible || !retry) return;
    let started = false;
    const run = () => {
      if (started || document.hidden) return;
      started = true;
      reconnect();
    };
    const timer = window.setTimeout(run, retry.delay);
    window.addEventListener("online", run);
    document.addEventListener("visibilitychange", run);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("online", run);
      document.removeEventListener("visibilitychange", run);
      if (active.current?.reconnecting) void release();
    };
  }, [connectionVisible, retry, release]);
  useEffect(() => () => { void release(); }, [release]);
  useEffect(() => {
    if (mode !== "hosted") {
      if (retry) dismissError();
      const current = active.current;
      // Keep only the trusted local owner view available for account moves.
      // HostedAdminPane removes its native bounds when leaving the tab.
      if (current?.accountMove !== true || current.state?.kind !== "workspace" || externalOrigin) void release();
    }
  }, [mode, release, externalOrigin, retry, dismissError]);
  useEffect(() => {
    // Restore only on entering Hosted, never after cancelling a provider redirect.
    if (mode !== "hosted") return;
    // Deferring a frame avoids opening a view for a discarded initial render.
    const frame = requestAnimationFrame(restore);
    return () => cancelAnimationFrame(frame);
  }, [mode]);

  useEffect(() => {
    return subscribeToEvent(onHostedAdminOrigin, next => {
      const current = active.current;
      if (next.id !== current?.id) return;
      // The origin may have changed just before an appearance update reached the view.
      if (next.origin !== current.origin) delete current.appearance;
      setExternal(next);
    });
  }, []);

  const paneId = workspace || signInPage || code ? view?.id : undefined;
  useEffect(() => {
    const current = active.current;
    if (!current || current.id !== paneId || current.closing || externalOrigin) return;
    const system = matchMedia(systemColorScheme);
    const sync = () => {
      const next = hostedAppearance(theme, locale, system.matches, sidebarCollapsed);
      if (current.appearance?.theme === next.theme && current.appearance.locale === next.locale
        && current.appearance.sidebarCollapsed === next.sidebarCollapsed) return;
      current.appearance = next;
      void setHostedAdminAppearance(current.id, ++current.appearanceRevision, next).catch(() => {
        if (current.appearance === next) delete current.appearance;
      });
    };
    sync();
    if (theme !== "system") return;
    system.addEventListener("change", sync);
    return () => system.removeEventListener("change", sync);
  }, [paneId, theme, locale, sidebarCollapsed, externalOrigin]);

  function navigate(section: HostedOwnerSection) {
    if (!view || !workspace?.sections.includes(section)) return;
    if (workspace.section !== section || externalOrigin) {
      void navigateHostedAdmin(view.id, section).catch(cause => {
        setError(cause);
        showConnection();
      });
    }
    showWorkspace();
  }

  const failPane = useCallback(() => {
    setError("hosted_admin_window_unavailable");
    showConnection();
    void release();
  }, [release, showConnection]);

  return {
    address: retry?.address ?? savedAddress, workspace, code, signInPage, id: view?.id, externalOrigin,
    restoring, signingIn: Boolean(view && !workspace && !signInPage), error, dismissError,
    cancelSignIn: () => { if (active.current?.state?.kind === "sign-in") { showConnection(); void release(); } },
    signIn: (address: string) => void start(address, "sign-in"), navigate, failPane,
  };
}

export type HostedAdmin = ReturnType<typeof useHostedAdmin>;

export const HostedAdminController = memo(function HostedAdminController({ sidebarCollapsed, connectionVisible, showWorkspace, showConnection, onChange }: {
  sidebarCollapsed: boolean; connectionVisible: boolean; showWorkspace: () => void; showConnection: () => void; onChange: (admin: HostedAdmin) => void;
}) {
  const admin = useHostedAdmin(sidebarCollapsed, connectionVisible, showWorkspace, showConnection);
  useLayoutEffect(() => onChange(admin), [admin, onChange]);
  return null;
});
