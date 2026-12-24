import { useLayoutEffect, useRef } from "react";
import { Loader } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { observeSignInSlot } from "@shared/accounts/sign-in/observeSignInSlot";
import { relayCommands } from "@/features/relay/api/commands";

let viewRevision = 0;

export function OAuthPage({ loginId, suspended, automatic, ready, onPlacement }: {
  loginId: string;
  suspended: boolean;
  automatic: boolean;
  ready: boolean;
  onPlacement: (page: { loginId: string; state: "ready" | "failed" }) => void;
}) {
  const { t } = useTranslation();
  const slot = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = slot.current;
    if (!element || suspended || automatic) return;
    let disposed = false;
    let placement = 0;
    const dialog = element.closest("[data-relay-dialog]");
    const hasOverlay = () => dialog !== [...document.querySelectorAll("[data-relay-dialog]")].at(-1)
      || Boolean(document.querySelector(".app-context-menu"));
    const stop = observeSignInSlot(element, hasOverlay, bounds => {
      const revision = placement = ++viewRevision;
      void relayCommands.placeOAuthView(loginId, revision, bounds).catch(() => false).then((placed) => {
        if (disposed || placement !== revision || !bounds) return;
        onPlacement({ loginId, state: placed ? "ready" : "failed" });
      });
    });
    return () => {
      disposed = true;
      stop();
      void relayCommands.placeOAuthView(loginId, ++viewRevision, null).catch(() => undefined);
    };
  }, [automatic, loginId, onPlacement, suspended]);

  return <section className="oauth-page" aria-label={t("accounts.signInPage")}>
    <div className="oauth-page-slot" ref={slot}>
      {!ready && <div className="oauth-page-state" role="status">
        <Loader className="spin" />
        <span>{t(automatic ? "accounts.automaticSignInProgress" : "accounts.preparingSignIn")}</span>
      </div>}
    </div>
  </section>;
}
