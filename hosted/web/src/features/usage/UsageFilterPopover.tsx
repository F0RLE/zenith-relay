import type { ReactNode } from "react";
import { RotateCcw, SlidersHorizontal } from "../../components/Icons";
import { placeEndAlignedPanel } from "../../components/placeEndAlignedPanel";
import { useAnchoredPopover } from "../../components/useAnchoredPopover";
import { useLocale } from "../../i18n/LocaleProvider";

function placeFilters(panel: HTMLDivElement, anchor: DOMRect) {
  placeEndAlignedPanel(panel, anchor, { edge: 12, gap: 8, clampBottom: true });
  panel.dataset.positioned = "true";
}

export function UsageFilterPopover({ count, onReset, children }: {
  count: number; onReset: (() => void) | undefined; children: ReactNode;
}) {
  const { t, locale } = useLocale();
  const { triggerProps, panelProps } = useAnchoredPopover(placeFilters, '[role="combobox"]:not(:disabled)');

  return <>
    <button {...triggerProps} type="button" className="button quiet-button usage-filter-trigger"
      aria-label={t("usage.additionalFilters")}
      data-active={count > 0 || undefined}
      aria-description={count ? t("usage.activeExtraFilters", { count: count.toLocaleString(locale) }) : undefined}>
      <SlidersHorizontal aria-hidden="true" />
      <span>{t("usage.filters")}</span>
      <span className="usage-filter-count" aria-hidden="true">{count > 0 && count.toLocaleString(locale)}</span>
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
