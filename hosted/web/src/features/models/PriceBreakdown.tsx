import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { observeOverlayPosition } from "../../../../../shared/frontend/observeOverlayPosition";
import { HostedTooltipBubble, openHostedTooltip, placeHostedTooltip, tooltipHoverDelayMs } from "../../components/HostedTooltipBubble";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatModelPrice, modelRate, type ModelRates } from "./model";

export type Breakdown = { label: string; unit: string; content: ReactNode };

function priceTextBounds(summary: HTMLElement) {
  // Measure the price text without the empty space in its grid columns.
  const nodes = document.createNodeIterator(summary, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
  for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
    if (!node.textContent?.trim()) continue;
    range.selectNodeContents(node);
    const rect = range.getBoundingClientRect();
    if (!rect.width) continue;
    left = Math.min(left, rect.left);
    top = Math.min(top, rect.top);
    right = Math.max(right, rect.right);
    bottom = Math.max(bottom, rect.bottom);
  }
  return left < right ? new DOMRect(left, top, right - left, bottom - top) : summary.getBoundingClientRect();
}

export function PriceBreakdown({ breakdown, children }: { breakdown: Breakdown; children: ReactNode }) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const summary = useRef<HTMLSpanElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const pointerTimer = useRef<number | undefined>(undefined);
  const [mode, setMode] = useState<"peek" | "pinned" | null>(null);
  const open = mode !== null;
  const cancelPointerTimer = () => window.clearTimeout(pointerTimer.current);
  useEffect(() => () => window.clearTimeout(pointerTimer.current), []);

  useLayoutEffect(() => {
    const button = trigger.current, price = summary.current, box = panel.current;
    if (!open || !button || !price || !box) return;
    openHostedTooltip(box);
    const scrollPane = button.closest(".relay-content");
    const place = () => {
      const anchor = priceTextBounds(price);
      const bounds = scrollPane?.getBoundingClientRect();
      if (!anchor.width || anchor.bottom <= Math.max(0, bounds?.top ?? 0)
        || anchor.top >= Math.min(innerHeight, bounds?.bottom ?? innerHeight)) {
        setMode(null);
        return;
      }
      placeHostedTooltip(box, anchor, innerWidth < 640 ? "bottom" : "right");
    };
    place();
    const stopTracking = observeOverlayPosition(place, button, price, box);
    document.fonts.addEventListener("loadingdone", place);
    return () => {
      stopTracking();
      document.fonts.removeEventListener("loadingdone", place);
    };
  }, [open, children]);

  return <div ref={root} className="price-breakdown"
    onPointerEnter={event => {
      if (event.pointerType !== "mouse") return;
      cancelPointerTimer();
      if (!open) pointerTimer.current = window.setTimeout(() => {
        if (trigger.current?.matches(":hover")) setMode(current => current ?? "peek");
      }, tooltipHoverDelayMs);
    }}
    onPointerLeave={event => {
      if (event.pointerType !== "mouse") return;
      cancelPointerTimer();
      if (mode !== "peek") return;
      // Keep the details reachable across the gap between the price and the panel.
      pointerTimer.current = window.setTimeout(() => {
        const active = document.activeElement;
        if (active?.matches(":focus-visible") && root.current?.contains(active)) return;
        setMode(current => current === "peek" ? null : current);
      }, 160);
    }}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget) && !event.currentTarget.matches(":hover")) {
        cancelPointerTimer();
        setMode(null);
      }
    }}
    onKeyDown={event => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      cancelPointerTimer();
      if (!open) return;
      event.preventDefault();
      if (panel.current?.contains(document.activeElement)) trigger.current?.focus({ preventScroll: true });
      setMode(null);
    }}>
    <button ref={trigger} className="price-breakdown-trigger" type="button" aria-label={breakdown.label}
      aria-describedby={`${id}-summary`} aria-expanded={open} aria-controls={open ? id : undefined} popoverTarget={id}
      onFocus={event => {
        if (!event.currentTarget.matches(":focus-visible")) return;
        cancelPointerTimer();
        setMode(current => current ?? "peek");
      }}
      onClick={event => {
        event.preventDefault();
        cancelPointerTimer();
        setMode(current => current === "pinned" ? null : "pinned");
      }}>
      <span ref={summary} id={`${id}-summary`} className="price-breakdown-summary">{children}</span>
    </button>
    {open && <HostedTooltipBubble ref={panel} id={id} className="price-breakdown-panel" popover="auto" role="group" detail
      aria-label={breakdown.label} onToggle={event => { if (event.newState === "closed") setMode(null); }}>
      <p className="hosted-tooltip-note">{breakdown.unit}</p>
      {breakdown.content}
    </HostedTooltipBubble>}
  </div>;
}

const components = ["input", "output", "cacheRead", "cacheWrite", "cacheWrite5m", "cacheWrite1h"] as const;

export function TokenTariff({ rates, nextCacheRead }: { rates: ModelRates; nextCacheRead?: string }) {
  const { locale, t } = useLocale();
  const published = components.flatMap(component => {
    const rate = modelRate(rates[component]);
    const next = component === "cacheRead" ? nextCacheRead : undefined;
    return rate === null && next === undefined ? [] : [{ component, rate, next }];
  });
  if (!published.length) return null;
  return <dl className="hosted-tooltip-rows price-breakdown-rates">{published.map(({ component, rate, next }) =>
    <div key={component} data-component={component}>
      <dt>{component === "cacheWrite5m" || component === "cacheWrite1h"
        ? `${t("modelCatalog.cacheWrite")} · ${t(`modelCatalog.${component}`)}` : t(`modelCatalog.${component}`)}</dt>
      <dd><strong>{formatModelPrice(rate, locale)}</strong>
        {next !== undefined && <small className="catalog-price-schedule">{t("modelCatalog.nextPrice", { price: formatModelPrice(next, locale) })}</small>}
      </dd>
    </div>
  )}</dl>;
}
