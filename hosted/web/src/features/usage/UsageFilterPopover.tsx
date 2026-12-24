import type { ReactNode } from "react";
import { RotateCcw, SlidersHorizontal } from "@/components/Icons";
import { placeAnchoredPanel } from "@/components/placeAnchoredPanel";
import { useAnchoredPopover } from "@/components/useAnchoredPopover";
import { useLocale } from "@/i18n/LocaleProvider";
import "./usage-filters.css";

function placeFilters(panel: HTMLDivElement, anchor: DOMRect) {
  placeAnchoredPanel(panel, anchor, { edge: 12, gap: 8, clampBottom: true });
  panel.dataset.positioned = "true";
}

export function UsageFilterPopover({ count, onReset, children }: {
  count: number; onReset: (() => void) | undefined; children: ReactNode;
}) {
  const { t, locale } = useLocale();
  const { triggerProps, panelProps } = useAnchoredPopover(placeFilters, '[role="combobox"]:not(:disabled)');
  const activeCount = count > 0 ? count.toLocaleString(locale) : undefined;
  const description = activeCount ? t("usage.activeExtraFilters", { count: activeCount }) : undefined;

  return <>
    <button {...triggerProps} type="button" className="icon-button usage-filter-trigger"
      aria-label={t("usage.additionalFilters")}
      data-relay-tooltip={!triggerProps["aria-expanded"] ? description ?? t("usage.filters") : undefined}
      data-active={count > 0 || undefined} aria-description={description}>
      <SlidersHorizontal aria-hidden="true" />
      {activeCount && <span className="usage-filter-count" aria-hidden="true">{activeCount}</span>}
    </button>
    <div {...panelProps} className="usage-extra-filters" role="group" aria-label={t("usage.additionalFilters")}>
      {children}
      {onReset && <button type="button" className="text-button usage-filter-reset" onClick={() => {
        panelProps.ref.current?.hidePopover();
        onReset();
        triggerProps.ref.current?.focus({ preventScroll: true });
      }}><RotateCcw aria-hidden="true" />{t("usage.resetFilters")}</button>}
    </div>
  </>;
}
