import { useCallback, useId, useLayoutEffect, useRef, useState } from "react";
import { noticeMessageLimit, noticeTitleLimit } from "@/api/notices";
import { useLocale } from "@/i18n/LocaleProvider";
import { EntryContent } from "@/features/notifications/InboxEntry";
import { noticeDestinations, noticeMarks } from "@/features/notifications/noticeMarkup";
import { NoticeFormatMenu } from "./NoticeFormatMenu";

type Selection = { start: number; end: number; text: string };
type LinkEdit = Selection & { href: string; existing: boolean };
type Menu = { x: number; y: number; origin: HTMLElement; range: Selection };
type FormatProblem = "formatSelection" | "messageLimit" | "oneLink" | "copyShortcut";

function selection(input: HTMLTextAreaElement): Selection {
  const { selectionStart: start, selectionEnd: end } = input;
  return { start, end, text: input.value.slice(start, end) };
}

function trimmed(range: Selection): Selection {
  const text = range.text.trim();
  const start = text ? range.start + range.text.indexOf(text) : range.end;
  return { start, end: start + text.length, text };
}

const shortcut = (key: string) => /Macintosh/i.test(navigator.userAgent) ? `⌘${key}` : `Ctrl+${key}`;

export function NoticeFields({ title, message, disabled, onChange }: {
  title: string; message: string; disabled?: boolean; onChange: (fields: { title: string; message: string }) => void;
}) {
  const { t } = useLocale();
  const id = useId();
  const input = useRef<HTMLTextAreaElement>(null);
  const caret = useRef<{ start: number; end: number } | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [preview, setPreview] = useState(false);
  const [link, setLink] = useState<LinkEdit | null>(null);
  const [problem, setProblem] = useState<FormatProblem>();
  const closeMenu = useCallback(() => setMenu(null), []);

  useLayoutEffect(() => {
    if (!caret.current || !input.current) return;
    input.current.focus({ preventScroll: true });
    input.current.setSelectionRange(caret.current.start, caret.current.end);
    caret.current = null;
  });

  function focusMessage(range?: Selection) {
    input.current?.focus({ preventScroll: true });
    if (range) input.current?.setSelectionRange(range.start, range.end);
  }

  function openMenu(origin: HTMLElement, x: number, y: number) {
    if (disabled || !input.current) return;
    setMenu({ x, y, origin, range: selection(input.current) });
  }

  function replace({ start, end }: Selection, text: string, from = text.length, to = from, kind?: "bold" | "link") {
    const next = message.slice(0, start) + text + message.slice(end);
    if (next.length > noticeMessageLimit) { setProblem("messageLimit"); return; }
    if (kind && !noticeMarks(next).some(mark => mark.kind === kind && mark.start === start && mark.end === start + text.length)) {
      setProblem("formatSelection");
      return;
    }
    caret.current = { start: start + from, end: start + to };
    setProblem(undefined);
    setLink(null);
    onChange({ title, message: next });
  }

  function toggleBold(selected: Selection) {
    focusMessage(selected);
    const range = trimmed(selected);
    const bold = noticeMarks(message).find(mark => mark.kind === "bold" && range.start >= mark.start && range.end <= mark.end);
    if (bold) { replace(bold, bold.text, 0, bold.text.length); return; }
    if (!range.text || /[*\r\n]/u.test(range.text)) { setProblem("formatSelection"); return; }
    replace(range, `**${range.text}**`, 2, 2 + range.text.length, "bold");
  }

  function editLink(selected: Selection) {
    setProblem(undefined);
    const range = trimmed(selected);
    const marks = noticeMarks(message);
    const existing = marks.find(mark => mark.kind === "link");
    if (existing) {
      if (!range.text || (range.start >= existing.start && range.end <= existing.end)) setLink({ ...existing, existing: true });
      else { focusMessage(selected); setProblem("oneLink"); }
      return;
    }
    if (/[[\]\r\n]/u.test(range.text) || marks.some(mark => range.start < mark.end && range.end > mark.start)) {
      focusMessage(selected);
      setProblem("formatSelection");
      return;
    }
    setLink({ ...range, existing: false, href: "" });
  }

  function cancelLink() {
    setLink(null);
    setProblem(undefined);
    focusMessage();
  }

  async function copySelection(range: Selection) {
    focusMessage(range);
    setProblem(undefined);
    try { await navigator.clipboard.writeText(range.text); }
    catch { setProblem("copyShortcut"); }
  }

  const destination = link && noticeDestinations.find(item => item.href === link.href);
  return <>
    <label htmlFor={id + "-title"}>{t("ownerNotices.title")}</label>
    <input id={id + "-title"} dir="auto" autoFocus required maxLength={noticeTitleLimit} disabled={disabled}
      value={title} onChange={event => onChange({ title: event.target.value, message })} />
    <div className="owner-notice-message-heading">
      <label htmlFor={id + "-message"}>{t("ownerNotices.message")}</label>
      <div className="owner-notice-tools">
        <button type="button" className="text-button" aria-haspopup="menu" aria-expanded={!!menu}
          aria-controls={menu ? id + "-menu" : undefined} disabled={disabled}
          onClick={event => {
            if (menu) { closeMenu(); return; }
            const bounds = event.currentTarget.getBoundingClientRect();
            openMenu(event.currentTarget, bounds.left, bounds.bottom + 4);
          }}>{t("ownerNotices.format")}</button>
        <button type="button" className="text-button" aria-pressed={preview} aria-controls={preview ? id + "-preview" : undefined}
          disabled={!preview && !title.trim() && !message.trim()} onClick={() => setPreview(!preview)}>{t("ownerNotices.preview")}</button>
      </div>
    </div>
    <textarea ref={input} id={id + "-message"} dir="auto" required maxLength={noticeMessageLimit} rows={5} disabled={disabled}
      aria-keyshortcuts="Control+B Meta+B Control+K Meta+K Shift+F10"
      value={message} onChange={event => {
        setLink(null); setProblem(undefined); onChange({ title, message: event.target.value });
      }} onContextMenu={event => {
        if (!selection(event.currentTarget).text.trim() ||
          (event.nativeEvent instanceof PointerEvent && event.nativeEvent.pointerType === "touch")) return;
        event.preventDefault();
        openMenu(event.currentTarget, event.clientX, event.clientY);
      }} onKeyDown={event => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
          if (!selection(event.currentTarget).text.trim()) return;
          event.preventDefault();
          const bounds = event.currentTarget.getBoundingClientRect();
          openMenu(event.currentTarget, bounds.left + 12, bounds.top + 12);
        } else if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey) {
          const key = event.key.toLowerCase();
          const resolved = /\p{Script=Cyrillic}/u.test(key) && /^Key[BK]$/.test(event.code) ? event.code[3]?.toLowerCase() : key;
          if (resolved === "b" || resolved === "k") {
            event.preventDefault();
            const range = selection(event.currentTarget);
            if (resolved === "b") toggleBold(range);
            else editLink(range);
          }
        }
      }} />
    {link && <div className="owner-notice-link" onKeyDown={event => {
      if (event.key === "Escape") { event.preventDefault(); cancelLink(); }
    }}>
      <select autoFocus aria-label={t("ownerNotices.linkDestination")} value={link.href} disabled={disabled}
        onChange={event => setLink({ ...link, href: event.target.value })}>
        <option value="" disabled>{t("ownerNotices.linkDestination")}</option>
        {noticeDestinations.map(({ href, name }) => <option key={href} value={href}>{t(name)}</option>)}
      </select>
      <button type="button" className="text-button" disabled={disabled || !destination}
        onClick={() => {
          if (!destination) return;
          const text = `[${link.text || t(destination.name)}](${destination.href})`;
          replace(link, text, text.length, text.length, "link");
        }}>{t(link.existing ? "common.save" : "ownerNotices.insertLink")}</button>
      {link.existing && <button type="button" className="text-button" disabled={disabled}
        onClick={() => replace(link, link.text)}>{t("ownerNotices.removeLink")}</button>}
      <button type="button" className="text-button" disabled={disabled} onClick={cancelLink}>{t("common.close")}</button>
    </div>}
    {menu && !disabled && <NoticeFormatMenu id={id + "-menu"} label={t("ownerNotices.format")} anchor={menu} onClose={closeMenu} actions={[
      { label: t("ownerNotices.bold"), shortcut: shortcut("B"), keys: "Control+B Meta+B",
        run: () => toggleBold(menu.range), disabled: !menu.range.text.trim() },
      { label: t("ownerNotices.link"), shortcut: shortcut("K"), keys: "Control+K Meta+K", run: () => editLink(menu.range) },
      ...(menu.range.text ? [{ label: t("ownerNotices.copy"), shortcut: shortcut("C"), keys: "Control+C Meta+C", run: () => { void copySelection(menu.range); } }] : []),
    ]} />}
    {problem && <p className="owner-notice-format-error" role="alert">
      {t(`ownerNotices.${problem}`, { count: noticeMessageLimit, shortcut: shortcut("C") })}
    </p>}
    <span className="owner-notice-length">{message.length} / {noticeMessageLimit}</span>
    {preview && <section id={id + "-preview"} className="owner-notice-preview notification-feed" aria-label={t("ownerNotices.preview")}>
      <EntryContent notice={{ id, title: title.trim(), message: message.trim() }} />
    </section>}
  </>;
}
