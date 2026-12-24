import type { Notice, PublishedNotice } from "@/api/notices";
import { ArrowDown, ArrowRight, ArrowUpRight, ArrowUpDown, Bell, CircleAlert, CirclePause, CircleX, Clock3, Users } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { PriceChangeSummary } from "../models/PriceChangeSummary";
import { NoticeBody } from "./NoticeBody";
import { noticeCopy } from "./noticeCopy";

type InboxActions = { close: () => void; owner: boolean };

export function EntryContent({ notice, close, owner }: Partial<InboxActions> & {
  notice: Notice & { publishedAt?: number | null; read?: boolean };
}) {
  const { locale, t } = useLocale();
  const { title, message, price } = noticeCopy(notice, t, locale);
  const Icon = price ? price.trend === "up" ? ArrowUpRight : price.trend === "down" ? ArrowDown : ArrowUpDown
    : notice.suspendedModel ? CirclePause : notice.supplierCost ? CircleAlert : notice.referralEvent ? Users
      : notice.modelChange?.action === "cancel" ? CircleX : notice.modelChange ? Clock3 : Bell;
  return <article className="notification-entry-content" data-unread={notice.read === false}>
    <h3 dir="auto"><Icon className="notification-event-icon" data-trend={price?.trend} />{title}</h3>
    {notice.read === false && <span className="sr-only">{t("notifications.unread")}</span>}
    {price ? <>
      <code className="notification-model">{price.model}</code>
      <PriceChangeSummary change={price} />
      {close ? <a className="notice-link" href={`/app/models?${new URLSearchParams({ model: price.model })}`} onClick={close}>
        {t("priceChange.openModel")}<ArrowRight /></a>
        : <span className="notice-link">{t("priceChange.openModel")}<ArrowRight /></span>}
    </> : <>
      <NoticeBody message={message} plain={!!(notice.suspendedModel || notice.modelChange || notice.supplierCost)} interactive={!!close} />
      {owner && notice.supplierCost && <a className="notice-link" href="/admin/pools?tab=models" onClick={close}>{t("pool.modelRules")}</a>}
      {notice.referralEvent && <a className="notice-link"
        href={owner ? "/admin/referrals" : "/app/profile#referrals"} onClick={close}>
        {t("referral.noticeOpen")}</a>}
      {notice.publishedAt && <time dateTime={new Date(notice.publishedAt).toISOString()}>
        {new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(notice.publishedAt)}
        {notice.editedAt && <> · {t("notifications.edited")}</>}
      </time>}
    </>}
  </article>;
}

export function InboxEntry({ group, ...actions }: InboxActions & { group: PublishedNotice[] }) {
  const { t, locale } = useLocale();
  return <li className="notification-entry">
    {group.length === 1 ? <EntryContent notice={group[0]!} {...actions} />
      : <details className="notification-batch">
        <summary data-unread={group.some(n => !n.read)}>
          {t("priceChange.batch", { count: group.length.toLocaleString(locale) })}
        </summary>
        {group.map(n => <EntryContent key={n.id} notice={n} {...actions} />)}
      </details>}
  </li>;
}
