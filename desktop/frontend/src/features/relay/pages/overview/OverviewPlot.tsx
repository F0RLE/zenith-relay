import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, PointerEvent, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { hasTooltipKeyboardFocus } from "../../components/ui/focus";
import type { WindowBucket } from "./overviewAnalyticsModel";

function placeTooltip(plot: HTMLElement | null, tooltip: HTMLElement | null) {
  if (!plot || !tooltip) return;
  const rect = plot.getBoundingClientRect();
  const content = plot.closest(".relay-content")?.getBoundingClientRect();
  const above = rect.top - Math.max(0, content?.top ?? 0);
  const below = Math.min(window.innerHeight, content?.bottom ?? window.innerHeight) - rect.bottom;
  tooltip.toggleAttribute("data-below", above < tooltip.offsetHeight + 8 && below > above);
}

export function OverviewPlot({ label, windows, lastMeasured, className, pointsClassName, children, marks, hint, emptyLabel }: {
  label: string;
  windows: WindowBucket[];
  lastMeasured: number;
  className: string;
  pointsClassName: string;
  children: ReactNode;
  marks: (index: number) => ReactNode;
  hint: (index: number, window: WindowBucket) => ReactNode;
  emptyLabel?: string | undefined;
}) {
  const { t } = useTranslation();
  const id = useId();
  const plot = useRef<HTMLDivElement>(null);
  const tooltip = useRef<HTMLDivElement>(null);
  const [index, setIndex] = useState<number | null>(null);
  const interactive = lastMeasured >= 0;
  const active = interactive && index !== null && index < windows.length ? index : null;
  const visible = active !== null;

  useLayoutEffect(() => {
    placeTooltip(plot.current, tooltip.current);
  });
  useEffect(() => {
    if (!visible) return;
    const reposition = () => placeTooltip(plot.current, tooltip.current);
    const onScroll = () => {
      if (hasTooltipKeyboardFocus(plot.current)) reposition();
      else setIndex(null);
    };
    const onOutsidePress = (event: globalThis.PointerEvent) => {
      if (!(event.target instanceof Node) || !plot.current?.contains(event.target)) setIndex(null);
    };
    const onEscape = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") setIndex(null);
    };
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", reposition);
    document.addEventListener("pointerdown", onOutsidePress, true);
    document.addEventListener("keydown", onEscape);
    return () => {
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", reposition);
      document.removeEventListener("pointerdown", onOutsidePress, true);
      document.removeEventListener("keydown", onEscape);
    };
  }, [visible]);

  const clampIndex = (next: number) => Math.max(0, Math.min(windows.length - 1, next));
  function selectAt(event: PointerEvent<HTMLDivElement>) {
    const { left, width } = event.currentTarget.getBoundingClientRect();
    if (width > 0) setIndex(clampIndex(Math.floor((event.clientX - left) / width * windows.length)));
  }
  function selectWithKeys(event: KeyboardEvent<HTMLDivElement>) {
    const current = active ?? lastMeasured;
    switch (event.key) {
      case "Home": setIndex(0); break;
      case "End": setIndex(windows.length - 1); break;
      case "ArrowLeft": setIndex(clampIndex(current - 1)); break;
      case "ArrowRight": setIndex(clampIndex(current + 1)); break;
      default: return;
    }
    event.preventDefault();
  }

  return <div ref={plot} className={className} data-interactive={interactive || undefined}
    role={interactive ? "group" : undefined} aria-label={interactive ? label : undefined} tabIndex={interactive ? 0 : undefined}
    aria-describedby={interactive ? `${id}-keys${visible ? ` ${id}-hint` : ""}` : undefined}
    onPointerMove={interactive ? selectAt : undefined} onPointerDown={interactive ? selectAt : undefined}
    onPointerLeave={(event) => { if (event.pointerType !== "touch") setIndex(null); }}
    onPointerCancel={() => setIndex(null)}
    onFocus={(event) => { if (interactive && event.currentTarget.matches(":focus-visible")) setIndex(current => current ?? lastMeasured); }}
    onBlur={() => setIndex(null)} onKeyDown={interactive ? selectWithKeys : undefined}>
    {children}
    <ol className={pointsClassName} aria-hidden="true" style={{ gridTemplateColumns: `repeat(${windows.length}, minmax(0, 1fr))` }}>
      {windows.map((window, slot) => <li key={window.startMs} data-active={slot === active || undefined}>{marks(slot)}</li>)}
    </ol>
    {active !== null && <div ref={tooltip} className="overview-interval-tooltip" id={`${id}-hint`} role="tooltip"
      aria-live="polite" aria-atomic="true" style={{ "--overview-interval-x": `${(active + 0.5) / windows.length * 100}cqi` } as CSSProperties}>
      {hint(active, windows[active]!)}
    </div>}
    {interactive && <span id={`${id}-keys`} className="sr-only">{t("overview.chartKeys")}</span>}
    {emptyLabel && <span className="overview-chart-empty">{emptyLabel}</span>}
  </div>;
}
