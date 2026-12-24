import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { observeOverlayPosition } from "@shared/ui/observeOverlayPosition";
import { priceComponents } from "@shared/pricing/pricing";
import { HostedTooltipBubble, openHostedTooltip, placeHostedTooltip, tooltipHoverDelayMs } from "@/components/HostedTooltipBubble";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatModelPrice, modelRate, type ModelPriceUnit, type ModelRates } from "./model";
import { rateComponentLabel } from "./priceLabels";

export type Breakdown = { label: string; description?: string; content: ReactNode };

function priceTextBounds(summary: HTMLElement) {
  // Measure the text without the empty space in its grid columns.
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

function modelHintPlacement(button: HTMLButtonElement, name: DOMRect, panel: HTMLElement) {
  if (innerWidth < 640) return "top";
  const row = button.closest("tr");
  const copy = row?.querySelector(".customer-price-model-id .copy-icon-button");
  const firstPrice = row?.querySelector<HTMLElement>(".price-official, .price-retail");
  const limit = copy?.getBoundingClientRect().left ?? (firstPrice ? priceTextBounds(firstPrice).left : Infinity);
  return name.right + panel.offsetWidth + 16 <= limit ? "right" : "top";
}

export function PriceBreakdown({ breakdown, children, anchor = "price" }: {
  breakdown: Breakdown; children: ReactNode; anchor?: "price" | "model";
}) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const summary = useRef<HTMLSpanElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const pointerTimer = useRef<number | undefined>(undefined);
  const [mode, setMode] = useState<"peek" | "pinned" | null>(null);
  const open = mode !== null;
  const style = anchor === "model" ? "price-model-hint" : "price-breakdown";
  const cancelPointerTimer = () => window.clearTimeout(pointerTimer.current);
  useEffect(() => () => window.clearTimeout(pointerTimer.current), []);

  useLayoutEffect(() => {
    const button = trigger.current, price = summary.current, box = panel.current;
    if (!open || !button || !price || !box) return;
    openHostedTooltip(box);
    const scrollPane = button.closest(".relay-content");
    const place = () => {
      const rect = priceTextBounds(price.querySelector<HTMLElement>(".price-pair") ?? price);
      const bounds = scrollPane?.getBoundingClientRect();
      if (!rect.width || rect.bottom <= Math.max(0, bounds?.top ?? 0)
        || rect.top >= Math.min(innerHeight, bounds?.bottom ?? innerHeight)) {
        setMode(null);
        return;
      }
      const placement = anchor === "model" ? modelHintPlacement(button, rect, box) : innerWidth < 640 ? "bottom" : "right";
      placeHostedTooltip(box, rect, placement);
    };
    place();
    const stopTracking = observeOverlayPosition(place, button, price, box);
    document.fonts.addEventListener("loadingdone", place);
    return () => {
      stopTracking();
      document.fonts.removeEventListener("loadingdone", place);
    };
  }, [open, children, anchor]);

  return <div ref={root} className={style}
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
    <button ref={trigger} className={`${style}-trigger`} type="button" aria-label={breakdown.label}
      aria-describedby={anchor === "price" ? `${id}-summary` : undefined} aria-description={breakdown.description}
      aria-expanded={open} aria-controls={open ? id : undefined} popoverTarget={id}
      onFocus={event => {
        if (!event.currentTarget.matches(":focus-visible")) return;
        cancelPointerTimer();
        // Tab can arrive before native scrolling finishes, especially after a
        // catalog retry. Place the panel only once its anchor is in view.
        event.currentTarget.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
        setMode(current => current ?? "peek");
      }}
      onClick={event => {
        event.preventDefault();
        cancelPointerTimer();
        setMode(current => current === "pinned" ? null : "pinned");
      }}>
      <span ref={summary} id={`${id}-summary`} className="price-breakdown-summary">{children}</span>
    </button>
    {open && <HostedTooltipBubble ref={panel} id={id} className={`${style}-panel`} popover="auto" role="group" detail
      aria-label={breakdown.label} onToggle={event => { if (event.newState === "closed") setMode(null); }}>
      {breakdown.content}
    </HostedTooltipBubble>}
  </div>;
}

export function TokenTariff({ rates, unit = "million" }: { rates: ModelRates; unit?: ModelPriceUnit }) {
  const { locale, t } = useLocale();
  const published = priceComponents.flatMap(component => {
    const rate = modelRate(rates[component]);
    return rate === null ? [] : [{ component, rate }];
  });
  if (!published.length) return null;
  return <dl className="hosted-tooltip-rows price-breakdown-rates">{published.map(({ component, rate }) =>
    <div key={component} data-component={component}>
      <dt>{rateComponentLabel(component, t)}</dt>
      <dd><strong>{formatModelPrice(rate, locale, 0, unit)}</strong></dd>
    </div>
  )}</dl>;
}
