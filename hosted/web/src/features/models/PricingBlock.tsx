import { useSyncExternalStore, type ReactNode } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import "./pricing-block.css";

const compactPrices = () => matchMedia("(max-width: 700px), (max-height: 900px)");
const pageSize = () => compactPrices().matches ? 4 : 10;

function subscribeSize(notify: () => void) {
  const media = compactPrices();
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

export function usePricingPageSize() {
  return useSyncExternalStore(subscribeSize, pageSize);
}

export function PricingBlock({ children }: { children: (heading: string) => ReactNode }) {
  const { t } = useLocale();
  const heading = "pricing-title";
  return <section className="pricing-section landing-stop" id="pricing" tabIndex={-1} aria-labelledby={heading}>
    <div className="pricing-block">
      <h2 className="pricing-title" id={heading}>{t("landing.pricing")}</h2>
      <div className="pricing-sheet">{children(heading)}</div>
    </div>
  </section>;
}
