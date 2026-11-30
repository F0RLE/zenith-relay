import { useCallback, useEffect, useRef, useState } from "react";
import { NotificationInbox } from "../features/notifications/CustomerInbox";
import { useLocale } from "../i18n/LocaleProvider";
import { previewNoticeCopy } from "../i18n/previewNoticeCopy";

export function PreviewNotice({ languageOpen }: { languageOpen: boolean }) {
  const { locale } = useLocale();
  const [publishedAt, setPublishedAt] = useState<number | null>(null);
  const read = useRef(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setPublishedAt(Date.now()), 1800);
    return () => window.clearTimeout(timer);
  }, []);
  const load = useCallback(async () => publishedAt === null ? [] : [{
    id: "demo-claude-price-drop", ...previewNoticeCopy[locale], publishedAt, read: read.current,
  }], [locale, publishedAt]);
  return <NotificationInbox languageOpen={languageOpen} load={load} markRead={async () => { read.current = true; }} />;
}
