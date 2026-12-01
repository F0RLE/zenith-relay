import { useRef, useState } from "react";
import type { KeyStatus } from "../../api/keys";
import { KeyRound, Plus } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { displayCalendarDate, todayCalendarISO } from "../../components/calendar-date";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";
import type { CustomerModel } from "../models/model";
import { KeyDisclosure } from "./KeyDisclosure";
import { KeyEditor, type KeyDraft } from "./KeyEditor";
import { focusKey, KeyConfirmation, KeyList, type KeyIntent, type KeySort } from "./KeyList";
import { KeysGuideLink } from "./KeysGuideLink";
import "./keys.css";

export interface KeyRecord {
  id: string; name: string; mask: string; models: string[]; lastRequestAt: number | null;
  dailyLimit: number | null; expires: string | null; status: Exclude<KeyStatus, "expired">;
}
type KeyAction = { kind: "edit"; key: KeyRecord } | { kind: "create" };
const statusOrder: Record<KeyStatus, number> = { active: 0, paused: 1, expired: 2, revoked: 3 };

function KeyPolicy({ dailyLimit, expires }: Pick<KeyRecord, "dailyLimit" | "expires">) {
  const { t, locale } = useLocale();
  const { formatUsd } = useFormatters();
  if (dailyLimit === null && !expires) return <span className="key-inherited">{t("keys.workspaceSettings")}</span>;
  return <>
    {dailyLimit !== null && <span className="key-limit-value" data-relay-tooltip={t("keys.resetsAt0000Utc")}>
      {t("keys.perDay", { amount: formatUsd(BigInt(dailyLimit) * 1_000_000n) })}</span>}
    {expires && <span>{t("keys.untilDate", { date: displayCalendarDate(expires, locale) })}</span>}
  </>;
}

export function KeysPage({ keys, models, onChange }: {
  keys: KeyRecord[]; models: CustomerModel[]; onChange?: (keys: KeyRecord[]) => void;
}) {
  const { t, locale } = useLocale();
  const [action, setAction] = useState<KeyAction | null>(null);
  const [confirming, setConfirming] = useState<{ kind: KeyIntent; id: string } | null>(null);
  const [result, setResult] = useState<{ secret: string; keyId: string } | null>(null);
  const [sort, setSort] = useState<KeySort | null>(null);
  const opener = useRef<HTMLButtonElement | null>(null);
  const today = todayCalendarISO();
  const statusFor = (key: KeyRecord): KeyStatus =>
    key.status !== "revoked" && key.expires && key.expires < today ? "expired" : key.status;
  const orderedKeys = sort ? [...keys].sort((a, b) => {
    const value = (key: KeyRecord) => sort.field === "status" ? statusOrder[statusFor(key)] : key[sort.field];
    const left = value(a), right = value(b);
    if (left === null || right === null) return left === right ? 0 : left === null ? 1 : -1;
    const difference = typeof left === "string" && typeof right === "string"
      ? left.localeCompare(right, locale, { numeric: true }) : Number(left) - Number(right);
    return sort.direction === "ascending" ? difference : -difference;
  }) : keys;

  function open(next: KeyAction, trigger: HTMLButtonElement) {
    opener.current = trigger; setConfirming(null); setAction(next);
  }
  function cancelEditor() {
    setAction(null); requestAnimationFrame(() => opener.current?.focus());
  }
  function issue(draft: KeyDraft, scope: string[]) {
    if (!onChange || result) return;
    const id = crypto.randomUUID();
    onChange([...keys, { ...draft, id, mask: `demo_…${id.slice(-4)}`, models: [...scope], status: "active", lastRequestAt: null }]);
    setResult({ secret: `demo_not_a_real_key_${id}`, keyId: id }); setAction(null); setConfirming(null);
  }
  function save(draft: KeyDraft) {
    if (!onChange || !action) return;
    if (action.kind === "create") { issue(draft, models.map(model => model.id)); return; }
    onChange(keys.map(key => key.id === action.key.id ? { ...key, ...draft } : key)); cancelEditor();
  }
  function confirm(key: KeyRecord, kind: KeyIntent) {
    if (!onChange || key.status === "revoked") return;
    if (kind === "reissue") {
      issue({ name: t("keys.replacementName", { name: key.name }), dailyLimit: key.dailyLimit, expires: key.expires }, key.models);
    } else {
      onChange(keys.map(item => item.id === key.id ? { ...item, status: "revoked" } : item));
      if (result?.keyId === key.id) setResult(null);
      setConfirming(null); focusKey(key.id);
    }
  }
  function changePause(key: KeyRecord) {
    if (!onChange) return;
    onChange(keys.map(item => item.id === key.id ? { ...item, status: key.status === "paused" ? "active" : "paused" } : item));
    setAction(null); setConfirming(null); focusKey(key.id, true);
  }
  return <section className="api-keys-page">
    <header className="page-heading"><h1>{t("nav.keys")}</h1>
      <button className="button primary-button" type="button" disabled={!onChange || !!result || action?.kind === "create"}
        data-relay-tooltip={result ? t("keys.saveTheNewlyCreatedKeyFirst") : undefined}
        onClick={e => open({ kind: "create" }, e.currentTarget)}><Plus aria-hidden="true" />{t("keys.createKey")}</button>
      <KeysGuideLink />
    </header>
    {result && <KeyDisclosure secret={result.secret} onDone={() => { focusKey(result.keyId); setResult(null); }} />}
    {action?.kind === "create" && <KeyEditor key="create" mode="create" onSave={save} onCancel={cancelEditor} />}
    {!onChange ? <p className="keys-unavailable" role="status">{t("keys.unavailable")}</p>
      : !keys.length ? <WorkspaceEmpty icon={KeyRound} title={t("keys.empty")} /> :
      <KeyList policyKind="constraints" ordering={{ sort, change: next => { setConfirming(null); setSort(next); } }} rows={orderedKeys.map(key => {
        const arm = (kind: KeyIntent) => { setAction(null); setConfirming({ kind, id: key.id }); };
        const status = statusFor(key);
        return {
          id: key.id, name: key.name, mask: key.mask, lastRequestAt: key.lastRequestAt,
          status, policy: <KeyPolicy {...key} />,
          actions: status === "revoked" ? [] : [
            { label: t("common.edit"), run: trigger => open({ kind: "edit", key }, trigger) },
            ...(status === "expired" ? [] : [
              { label: t("keys.reissue"), disabled: !!result, run: () => arm("reissue") },
              { label: t(status === "paused" ? "keys.resume" : "keys.pause"), disabled: !!result, run: () => changePause(key) },
              { label: t("keys.revoke"), danger: true, run: () => arm("revoke") },
            ]),
          ],
          detail: confirming?.id === key.id ? <KeyConfirmation key={confirming.kind} name={key.name} kind={confirming.kind}
            onCancel={restore => { setConfirming(null); if (restore) focusKey(key.id, true); }}
            onConfirm={() => confirm(key, confirming.kind)} /> : action?.kind === "edit" && action.key.id === key.id
            ? <KeyEditor key={key.id} mode="edit" initial={key} onSave={save} onCancel={cancelEditor} /> : null,
        };
      })} />}
  </section>;
}
