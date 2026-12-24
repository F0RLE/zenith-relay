import { ChevronLeft, ChevronRight } from "./Icons";
import { OptionMenu } from "./OptionMenu";
import { useLocale } from "../i18n/LocaleProvider";
import "./pagination.css";

export function Pagination({ label, count, page, size, onPage, sizePicker, cursor, busy = false }: {
  label: string; count: number; page: number; size: number; onPage: (page: number) => void;
  sizePicker?: { sizes: readonly number[]; onChange: (size: number) => void };
  cursor?: { more: boolean; blocked: boolean };
  busy?: boolean;
}) {
  const { t, locale } = useLocale();
  const pages = Math.max(1, Math.ceil(count / size));
  const current = cursor ? page : Math.max(1, Math.min(page, pages));
  const showControls = sizePicker ? count > 0 || current > 1 || !!cursor?.blocked : pages > 1 || !!cursor?.more;
  const start = ((current - 1) * size + 1).toLocaleString(locale);
  const end = Math.min(current * size, count).toLocaleString(locale);
  const range = cursor ? (cursor.blocked || current > pages || !count ? "—" : `${start}–${end}`)
    : count ? t("pagination.range", { start, end, count: count.toLocaleString(locale) }) : t("pagination.empty");
  function step(next: number) {
    const blocked = busy || !!cursor?.blocked || next < 1 || (next > pages && !cursor?.more);
    return { ...(cursor || busy ? { "aria-disabled": blocked } : { disabled: blocked }), onClick: () => { if (!blocked) onPage(next); } };
  }
  return <nav className="pagination" aria-label={label} aria-busy={busy || undefined} data-size-picker={sizePicker ? "" : undefined}>
    <span role="status">{range}</span>
    {showControls && <div>
      {sizePicker && <label><span>{t("pagination.rows")}</span><OptionMenu label={t("pagination.rows")} value={String(size)} onChange={value => { if (!busy) sizePicker.onChange(Number(value)); }} options={sizePicker.sizes.map(value => ({ value: String(value), label: value.toLocaleString(locale) }))} /></label>}
      <button type="button" className="icon-button" aria-label={t("pagination.previousPage")} {...step(current - 1)}><ChevronLeft aria-hidden="true" /></button>
      <span>{current.toLocaleString(locale)}{!cursor && ` / ${pages.toLocaleString(locale)}`}</span>
      <button type="button" className="icon-button" aria-label={t("pagination.nextPage")} {...step(current + 1)}><ChevronRight aria-hidden="true" /></button>
    </div>}
  </nav>;
}
