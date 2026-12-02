import { useLocale } from "../../i18n/LocaleProvider";
import type { Locale } from "../../i18n/catalog";
import type { CustomerModel } from "./model";

export function publicationDateTime(seconds: number, locale: Locale) {
  return `${new Intl.DateTimeFormat(locale, {
    dateStyle: "medium", timeStyle: seconds % 60 === 0 ? "short" : "medium", timeZone: "UTC", hourCycle: "h23",
  }).format(seconds * 1000)} UTC`;
}

export function PublicationTime({ seconds }: { seconds: number }) {
  const { locale } = useLocale();
  return <time dateTime={new Date(seconds * 1000).toISOString()}>{publicationDateTime(seconds, locale)}</time>;
}

export function ModelPricePublication({ model }: { model: CustomerModel }) {
  const { locale, t } = useLocale();
  const { scheduledChange: change, pricePublication: publication } = model;
  const stamp = change?.effective_at_s ?? publication?.effective_at_s;
  if (stamp === undefined) return null;
  const time = publicationDateTime(stamp, locale);
  return <time className="catalog-price-schedule" dateTime={new Date(stamp * 1000).toISOString()}>
    {change ? t(change.action === "price" ? "modelCatalog.priceAt" : "modelCatalog.removalAt", { time })
      : publication && t("modelCatalog.effectivePrice", { revision: publication.revision, time })}
  </time>;
}
