import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import { useLocale } from "../i18n/LocaleProvider";
import { defaultSiteName, type InstallationBrand } from "../installation";
import { RelayMark } from "./RelayMark";
import "./site-brand.css";

const [defaultWordmark, defaultSuffix] = defaultSiteName.split(" ");
const BrandContext = createContext<InstallationBrand & { onLogoError?: (url: string) => void }>({
  displayName: defaultSiteName,
});

export function SiteBrandProvider({ brand, children }: { brand: InstallationBrand; children: ReactNode }) {
  const [failedUrl, setFailedUrl] = useState<string>();
  const logoUrl = brand.logoUrl === failedUrl ? undefined : brand.logoUrl;
  useEffect(() => {
    if (!logoUrl) return;
    const icon = document.querySelector<HTMLLinkElement>("#site-icon");
    const stockHref = icon?.getAttribute("href");
    if (!icon || !stockHref) return;
    icon.type = "image/png";
    icon.setAttribute("href", logoUrl);
    return () => {
      icon.type = "image/svg+xml";
      icon.setAttribute("href", stockHref);
    };
  }, [logoUrl]);
  return <BrandContext.Provider value={{ displayName: brand.displayName, ...(logoUrl && { logoUrl }), onLogoError: setFailedUrl }}>
    {children}
  </BrandContext.Provider>;
}

export function useSiteBrand() {
  return useContext(BrandContext);
}

export function useSiteTitle(label?: string) {
  const { displayName } = useSiteBrand();
  useEffect(() => {
    document.title = label ? `${label} · ${displayName}` : displayName;
  }, [displayName, label]);
}

export function SiteMark({ className }: { className: string }) {
  const { logoUrl, onLogoError } = useSiteBrand();
  return logoUrl
    ? <img className={`${className} site-mark-image`} src={logoUrl} alt="" onError={() => onLogoError?.(logoUrl)} />
    : <RelayMark className={className} />;
}

export function SiteWordmark({ className, fullSize }: { className?: string | undefined; fullSize?: boolean }) {
  const { displayName } = useSiteBrand();
  return <strong className={className} dir="auto">
    {!fullSize && displayName === defaultSiteName ? <span className="site-wordmark">
      <span>{defaultWordmark}</span>{" "}<span className="site-wordmark-suffix">{defaultSuffix}</span>
    </span> : displayName}
  </strong>;
}

export function SiteHomeLink({ className, markClass, nameClass, showTooltip, fullSizeName = false }: {
  className: string; markClass: string; nameClass?: string; showTooltip?: boolean; fullSizeName?: boolean;
}) {
  const { displayName } = useSiteBrand();
  const { t } = useLocale();
  const label = t("landing.home", { name: displayName });
  return <a href="/" className={className} aria-label={label} data-relay-tooltip={showTooltip ? label : undefined}>
    <SiteMark className={markClass} />
    <SiteWordmark className={nameClass} fullSize={fullSizeName} />
  </a>;
}
