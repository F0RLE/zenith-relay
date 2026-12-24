import { useLayoutEffect, useRef, useState, useSyncExternalStore, type MouseEventHandler } from "react";
import { canOpenCustomerCabinet, type ClosedSite } from "@/api/public/publicConfig";
import { ArrowDown } from "@/components/Icons";
import { useSiteBrand, useSiteTitle } from "@/components/SiteBrand";
import { useTheme } from "@/components/useTheme";
import { useLocale } from "@/i18n/LocaleProvider";
import type { LandingPosition } from "../app/useCabinetNavigation";
import { PublicAccessButton, type PublicAccessAction } from "../public/PublicCustomerAccess";
import { LandingConnection } from "./LandingConnection";
import { LandingPricing, useLandingPricing } from "./LandingPricing";
import { LandingSignIn, signInPanelId, signInTitleId, type LandingSignInState } from "./LandingSignIn";
import { connectionClient } from "./connectionOptions";
import { RequestWeave } from "./RequestWeave";
import { PublicHeader } from "./PublicHeader";
import { PublicFooter } from "./PublicFooter";
import { useLandingScroll } from "./useLandingScroll";

const compactEntryQuery = "(max-width: 700px), (max-width: 1000px) and (max-height: 500px) and (pointer: coarse)";
const compactEntry = () => matchMedia(compactEntryQuery).matches;
function onEntryLayoutChange(notify: () => void) {
  const media = matchMedia(compactEntryQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

function LandingTitle() {
  useSiteTitle();
  return null;
}

export function LandingPage({ site, action, signIn, onCabinetClick, restorePosition }: {
  site: ClosedSite; action?: PublicAccessAction | undefined; signIn?: LandingSignInState | undefined;
  onCabinetClick?: MouseEventHandler<HTMLDivElement>; restorePosition?: LandingPosition | undefined;
}) {
  const { theme, chromeTheme, toggleTheme } = useTheme();
  const { t } = useLocale();
  const { displayName: name } = useSiteBrand();
  const headerAction = action?.kind === "cabinet" ? action : undefined;
  const cabinetEnabled = canOpenCustomerCabinet(site);
  const start = action?.kind === "cabinet" ? undefined : action;
  const signingIn = Boolean(signIn);
  const directEntry = signIn?.backHref !== undefined;
  const [entry, setEntry] = useState({ incoming: signIn, present: signIn, visit: 0 });
  if (signIn !== entry.incoming) {
    setEntry({ incoming: signIn, present: signIn ?? entry.present,
      visit: signIn && !entry.incoming ? entry.visit + 1 : entry.visit });
  }
  const pricing = useLandingPricing(!directEntry);
  const showGuide = !directEntry && !start && pricing.catalog !== null && !pricing.visible;
  const compact = useSyncExternalStore(onEntryLayoutChange, compactEntry);
  const hideNavigation = compact && signingIn;
  const landing = useRef<HTMLDivElement>(null);
  const signInPanel = useRef<HTMLDivElement>(null);
  const signInTitle = useRef<HTMLHeadingElement>(null);
  const wasSigningIn = useRef(false);
  useLandingScroll(landing, signingIn, pricing.visible);
  useLayoutEffect(() => {
    const tint = document.createElement("meta");
    tint.name = "theme-color";
    tint.content = getComputedStyle(document.documentElement).backgroundColor;
    document.head.append(tint);
    return () => tint.remove();
  }, [chromeTheme]);
  useLayoutEffect(() => {
    if (signingIn || !entry.present) return;
    // Keep the panel under the returning hero until its CSS visibility transition ends.
    const exit = signInPanel.current?.getAnimations().find(animation =>
      "transitionProperty" in animation && animation.transitionProperty === "visibility");
    const remove = () => setEntry(current => current.incoming ? current : { ...current, present: undefined });
    if (!exit) { remove(); return; }
    let waiting = true;
    const finish = () => { if (waiting) remove(); };
    void exit.finished.then(finish, finish);
    return () => { waiting = false; };
  }, [signingIn, entry.present]);
  useLayoutEffect(() => {
    if (signingIn) {
      if (!wasSigningIn.current) window.scrollTo({ top: 0, behavior: "instant" });
      if (!wasSigningIn.current || document.activeElement === document.body) {
        signInTitle.current?.focus({ preventScroll: true });
      }
    } else if (wasSigningIn.current) {
      const target = landing.current?.querySelector<HTMLElement>(".landing-start, .landing-dashboard")
        ?? landing.current?.querySelector<HTMLElement>("#top");
      target?.focus({ preventScroll: true });
    }
    wasSigningIn.current = signingIn;
  }, [compact, signingIn]);
  useLayoutEffect(() => {
    if (directEntry) return;
    const root = landing.current;
    const targetId = restorePosition?.section
      ?? (location.hash.slice(1) || (connectionClient(location.search) ? "connection" : ""));
    if (!root || !targetId) return;
    const navigation = performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined;
    if (!restorePosition && (navigation?.type === "back_forward" || (navigation?.type === "reload" && scrollY))) return;
    let alignedTarget: HTMLElement | undefined;
    const align = () => {
      if (root.hasAttribute("data-sign-in")) return;
      const target = document.getElementById(targetId);
      if (!target || !root.contains(target)) return;
      if (alignedTarget !== target) {
        target.focus({ preventScroll: true });
        alignedTarget = target;
      }
      if (restorePosition) {
        window.scrollTo({ top: scrollY + target.getBoundingClientRect().top + restorePosition.offset, behavior: "instant" });
        return;
      }
      const anchor = target.id === "contacts" && getComputedStyle(target).position === "sticky"
        ? target.closest("#connection") ?? target : target;
      anchor.scrollIntoView({ behavior: "instant" });
    };
    const followsLoadingContent = ["pricing", "connection", "contacts"].includes(targetId);
    if (followsLoadingContent) root.dataset.aligningFragment = "";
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
  }, [directEntry, restorePosition]);
  return <div ref={landing} className="relay-app landing landing-home"
    data-sign-in={signingIn ? (directEntry ? "direct" : "inline") : undefined}
    data-customer-entry={cabinetEnabled ? "" : undefined}
    data-theme={theme} data-chrome-theme={chromeTheme} style={{ colorScheme: theme }} onClick={onCabinetClick}>
    {!entry.present && <LandingTitle />}
    <a className="skip-link" href="#main-content" inert={hideNavigation} aria-hidden={hideNavigation || undefined}>{t("landing.skip")}</a>
    <PublicHeader theme={theme} toggleTheme={toggleTheme} action={headerAction} inert={hideNavigation} />
    <main id="main-content" className="landing-main" tabIndex={-1}>
      <section className="landing-stop landing-opening" id="top" aria-labelledby={signingIn ? signInTitleId : "landing-title"} tabIndex={-1}>
        <div className="landing-entry-stage">
          <div className="landing-hero" inert={signingIn} aria-hidden={signingIn || undefined}>
            <div className="landing-hero-content"><div className="landing-copy">
              <h1 id="landing-title"><span>{t("landing.title")}</span>{" "}<span>{t("landing.titleEnd")}</span></h1>
              {(start || pricing.visible || showGuide) && <div className="landing-actions">
                <PublicAccessButton action={start} className="landing-start" signInPanel={signInPanelId} />
                {pricing.visible && <a className="landing-jump" href="#pricing">{t("landing.modelsAndPricing")}</a>}
                {showGuide && <a className="landing-jump" href="#connection">{t("landing.connectApi")}<ArrowDown aria-hidden="true" /></a>}
              </div>}
            </div></div>
            <RequestWeave description={t("flow.description", { name })} brandLabel={name} inputLabel={t("flow.input")}
              outputLabel={t("flow.output")} liveActivity={!directEntry && site.landingActivity === true} />
          </div>
          {entry.present && <div id={signInPanelId} ref={signInPanel} className="landing-sign-in"
            inert={!signingIn} aria-hidden={!signingIn || undefined}>
            <LandingSignIn key={entry.visit} {...entry.present} active={signingIn} compact={compact} titleRef={signInTitle} />
          </div>}
        </div>
      </section>
      {pricing.visible && <LandingPricing name={name} catalog={pricing.catalog} retry={pricing.retry} />}
      {!directEntry && <LandingConnection name={name} showKeyLink={cabinetEnabled}
        footer={<PublicFooter status={site.modelStatus} />} />}
    </main>
  </div>;
}
