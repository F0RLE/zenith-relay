import { useMemo } from "react";
import type { OwnerNotice } from "@/api/notices";
import { ArrowUpRight, Bell, CalendarClock, CircleX, Copy, Eye, FileText, Pencil, Search, Trash, Users } from "@/components/Icons";
import { ResourceMenu, type ResourceAction } from "@/components/ResourceMenu";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { noticeCopy } from "@/features/notifications/noticeCopy";
import { noticeMarks } from "@/features/notifications/noticeMarkup";
import { useLocale } from "@/i18n/LocaleProvider";

const filters = ["all", "drafts", "sent", "system"] as const;
export type NoticeFilter = typeof filters[number];
export type NoticeAction = "preview" | "save" | "publish" | "discard" | "duplicate" | "amend" | "retract" | "cancel" | "reschedule";

function excerpt(message: string) {
  let text = "", start = 0;
  for (const mark of noticeMarks(message)) {
    text += message.slice(start, mark.start) + mark.text;
    start = mark.end;
  }
  return text + message.slice(start);
}

export function NoticeList({ rows, canPublish, active, filter, setFilter, search, setSearch, begin }: {
  rows: OwnerNotice[]; canPublish: boolean; active: boolean;
  filter: NoticeFilter; setFilter: (value: NoticeFilter) => void;
  search: string; setSearch: (value: string) => void;
  begin: (action: NoticeAction, item: OwnerNotice) => void;
}) {
  const { t, locale } = useLocale();
  const date = new Intl.DateTimeFormat(locale, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  const items = useMemo(() => rows.map(notice => {
    const { title, message } = noticeCopy(notice, t, locale);
    const category = notice.publishedAt === null ? "drafts" : notice.suspendedModel || notice.modelChange ? "system" : "sent";
    const summary = category === "system" ? message : excerpt(message);
    return { notice, category, title, summary, match: `${title} ${summary}`.toLocaleLowerCase(locale) };
  }), [rows, locale, t]);
  const query = search.trim().toLocaleLowerCase(locale);
  const matches = items.filter(item => item.match.includes(query));
  const visible = matches.filter(item => filter === "all" || item.category === filter);
  return <>
    <div className="owner-notice-toolbar">
      <div className="relay-tabs" role="group" aria-label={t("shell.notifications")}>
        {filters.map(id => <button type="button" key={id} className={filter === id ? "active" : ""}
          aria-pressed={filter === id} onClick={() => setFilter(id)}>
          {t(`ownerNotices.${id}`)}<span aria-hidden="true">{(id === "all" ? matches : matches.filter(x => x.category === id)).length}</span>
        </button>)}
      </div>
      <label className="owner-notice-search"><Search />
        <input type="search" value={search} placeholder={t("common.search")} aria-label={t("common.search")}
          onChange={event => setSearch(event.currentTarget.value)} />
      </label>
    </div>
    {!visible.length ? <WorkspaceEmpty icon={query ? Search : Bell} title={t(query ? "ownerNotices.noMatches" : "notifications.empty")} />
      : <ul className="owner-notice-list owner-notices-surface" aria-label={t("shell.notifications")} inert={!active || undefined}>
        {visible.map(({ notice, category, title, summary }) => {
          const draft = category === "drafts", system = category === "system";
          const applied = notice.modelChange?.action === "price" && notice.modelChange.applied;
          const dateMs = notice.modelChange && (notice.pendingPlan || applied)
            ? notice.modelChange.effective_at_s * 1000 : notice.editedAt ?? notice.publishedAt ?? notice.draftAt;
          const Icon = draft ? FileText : system ? CalendarClock : Bell;
          const actions: ResourceAction[] = [
            { label: t("ownerNotices.preview"), icon: <Eye />, run: () => begin("preview", notice), dialog: true },
          ];
          if (!system) {
            actions.push({ label: t("common.edit"), icon: <Pencil />, run: () => begin(draft ? "save" : "amend", notice) },
              { label: t("ownerNotices.duplicate"), icon: <Copy />, run: () => begin("duplicate", notice) });
            if (draft && canPublish) actions.push({
              label: t("ownerNotices.send"), icon: <ArrowUpRight />, run: () => begin("publish", notice), dialog: true,
            });
            actions.push({ label: t("ownerNotices.delete"), icon: <Trash />, danger: true,
              run: () => begin(draft ? "discard" : "retract", notice), dialog: true });
          } else if (notice.pendingPlan) {
            if (canPublish && notice.modelChange?.action === "price") actions.push({ label: t("ownerNotices.reschedule"),
              icon: <Pencil />, run: () => begin("reschedule", notice) });
            actions.push({ label: t("ownerNotices.cancelPlan"), icon: <CircleX />, danger: true,
              run: () => begin("cancel", notice), dialog: true });
          }
          return <li key={notice.id}><article className="owner-notice-row" data-category={category}
            data-pending={notice.pendingPlan ? "" : undefined} aria-label={title}>
            <button type="button" className="owner-notice-open" id={`notice-${notice.id}`} aria-haspopup="dialog"
              onClick={() => begin("preview", notice)}>
              <Icon />
              <span className="owner-notice-copy"><b dir="auto">{title}</b><span dir="auto">{summary}</span></span>
              <span className="owner-notice-meta">
                <span className="owner-notice-state">{t(draft ? "ownerNotices.draft" : system
                  ? notice.pendingPlan ? "ownerNotices.planned" : applied ? "ownerNotices.applied" : "ownerNotices.automatic"
                  : notice.editedAt ? "notifications.edited" : "ownerNotices.delivered")}</span>
                {dateMs && <time dateTime={new Date(dateMs).toISOString()}>{date.format(dateMs)}</time>}
              </span>
              {notice.recipients !== null && <span className="owner-notice-reach"
                data-relay-tooltip={t("ownerNotices.publishedTo", { count: notice.recipients })}>
                <Users /><span aria-hidden="true">{notice.recipients}</span>
                <span className="sr-only">{t("ownerNotices.publishedTo", { count: notice.recipients })}</span>
              </span>}
            </button>
            {actions.length > 1 ? <ResourceMenu name={title} actions={actions} />
              : <span className="owner-notice-spacer" aria-hidden="true" />}
          </article></li>;
        })}
      </ul>}
  </>;
}
