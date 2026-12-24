import { useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Pin, X } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { Button, IconButton } from "@/features/relay/components/Ui";
import { applicationPage, shortcutLimit, type ApplicationItem } from "./applicationShortcuts";

export function ApplicationDirectory({ items, pinned, current, onSelect, onPin }: {
  items: readonly ApplicationItem[];
  pinned: readonly ApplicationItem[];
  current: string;
  onSelect: (id: string) => void;
  onPin: (ids: string[]) => void;
}) {
  const { t } = useTranslation();
  const listId = useId();
  const input = useRef<HTMLInputElement>(null);
  const replacement = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [candidate, setCandidate] = useState<ApplicationItem | null>(null);
  const { shortcuts, results, total, index, pages, searching } = applicationPage(items, pinned, query, page);
  const visible = [...shortcuts, ...results];
  const ids = pinned.map(item => item.id);
  useLayoutEffect(() => {
    (candidate ? replacement : input).current?.focus();
  }, [candidate]);

  function reset(value = "", nextPage = 0) {
    setCandidate(null);
    setPage(nextPage);
    setQuery(value);
    input.current?.focus();
  }
  function toggle(item: ApplicationItem) {
    if (ids.includes(item.id)) onPin(ids.filter(id => id !== item.id));
    else if (ids.length < shortcutLimit) onPin([...ids, item.id]);
    else { setCandidate(item); return; }
    reset(query, index);
  }
  function group(title: string, count: string | number, apps: readonly ApplicationItem[]) {
    return <section>
      <header><h3>{title}</h3><span>{count}</span></header>
      <div className="application-grid">
        {apps.map(item => {
          const active = item.id === current;
          const fixed = ids.includes(item.id);
          return <div key={item.id} className="application-option">
            <Button variant="ghost" className="application-name" aria-current={active}
              icon={<img src={item.icon} alt="" />} onClick={() => onSelect(item.id)}>{item.label}</Button>
            <IconButton icon={<Pin aria-hidden />} aria-pressed={fixed}
              label={t(fixed ? "integrations.unpin" : "integrations.pin", { app: item.label })} onClick={() => toggle(item)} />
          </div>;
        })}
      </div>
    </section>;
  }

  return <div className="application-directory" onKeyDown={event => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.stopPropagation();
      if (candidate) setCandidate(null);
      else if (query) reset();
      else onSelect(current);
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const options = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".application-name")];
    if (!options.length) return;
    event.preventDefault();
    const position = options.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === "ArrowDown" ? position + 1 : position <= 0 ? options.length - 1 : position - 1;
    options[next % options.length]?.focus();
  }}>
    <header>
      <h2>{t("integrations.applications")}</h2><span>{items.length}</span>
      <IconButton label={t("common.close")} icon={<X aria-hidden />} onClick={() => onSelect(current)} />
    </header>
    <div className="search-field inline-actions">
      <input ref={input} autoComplete="off" spellCheck={false} aria-controls={listId}
        aria-label={t("integrations.search")} placeholder={t("integrations.search")} value={query}
        onChange={event => reset(event.target.value)}
        onKeyDown={event => {
          if (!event.nativeEvent.isComposing && event.key === "Enter" && !candidate && visible[0]) onSelect(visible[0].id);
        }} />
      {query ? <IconButton label={t("integrations.clearSearch")} icon={<X aria-hidden />} onClick={() => reset()} /> : null}
    </div>
    <div id={listId}>
      {candidate ? <section>
        <header>
          <h3>{t("integrations.replace", { app: candidate.label })}</h3>
          <Button variant="ghost" onClick={() => setCandidate(null)}>{t("common.cancel")}</Button>
        </header>
        <div className="application-grid">
          {pinned.map((item, i) => <button key={item.id} type="button" ref={i === 0 ? replacement : null}
            className="relay-button ghost application-name" onClick={() => {
              onPin(ids.map(id => id === item.id ? candidate.id : id));
              reset();
            }}>
            <img src={item.icon} alt="" /><span>{item.label}</span>
          </button>)}
        </div>
      </section> : <>
        {shortcuts.length ? group(t("integrations.quickAccess"), `${shortcuts.length} / ${shortcutLimit}`, shortcuts) : null}
        {results.length ? group(t(searching ? "integrations.results" : shortcuts.length ? "integrations.other" : "integrations.allApplications"), total, results)
          : <div className="inline-actions" role="status">
            {t("common.noResults")}<Button onClick={() => reset()}>{t("integrations.clearSearch")}</Button>
          </div>}
        {pages > 1 ? <div className="inline-actions">
          <IconButton icon={<ChevronLeft aria-hidden />} label={t("common.back")} disabled={!index} onClick={() => reset(query, index - 1)} />
          <span>{index + 1} / {pages}</span>
          <IconButton icon={<ChevronRight aria-hidden />} label={t("integrations.next")} disabled={index + 1 === pages} onClick={() => reset(query, index + 1)} />
        </div> : null}
      </>}
    </div>
  </div>;
}
