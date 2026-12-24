import { useCallback, useEffect, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { customerNotices, markNoticesRead, ownerInboxNotices } from "@/api/notices";
import { ownerLoginHref } from "@/api/owner/ownerNavigation";
import { Bell } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { refreshAtPublication } from "../models/publicationTime";
import { InboxEntry } from "./InboxEntry";
import { inboxGroups } from "./noticeCopy";
import { NotificationPopover } from "./NotificationPopover";

type Feed = Awaited<ReturnType<typeof customerNotices>>;

export function CustomerInbox({ csrf, languageOpen }: { csrf: string; languageOpen: boolean }) {
  return <NotificationInbox languageOpen={languageOpen} load={customerNotices} markRead={ids => markNoticesRead(csrf, ids)} />;
}

export function OwnerInbox({ csrf, languageOpen }: { csrf: string; languageOpen: boolean }) {
  return <NotificationInbox owner languageOpen={languageOpen} load={ownerInboxNotices}
    markRead={ids => markNoticesRead(csrf, ids, true)} />;
}

export function NotificationInbox({ languageOpen, load, markRead, owner = false }: {
  languageOpen: boolean;
  load: typeof customerNotices;
  markRead: (ids: string[]) => Promise<void>;
  owner?: boolean;
}) {
  const { t, locale } = useLocale();
  const [feed, setFeed] = useState<Feed | "loading" | "error">("loading");
  const [open, setOpen] = useState(false);
  const [reading, setReading] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const active = useRef(false), marking = useRef(false);
  const pending = useRef<AbortController>(null);
  const close = useCallback(() => setOpen(false), []);
  const refresh = useCallback(() => {
    if (marking.current || !active.current) return;
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    setFeed(current => Array.isArray(current) ? current : "loading");
    void load(AbortSignal.any([request.signal, AbortSignal.timeout(12000)])).then(items => {
      if (!request.signal.aborted) setFeed(items);
    }, error => {
      if (request.signal.aborted) return;
      if (error instanceof ControlError && error.status === 401) location.replace(owner ? ownerLoginHref(location) : "/login");
      else setFeed("error");
    });
  }, [load, owner]);
  useEffect(() => {
    active.current = true;
    const visible = () => { if (!document.hidden) refresh(); };
    refresh();
    window.addEventListener("focus", visible);
    document.addEventListener("visibilitychange", visible);
    // The owner inbox read does not extend idle authority.
    const timer = owner ? window.setInterval(visible, 30_000) : undefined;
    return () => {
      active.current = false; pending.current?.abort();
      window.clearInterval(timer);
      window.removeEventListener("focus", visible);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [refresh, owner]);
  useEffect(() => { if (languageOpen) close(); }, [languageOpen, close]);
  useEffect(() => {
    if (!open || !Array.isArray(feed)) return;
    return refreshAtPublication(feed.flatMap(({ modelChange: change }) =>
      change?.action === "price" && change.applied === false ? [change.effective_at_s] : []), refresh);
  }, [feed, open, refresh]);

  const groups = Array.isArray(feed) ? inboxGroups(feed) : [];
  const unread = groups.flatMap(group => group.filter(n => !n.read).map(n => n.id));
  const count = groups.filter(group => group.some(n => !n.read)).length;
  async function mark() {
    if (unread.length === 0 || marking.current) return;
    marking.current = true; setReading(true);
    let reload = true;
    try {
      await markRead(unread);
    } catch (error) {
      if (active.current && error instanceof ControlError && error.status === 401) {
        setFeed("loading"); location.replace(owner ? ownerLoginHref(location) : "/login");
        reload = false;
      } else if (!(error instanceof ControlError && error.status === 404)) {
        if (active.current) setFeed("error");
        reload = false;
      }
    } finally {
      marking.current = false;
      if (active.current) {
        setReading(false);
        if (reload) refresh();
      }
    }
  }
  const label = !Array.isArray(feed) ? t("shell.notifications") : unread.length > 0
    ? t("notifications.bellCount", { count: count.toLocaleString(locale) }) : t("shell.notificationsNoNewNotifications");
  return <>
    <button ref={anchor} type="button" className="icon-button notification-button"
      data-unread={unread.length > 0} aria-label={label} aria-haspopup="dialog" aria-expanded={open}
      aria-controls={open ? "notifications-panel" : undefined}
      onClick={() => { if (open) close(); else { setOpen(true); refresh(); } }}>
      <Bell aria-hidden="true" />
    </button>
    {open && !languageOpen && <NotificationPopover anchor={anchor} unread={count} onRead={() => void mark()} reading={reading} onClose={close}>
      {feed === "loading" ? <WorkspacePending as="p" className="notification-feed-state" />
        : feed === "error" ? <FailureNotice className="notification-feed-state" message={t("notifications.loadFailed")}>
          <button type="button" className="text-button" onClick={() => { anchor.current?.focus({ preventScroll: true }); refresh(); }}>{t("common.retry")}</button></FailureNotice>
          : feed.length === 0 ? null
            : <ul className="notification-feed">{groups.map(group =>
              <InboxEntry key={group[0]!.id} group={group} close={close} owner={owner} />)}</ul>}
    </NotificationPopover>}
  </>;
}
