import { useEffect, useRef } from "react";
import { usageLink } from "@/api/usage/usageReport";
import { Activity, X } from "@/components/Icons";
import { ResourceMenu } from "@/components/ResourceMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { KeySpending } from "./KeyBudget";
import { focusKey, KeyState, KeyTimestamp, ModelAccess, type KeyListRow } from "./KeyList";
import { KeysGuideLink } from "./KeysGuideLink";

export function KeyPanel({ rows, row, select }: { rows: KeyListRow[]; row: KeyListRow; select: (id: string | null) => void }) {
  const { t } = useLocale();
  const key = row.key;
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, []);
  const close = () => { select(null); focusKey(key.id); };
  return <div className="key-panel table-shell" onKeyDown={e => {
    if (e.key === "Escape" && !e.defaultPrevented && !row.detail && !row.disabled &&
        !(e.target as HTMLElement).closest('[role="menu"]')) close();
  }}>
    <nav className="key-switcher" aria-label={t("nav.keys")}>
      {rows.map(({ key: item }) => <button type="button" key={item.id}
        aria-current={key.id === item.id || undefined} disabled={row.disabled} onClick={() => select(item.id)}>
        <span>{item.name}</span><KeyState status={item.status} /><code className="key-token">{item.prefix}…</code>
      </button>)}
    </nav>
    <section className="key-detail" aria-labelledby={`key-title-${key.id}`}>
      <div className="key-detail-head">
        <h2 ref={heading} tabIndex={-1} id={`key-title-${key.id}`}>{key.name}</h2>
        <KeyState status={key.status} />
        {row.actions.length > 0 && <ResourceMenu name={key.name} actions={row.actions} />}
        <button className="icon-button" type="button" onClick={close} disabled={row.disabled}
          aria-label={t("keys.backToList")} data-relay-tooltip={t("keys.backToList")}><X /></button>
      </div>
      <code className="key-token">{key.prefix}…</code>
      {row.detail}
      {key.budget && <KeySpending budget={key.budget} edit={row.editBudget} disabled={row.disabled} />}
      <dl>
        <div><dt>{t("nav.models")}</dt><dd><ModelAccess row={row} /></dd></div>
        <div><dt>{t("keys.lastRequest")}</dt><dd><KeyTimestamp at={key.last_request_at_s} /></dd></div>
        <div><dt>{t("keys.validUntil")}</dt><dd><KeyTimestamp at={key.expires_at_s} expiry /></dd></div>
      </dl>
      <div className="key-detail-line">
        <a className="button" href={usageLink({ keyId: key.id }, 720)}><Activity />{t("common.requests")}</a>
        <KeysGuideLink detail />
      </div>
    </section>
  </div>;
}
