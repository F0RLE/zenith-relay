import { useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import type { AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { observeSignInSlot, type SignInSlotBounds } from "@shared/accounts/sign-in/observeSignInSlot";
import { desktopAppearance } from "@/components/desktopAppearance";
import { privateSignIn } from "@/api/desktopAuthorization";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useLocale } from "@/i18n/LocaleProvider";

type NativeAttempt = { id: string; method: AccountSignInMethod; url: string; expiresAt: number };
type SignInCommand = { kind: "account-sign-in-open"; bounds: SignInSlotBounds } & NativeAttempt
  | { kind: "account-sign-in-place"; id: string; bounds: SignInSlotBounds | null }
  | { kind: "account-sign-in-close" | "account-sign-in-focus"; id: string };
type SignInEvent = { kind: "account-sign-in"; id: string; status: "ready" | "failed" | "callback"; url?: unknown };
type SignInHost = EventTarget & { postMessage(command: SignInCommand): void };

export function accountSignInHost() {
  if (desktopAppearance?.integrated !== true || desktopAppearance.nativeAccountSignIn !== 1) return;
  if (desktopAppearance.desktopAuthorization && !privateSignIn() && location.hostname !== "localhost") return;
  return (window as Window & { chrome?: { webview?: SignInHost } }).chrome?.webview;
}

export function focusNativeAccountSignIn(id: string) {
  accountSignInHost()?.postMessage({ kind: "account-sign-in-focus", id });
}

export function NativeAccountSignInPage({ attempt, onReady, onCallback, onUnavailable }: {
  attempt: NativeAttempt;
  onReady: (id: string | undefined) => void;
  onCallback: (id: string, url: string) => void;
  onUnavailable: ((id: string) => void) | undefined;
}) {
  const { t } = useLocale();
  const [status, setStatus] = useState<"opening" | "ready" | "failed">("opening");
  const slot = useRef<HTMLDivElement>(null);
  const { id, method, url, expiresAt } = attempt;
  const deliver = useEffectEvent(onCallback);
  const unavailable = useEffectEvent(() => onUnavailable?.(id));

  useLayoutEffect(() => {
    const element = slot.current;
    const host = accountSignInHost();
    if (!element || !host) {
      unavailable();
      return;
    }
    const dialog = element.closest("dialog");
    let opened = false;
    let retired = false;
    let timeout: number | undefined;
    const close = () => {
      if (retired) return;
      retired = true;
      window.clearTimeout(timeout);
      if (opened) {
        try { host.postMessage({ kind: "account-sign-in-close", id }); } catch { /* Host already closed. */ }
      }
    };
    const fail = () => {
      close();
      onReady(undefined);
      setStatus("failed");
      unavailable();
    };
    const receive = (event: Event) => {
      const data = (event as MessageEvent<SignInEvent>).data;
      if (!opened || retired || data?.kind !== "account-sign-in" || data.id !== id) return;
      window.clearTimeout(timeout);
      if (data.status === "ready") {
        onReady(id);
        setStatus("ready");
      } else if (data.status === "failed") fail();
      else if (data.status === "callback" && typeof data.url === "string" && data.url.length <= 8192) {
        close();
        deliver(id, data.url);
      }
    };
    host.addEventListener("message", receive);
    const stop = observeSignInSlot(element, () => dialog !== [...document.querySelectorAll("dialog:modal")].at(-1), bounds => {
      if (retired) return;
      if (!opened && bounds) {
        opened = true;
        timeout = window.setTimeout(fail, 12_000);
        try { host.postMessage({ kind: "account-sign-in-open", id, method, url, expiresAt, bounds }); }
        catch { fail(); }
      } else if (opened) {
        try { host.postMessage({ kind: "account-sign-in-place", id, bounds }); }
        catch { fail(); }
      }
    });
    return () => {
      stop();
      host.removeEventListener("message", receive);
      close();
    };
  }, [id, method, url, expiresAt, onReady]);

  return <section className="oauth-page" aria-label={t("connections.signInPage")}>
    <div className="oauth-page-slot" ref={slot}>
      {status === "failed" ? <FailureNotice message={t(onUnavailable ? "localAccounts.signInFailed" : "localAccounts.nativeSignInUnavailable")} />
        : status !== "ready" && <div className="oauth-page-state" role="status">
        <span>{t("localAccounts.preparingSignIn")}</span>
      </div>}
    </div>
  </section>;
}
