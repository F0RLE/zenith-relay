import { useLayoutEffect, useRef, useSyncExternalStore, type MouseEventHandler } from "react";
import type { ClosedSite } from "../../api/publicConfig";
import { useSiteBrand, useSiteTitle } from "../../components/SiteBrand";
import { useTheme } from "../../components/useTheme";
import { useLocale } from "../../i18n/LocaleProvider";
import { defaultSiteName } from "../../installation";
import type { LandingPosition } from "../app/useCabinetNavigation";
import { PublicAccessButton, type PublicAccessAction, type PublicSignIn } from "../public/PublicCustomerAccess";
import { LandingConnection } from "./LandingConnection";
import { LandingPricing } from "./LandingPricing";
import { LandingSignIn, signInPanelId, signInTitleId } from "./LandingSignIn";
import { connectionClient } from "./connectionOptions";
import { RequestWeave } from "./RequestWeave";
import { PublicHeader } from "./PublicHeader";
import { PublicFooter } from "./PublicFooter";
import { useLandingScroll } from "./useLandingScroll";
import "./landing.css";
import "./landing-sign-in.css";

const compactEntryQuery = "(max-width: 700px), (max-width: 1000px) and (max-height: 500px) and (pointer: coarse)";
const compactEntry = () => matchMedia(compactEntryQuery).matches;
function onEntryLayoutChange(notify: () => void) {
  const media = matchMedia(compactEntryQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

export function LandingPage({ site, action, signIn, onCabinetClick, restorePosition }: {
  site?: ClosedSite; action?: PublicAccessAction | undefined; signIn?: PublicSignIn | undefined;
  onCabinetClick: MouseEventHandler<HTMLDivElement>; restorePosition: LandingPosition | undefined;
}) {
  const { theme, chromeTheme, toggleTheme } = useTheme();
  const { t } = useLocale();
  const { displayName: name } = useSiteBrand();
  useSiteTitle();
  const weaveName = name === defaultSiteName ? "Relay" : name;
  const cabinet = !site || Boolean(site.loginMethods);
  const headerAction = !site ? { kind: "cabinet" } as const : action?.kind === "cabinet" ? action : undefined;
  const start = !site ? { kind: "preview" } as const : action?.kind === "cabinet" ? undefined : action;
  const signingIn = signIn?.open === true;
  const compact = useSyncExternalStore(onEntryLayoutChange, compactEntry);
  const hideNavigation = compact && signingIn;
  const landing = useRef<HTMLDivElement>(null);
  const signInTitle = useRef<HTMLHeadingElement>(null);
  const wasSigningIn = useRef(false);
  useLandingScroll(landing, signingIn);
  useLayoutEffect(() => {
    const tint = document.createElement("meta");
    tint.name = "theme-color";
    tint.content = getComputedStyle(document.documentElement).backgroundColor;
    document.head.append(tint);
    return () => tint.remove();
  }, [chromeTheme]);
  useLayoutEffect(() => {
    if (signingIn) {
      if (!wasSigningIn.current) window.scrollTo({ top: 0, behavior: "instant" });
      if (!wasSigningIn.current || document.activeElement === document.body) {
        signInTitle.current?.focus({ preventScroll: true });
      }
    } else if (wasSigningIn.current) {
      const target = landing.current?.querySelector<HTMLElement>(".landing-start, .landing-dashboard")
        ?? landing.current?.querySelector<HTMLElement>("#top");
      target?.focus();
    }
    wasSigningIn.current = signingIn;
  }, [compact, signingIn]);
  useLayoutEffect(() => {
    const root = landing.current;
    const targetId = restorePosition?.section
      ?? (location.hash.slice(1) || (connectionClient(location.search) ? "connection" : ""));
    const target = document.getElementById(targetId);
    if (!root || !target || !root.contains(target)) return;
    const navigation = performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined;
    if (!restorePosition && (navigation?.type === "back_forward" || (navigation?.type === "reload" && scrollY))) return;
    const align = () => {
      if (root.hasAttribute("data-sign-in")) return;
      if (restorePosition) {
        window.scrollTo({ top: scrollY + target.getBoundingClientRect().top + restorePosition.offset, behavior: "instant" });
        return;
      }
      const anchor = target.id === "contacts" && getComputedStyle(target).position === "sticky"
        ? target.closest("#connection") ?? target : target;
      anchor.scrollIntoView({ behavior: "instant" });
    };
    const followsLoadingContent = ["pricing", "connection", "contacts"].includes(target.id);
    if (followsLoadingContent) root.dataset.aligningFragment = "";
    target.focus({ preventScroll: true });
    align();
    if (!followsLoadingContent) return;
    // Keep the initial link in place as fonts and prices arrive; stop at the first interaction.
    let frame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(align);
    });
    const input = new AbortController();
    const stop = () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      input.abort();
      delete root.dataset.aligningFragment;
    };
    for (const event of ["wheel", "pointerdown", "keydown", "hashchange"]) {
      window.addEventListener(event, stop, { capture: true, passive: true, signal: input.signal });
    }
    observer.observe(root);
    return stop;
  }, [restorePosition]);
  return <div ref={landing} className="relay-app landing landing-home" data-sign-in={signingIn || undefined}
    data-theme={theme} data-chrome-theme={chromeTheme} style={{ colorScheme: theme }} onClick={onCabinetClick}>
    <a className="skip-link" href="#main-content" inert={hideNavigation} aria-hidden={hideNavigation || undefined}>{t("landing.skip")}</a>
    <PublicHeader theme={theme} toggleTheme={toggleTheme} action={headerAction} inert={hideNavigation} />
    <main id="main-content" className="landing-main" tabIndex={-1}>
      <section className="landing-stop landing-opening" id="top" aria-labelledby={signingIn ? signInTitleId : "landing-title"} tabIndex={-1}>
        <div className="landing-entry-stage">
          <div className="landing-hero" inert={signingIn} aria-hidden={signingIn || undefined}>
            <div className="landing-hero-content"><div className="landing-copy">
              <h1 id="landing-title"><span>{t("landing.title")}</span>{" "}<span>{t("landing.titleEnd")}</span></h1>
              {site && !site.loginMethods && <p>{t("unavailable.setup")}</p>}
              <div className="landing-actions">
                <PublicAccessButton action={start} className="landing-start" signInPanel={signInPanelId} />
                <a className="landing-jump" href="#pricing">{t("landing.modelsAndPricing")}</a>
              </div>
            </div></div>
            <RequestWeave description={t("flow.description", { name: weaveName })} brandLabel={weaveName} inputLabel={t("flow.input")}
              outputLabel={t("flow.output")} liveActivity={site?.landingActivity === true} />
          </div>
          {signIn && <LandingSignIn {...signIn} compact={compact} titleRef={signInTitle} />}
        </div>
      </section>
      <LandingPricing name={name} allowPreview={!site} cabinet={cabinet} />
      <LandingConnection name={name} preview={!site} cabinet={cabinet} footer={<PublicFooter />} />
    </main>
  </div>;
}
