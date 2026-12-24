import { useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { flushSync } from "react-dom";
import { customerReferral } from "@/api/customer/customer";
import { isPlainNavigationClick } from "./browserNavigation";
import { customerLoginPath, customerPageAt } from "./routes";

type Destination<T> = { ready: T } | { login: true };
type Entry<T> = { pathname: string; loginUrl?: URL; ready?: T; arrival?: "cabinet" | "back" };
export type LandingPosition = { section: string; offset: number };

function entryPath(url: URL) {
  return { pathname: url.pathname, ...(url.pathname === "/login" && { loginUrl: url }) };
}

function landingPosition() {
  const headerBottom = document.querySelector(".landing-header")?.getBoundingClientRect().bottom ?? 0;
  for (const section of document.querySelectorAll(".landing-home .landing-stop")) {
    const { top, bottom } = section.getBoundingClientRect();
    if (bottom > headerBottom + 1) return { section: section.id, offset: -top };
  }
}

// Only landing-to-cabinet links use this handoff. The workspace owns its own routes.
export function useCabinetNavigation<T>(prepare: (signal: AbortSignal) => Promise<Destination<T>>) {
  const [entry, setEntry] = useState<Entry<T>>(() => entryPath(new URL(location.href)));
  const pending = useRef<{ href: string; controller: AbortController } | null>(null);
  const previous = useRef<{ href: string; title: string; position: LandingPosition | undefined }>(null);

  const open = useCallback(async (url: URL, traversing = false, onLoginRequired?: () => void) => {
    if (pending.current?.href === url.href) return;
    pending.current?.controller.abort();
    const controller = new AbortController();
    pending.current = { href: url.href, controller };
    const from = location.href;
    const bookmark = traversing ? null : { href: from, title: document.title, position: landingPosition() };
    const destination = await prepare(controller.signal);
    if (controller.signal.aborted) return;
    pending.current = null;
    if (location.href !== from) return;
    const login = "login" in destination;
    if (login && onLoginRequired) { onLoginRequired(); return; }
    const ref = customerReferral(url.searchParams) ?? customerReferral(new URL(from).searchParams);
    const target = login ? new URL(customerLoginPath(customerPageAt(url) === "keys", ref), url) : url;
    if (!traversing) {
      previous.current = bookmark;
      history.pushState(null, "", target);
    } else if (login) {
      history.replaceState(null, "", target);
    }
    setEntry({ ...entryPath(target), arrival: "cabinet", ...(login ? {} : destination) });
  }, [prepare]);

  useEffect(() => {
    function cancel() {
      pending.current?.controller.abort();
      pending.current = null;
    }
    function traverse() {
      cancel();
      const url = new URL(location.href);
      if (url.pathname === "/" && entry.pathname !== "/") {
        // Restore the landing DOM before the browser restores its scroll position.
        flushSync(() => setEntry({ pathname: "/", arrival: "back" }));
      } else if (entry.pathname === "/") {
        if (customerPageAt(url)) void open(url, true);
        else if (url.pathname === "/login") setEntry({ ...entryPath(url), arrival: "cabinet" });
      }
    }
    window.addEventListener("popstate", traverse);
    window.addEventListener("pagehide", cancel);
    return () => {
      window.removeEventListener("popstate", traverse);
      window.removeEventListener("pagehide", cancel);
      cancel();
    };
  }, [entry.pathname, open]);

  useLayoutEffect(() => {
    if (entry.arrival === "cabinet") {
      window.scrollTo({ top: 0, behavior: "instant" });
      if (entry.pathname !== "/login") document.querySelector<HTMLElement>("#root main")?.focus({ preventScroll: true });
    } else if (entry.arrival === "back") {
      if (previous.current) document.title = previous.current.title;
    }
  }, [entry.arrival, entry.pathname]);

  function onCabinetClick(event: MouseEvent<HTMLElement>, onLoginRequired?: () => void) {
    if (!isPlainNavigationClick(event)) return;
    const link = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>("a[href]") : null;
    if (!link || (link.target && link.target !== "_self") || link.hasAttribute("download")) return;
    const url = new URL(link.href);
    if (url.origin !== location.origin || !customerPageAt(url)) return;
    event.preventDefault();
    void open(url, false, onLoginRequired);
  }

  function returnFromLogin(href: string) {
    history.pushState(null, "", href);
    setEntry({ pathname: "/" });
  }

  const restorePosition = entry.arrival === "back" && previous.current?.href === location.href
    ? previous.current.position : undefined;
  return { ...entry, onCabinetClick, restorePosition, returnFromLogin };
}
