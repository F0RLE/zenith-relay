import { useEffect, useRef, useState } from "react";
import { ControlError, uuidText } from "../../api/control";
import { issueKey, readKeys, revokeKey, setKeyPaused, type OwnKey } from "../../api/keys";
import { KeyRound, Plus } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { KeyDisclosure } from "./KeyDisclosure";
import { focusKey, KeyConfirmation, KeyList, KeyTimestamp, type KeyIntent } from "./KeyList";
import { KeysGuideLink } from "./KeysGuideLink";
import "./keys.css";

type Intent = { kind: KeyIntent; key: OwnKey };
function pendingOperation(storage: string) {
  try { const id = sessionStorage.getItem(storage); return id && uuidText.test(id) ? id : null; } catch { return null; }
}

export function OwnKeys({ csrf, workspace, paused }: { csrf: string; workspace: string; paused: boolean }) {
  const { t } = useLocale();
  const storage = "relay.pendingKey." + workspace;
  const op = useRef(pendingOperation(storage));
  const locked = useRef(false);
  const [busy, setBusy] = useState(false);
  const [retry, setRetry] = useState(0);
  const [page, setPage] = useState<Awaited<ReturnType<typeof readKeys>>>();
  const [error, setError] = useState<MessageKey | null>(null);
  const [recovered, setRecovered] = useState(false);
  const [secret, setSecret] = useState<string | null>(null);
  const [intent, setIntent] = useState<Intent | null>(null);
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const createButton = useRef<HTMLButtonElement>(null);
  const nameField = useRef<HTMLInputElement>(null);
  const focusCreate = useRef(false);
  const remember = (id: string | null) => {
    op.current = id;
    try { if (id) sessionStorage.setItem(storage,id); else sessionStorage.removeItem(storage); } catch { /* In-memory recovery still works. */ }
  };
  function failure(e: unknown) {
    if (e instanceof ControlError && e.status === 401) { setSecret(null); location.replace("/login"); }
    else setError(e instanceof ControlError && e.code === "service_paused" ? "customer.maintenance"
      : e instanceof ControlError && e.status === 429 ? "keys.issueLimit" : "unavailable.server");
  }
  useEffect(() => {
    const c = new AbortController();
    let active = true;
    const clearSecret = () => setSecret(null);
    window.addEventListener("pagehide", clearSecret);
    // Recovery is a read. A reload must never repeat issuance or redisplay a secret.
    const saved = op.current;
    void Promise.all([readKeys(undefined,c.signal), saved ? readKeys({operation_id:saved},c.signal) : null]).then(([p, found]) => {
      if (!active) return;
      setPage(p); setError(null);
      if (found?.keys.length) { setRecovered(true); remember(null); }
      else if (saved) setError("keys.notConfirmed");
    }).catch(e => { if (active) failure(e); });
    return () => { active = false; c.abort(); window.removeEventListener("pagehide",clearSecret); };
  }, [workspace,retry]);
  useEffect(() => { if (creating && !paused) nameField.current?.focus(); }, [creating, paused]);
  useEffect(() => {
    if (!focusCreate.current || busy || creating || secret) return;
    focusCreate.current = false;
    createButton.current?.focus();
  }, [busy, creating, secret]);

  function closeCreate() {
    focusCreate.current = true;
    setCreating(false); setName("");
  }

  async function act(fn: () => Promise<void>) {
    if (locked.current) return;
    locked.current = true; setBusy(true); setError(null);
    try { await fn(); } catch (e) { failure(e); } finally { locked.current = false; setBusy(false); }
  }
  async function issue(label: string, original: string | null) {
    const id = op.current ?? crypto.randomUUID();
    remember(id); setRecovered(false);
    try {
      const result = await issueKey(csrf,id,label,original);
      remember(null); setSecret(result.secret); setRecovered(!result.secret); setIntent(null); setCreating(false); setName("");
      if (!result.secret) focusCreate.current = true;
      setPage(await readKeys());
    } catch (e) {
      if (!op.current) throw e;
      if (e instanceof ControlError && ([400,401,403,404,429].includes(e.status) || e.code === "service_paused")) {
        remember(null); throw e;
      }
      const found = await readKeys({operation_id:id});
      if (!found.keys.length) { setError("keys.notConfirmed"); return; }
      remember(null); setRecovered(true); setIntent(null); closeCreate(); setPage(await readKeys());
    }
  }
  async function changePause(key: OwnKey) {
    try {
      const updated = await setKeyPaused(csrf, key.id, key.status === "active");
      setPage(current => current && { ...current, keys: current.keys.map(item => item.id === updated.id ? updated : item) });
    } catch (e) {
      if (!(e instanceof ControlError && (e.code === "key_conflict" || e.status === 404))) throw e;
      setPage(await readKeys());
      setError("keys.stateChanged");
      focusKey(key.id);
    }
  }
  const disabled = busy || !page || !!secret;
  return <section className="api-keys-page" aria-label={t("nav.keys")}>
    <header className="page-heading customer-page-heading own-keys-heading"><h1>{t("nav.keys")}</h1>
      {!paused && <button ref={createButton} className="button primary-button" type="button"
        disabled={disabled || creating} aria-expanded={creating} onClick={() => { setIntent(null); setCreating(true); }}>
        <Plus aria-hidden="true" />{t("keys.createKey")}</button>}
      <KeysGuideLink />
    </header>
    <div className="own-keys">
    {secret ? <KeyDisclosure secret={secret} onDone={() => { focusCreate.current = true; setSecret(null); }} />
      : !paused && creating && <form className="owner-setup-form own-key-form table-shell" aria-label={t("keys.createKey")}
        onKeyDown={e => { if (e.key === "Escape" && !busy) { e.preventDefault(); closeCreate(); } }} onSubmit={e => {
        e.preventDefault(); if (!disabled && name.trim()) void act(() => issue(name.trim(),null));
      }}>
        <label>{t("keys.name")}<input ref={nameField} value={name} required maxLength={80} autoComplete="off" disabled={busy}
          onChange={e => { setName(e.target.value); setIntent(null); }} /></label>
        <div className="own-key-actions">
          <button className="button" type="button" disabled={busy} onClick={closeCreate}>{t("common.cancel")}</button>
          <button className="button primary-button" type="submit" disabled={disabled || !name.trim()}>{t("keys.createKey")}</button>
        </div>
      </form>}
    {recovered && <p role="status">{t("keys.issueRecovered")}</p>}
    {error && <div role="alert"><p>{t(error)}</p><button className="button" disabled={busy} onClick={() => setRetry(n => n+1)}>{t("common.retry")}</button></div>}
    {!page && !error && <p role="status">{t("unavailable.connecting")}</p>}
    {page && !page.keys.length && <WorkspaceEmpty icon={KeyRound} title={t("keys.empty")} />}
    {!!page?.keys.length && <KeyList rows={page.keys.map(key => ({
      id: key.id, name: key.name, mask: `${key.prefix}…`, status: key.status,
      policy: <KeyTimestamp at={key.expires_at_s * 1000} showYear />,
      lastRequestAt: key.last_request_at_s === null ? null : key.last_request_at_s * 1000,
      actions: key.status !== "active" && key.status !== "paused" ? [] : [
        ...(!paused ? [{ label: t("keys.reissue"), disabled, run: () => { setCreating(false); setIntent({ kind: "reissue", key }); } }] : []),
        { label: t(key.status === "paused" ? "keys.resume" : "keys.pause"),
          disabled: disabled || (paused && key.status === "paused"),
          run: () => { setCreating(false); setIntent(null); void act(() => changePause(key)); } },
        { label: t("keys.revoke"), danger: true, disabled, run: () => { setCreating(false); setIntent({ kind: "revoke", key }); } },
      ],
      detail: (key.status === "active" || key.status === "paused") && intent?.key.id === key.id && (!paused || intent.kind === "revoke") &&
        <KeyConfirmation key={intent.kind} name={key.name} kind={intent.kind} busy={disabled}
          onCancel={restore => { setIntent(null); if (restore) focusKey(key.id, true); }} onConfirm={() => void act(async () => {
            if (intent.kind === "reissue") await issue(key.name, key.id);
            else {
              await revokeKey(csrf, key.id); setIntent(null); setPage(await readKeys()); focusKey(key.id);
            }
          })} />,
    }))} />}
    {page?.next && <button type="button" className="button" disabled={busy} onClick={() => void act(async () => {
      const more = await readKeys({before:page.next!}); setPage({keys:[...page.keys,...more.keys],next:more.next});
    })}>{t("pagination.nextPage")}</button>}
    </div>
  </section>;
}
