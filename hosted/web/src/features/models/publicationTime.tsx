import { useLocale } from "@/i18n/LocaleProvider";
import { catalogPollMs } from "@/api/control";
import type { Locale } from "@/i18n/catalog";
import { formatUtc } from "@/i18n/values";
import type { CustomerModel } from "./model";

export function publicationDateTime(seconds: number, locale: Locale) {
  return formatUtc(new Intl.DateTimeFormat(locale, {
    dateStyle: "medium", timeStyle: seconds % 60 === 0 ? "short" : "medium", timeZone: "UTC", hourCycle: "h23",
  }).format(seconds * 1000), locale);
}

export function PublicationTime({ seconds }: { seconds: number }) {
  const { locale } = useLocale();
  return <time dateTime={new Date(seconds * 1000).toISOString()}>{publicationDateTime(seconds, locale)}</time>;
}

export function localPublicationTime(seconds: number, locale: Locale) {
  return new Intl.DateTimeFormat(locale, {
    dateStyle: "medium", timeStyle: "short", hourCycle: "h23",
  }).format(seconds * 1000);
}

// Treat the timestamp as a reason to re-read, never as confirmation of a price.
export function refreshAtPublication(times: number[], refresh: () => void) {
  if (!times.length) return;
  const remaining = Math.min(...times) * 1000 - Date.now();
  const timer = window.setTimeout(() => {
    if (!document.hidden) refresh();
  }, remaining <= 0 ? 5000 : Math.min(remaining + 250, catalogPollMs));
  return () => window.clearTimeout(timer);
}

export function ModelPricePublication({ model }: { model: CustomerModel }) {
  const { locale, t } = useLocale();
  const { scheduledChange: change, pricePublication: publication } = model;
  const stamp = change?.effective_at_s ?? publication?.effective_at_s;
  if (stamp === undefined || change?.action === "price") return null;
  const time = localPublicationTime(stamp, locale);
  return <time className="catalog-price-schedule" dateTime={new Date(stamp * 1000).toISOString()}>
    {change ? t("modelCatalog.removalAt", { time })
      : publication && t("modelCatalog.effectivePrice", { revision: publication.revision, time })}
  </time>;
}
