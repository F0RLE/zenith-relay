let shortDateTime: { locale: string; formatter: Intl.DateTimeFormat } | undefined;

export function formatShortDateTime(timestampMs: number, locale: string) {
  if (shortDateTime?.locale !== locale) {
    shortDateTime = { locale, formatter: new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }) };
  }
  return shortDateTime.formatter.format(timestampMs);
}
