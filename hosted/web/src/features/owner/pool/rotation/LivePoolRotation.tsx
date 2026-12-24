import { useCallback, useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { changeAccountPoolRotation, changePoolRotation, isOrderedPoolMode, isPoolMode, readAccountPoolRotation,
  readPoolRotation, type AccountPoolRotation, type PoolRotation, type PoolRotationChange } from "@/api/pool/poolRotation";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { MessageKey } from "@/i18n/types";
import { OwnerPoolRotation, PoolRotationDialog, type RotationConnection } from "./OwnerPoolRotation";
import type { PoolRoutingPolicy } from "@shared/pool/poolRotation";
import type { Rule } from "@/api/models/catalog";
import { ModelSupply } from "./ModelSupply";

type Snapshot = { kind: "accounts"; data: AccountPoolRotation } | { kind: "api"; data: PoolRotation };
type RotationWrite = () => Promise<Snapshot | undefined>;
const scopes = [["accounts", "pool.accountConnections"], ["api", "pool.apiSources"], ["models", "pool.rotation.models"]] as const;

function fromSnapshot(snapshot: Snapshot): PoolRoutingPolicy {
  return snapshot.kind === "accounts" ? snapshot.data.policy : {
    version: 3, mode: snapshot.data.mode,
    members: snapshot.data.members.map(row => ({ id: row.source_id, kind: "source", weight: 1,
      maxConcurrency: row.limits?.max_concurrency ?? 0, requestsPerMinute: row.limits?.requests_per_minute ?? 0 })),
  };
}

function connections(snapshot: Snapshot): RotationConnection[] {
  return snapshot.kind === "accounts"
    ? snapshot.data.members.map(row => ({ id: row.id, name: row.label, kind: "account", paused: row.status === "disabled", status: row.status, load: row.load }))
    : snapshot.data.members.map(row => ({ id: row.source_id, name: row.label, kind: "api", paused: row.paused, load: row.load,
      limitsEditable: row.limits != null }));
}

function changedLimits(view: PoolRotation, draft: PoolRoutingPolicy) {
  const byId = new Map(draft.members.map(row => [row.id, row]));
  return view.members.flatMap(({ source_id, limits }) => {
    const row = byId.get(source_id);
    if (!limits || !row) return [];
    const { maxConcurrency: max_concurrency, requestsPerMinute: requests_per_minute = 0 } = row;
    return limits.max_concurrency === max_concurrency && limits.requests_per_minute === requests_per_minute
      ? [] : [{ source_id, max_concurrency, requests_per_minute }];
  });
}

function changed(snapshot: Snapshot, draft: PoolRoutingPolicy) {
  if (snapshot.kind === "accounts") {
    const current = snapshot.data.policy;
    return current.mode !== draft.mode || draft.members.some(({ id, weight, maxConcurrency, requestsPerMinute }, index) => {
      const saved = current.members[index];
      return saved?.id !== id || saved.weight !== weight || saved.maxConcurrency !== maxConcurrency
        || (saved.requestsPerMinute ?? 0) !== (requestsPerMinute ?? 0);
    });
  }
  return snapshot.data.mode !== draft.mode || changedLimits(snapshot.data, draft).length > 0 || isOrderedPoolMode(draft.mode)
    && draft.members.some((row, index) => row.id !== snapshot.data.members[index]?.source_id);
}

function command(csrf: string, snapshot: Snapshot, draft: PoolRoutingPolicy): RotationWrite | undefined {
  if (snapshot.kind === "accounts") return async () => {
    const revision = await changeAccountPoolRotation(csrf, snapshot.data.revision, draft);
    return { kind: "accounts", data: { ...snapshot.data, revision, policy: draft } };
  };
  if (!isPoolMode(draft.mode)) return;
  const { scope_id, revision, members } = snapshot.data;
  const limits = changedLimits(snapshot.data, draft);
  const input: PoolRotationChange = {
    operation_id: crypto.randomUUID(), scope_id, expected_revision: revision,
    mode: draft.mode, member_order: isOrderedPoolMode(draft.mode) ? draft.members.map(row => row.id) : members.map(row => row.source_id),
    ...(limits.length && { limits }),
  };
  return async () => {
    await changePoolRotation(csrf, input);
    return undefined;
  };
}

export function LivePoolRotation({ csrf, accounts, api, close, savedApi, modelRoutes, blocked, refreshRules }: {
  csrf: string; accounts: boolean; api: boolean; close: () => void; savedApi: () => void;
  modelRoutes: ReadonlyMap<string, Rule[]> | undefined; blocked: boolean; refreshRules: () => void;
}) {
  const { t } = useLocale();
  const available = { accounts, api, models: !!modelRoutes };
  const options = scopes.filter(([id]) => available[id]);
  const [selected, setScope] = useState<(typeof scopes)[number][0]>(accounts ? "accounts" : api ? "api" : "models");
  const scope = available[selected] ? selected : options[0]?.[0];
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [draft, setDraft] = useState<PoolRoutingPolicy>();
  const [error, setError] = useState<MessageKey>();
  const [readFailed, setReadFailed] = useState(false);
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [closing, setClosing] = useState(false);
  const [pending, setPending] = useState<RotationWrite>();
  const saving = useRef(false);
  const autosave = scope === "accounts";

  useEffect(() => !scope || scope === "models" ? undefined : readControlOnce<Snapshot>(async signal => scope === "accounts"
    ? { kind: "accounts", data: await readAccountPoolRotation(signal) }
    : { kind: "api", data: await readPoolRotation(signal) }, value => {
    setSnapshot(value);
    setDraft(fromSnapshot(value));
  }, e => {
    redirectOnOwnerUnauthorized(e);
    setReadFailed(true);
    setError(current => current ?? (e instanceof ControlError && (e.status === 404 || e.code === "pool_rotation_capacity")
      ? "pool.rotation.unavailable" : readFailure(e)));
  }, { timeoutMs: 5_000 }), [reload, scope]);

  const reread = useCallback((note?: MessageKey) => {
    setSnapshot(undefined);
    setDraft(undefined);
    setPending(undefined);
    setError(note);
    setReadFailed(false);
    setReload(n => n + 1);
  }, []);

  const dirty = !!(snapshot && draft && changed(snapshot, draft));
  const save = useCallback(async (closeAfterSave = false) => {
    if (!snapshot || !draft || (!dirty && !pending) || saving.current) return;
    const apply = pending ?? command(csrf, snapshot, draft);
    if (!apply) return;
    saving.current = true;
    setBusy(true);
    setClosing(closeAfterSave);
    setError(undefined);
    try {
      const next = await apply();
      if (next) {
        setSnapshot(next);
        setPending(undefined);
        if (closeAfterSave) close();
      } else {
        savedApi();
        close();
      }
    } catch (e) {
      if (redirectOnOwnerUnauthorized(e)) return;
      if (e instanceof ControlError && (e.status === 409 || e.status === 400)) reread("pool.rotation.changed");
      else if (snapshot.kind === "accounts" || e instanceof ControlError && e.status < 500) {
        // Account rotation has a revision but no replayable operation ID. Never autosave a lost reply.
        setReadFailed(true);
        setSnapshot(undefined);
        setDraft(undefined);
        setError(changeFailure(e, "change.unknown"));
      }
      else {
        setPending(() => apply);
        setError("catalog.retry");
      }
    } finally {
      saving.current = false;
      setBusy(false);
      setClosing(false);
    }
  }, [close, csrf, dirty, draft, pending, reread, savedApi, snapshot]);

  useEffect(() => {
    if (!autosave || !dirty || busy || pending) return;
    const timer = window.setTimeout(() => { void save(); }, 350);
    return () => window.clearTimeout(timer);
  }, [autosave, busy, dirty, pending, save]);

  function dismiss() {
    if (saving.current) return;
    if (autosave && dirty && !pending) void save(true);
    else close();
  }

  return <PoolRotationDialog close={dismiss} busy={busy}
    footer={scope && scope !== "models" && (!autosave || readFailed || pending) && <div className="live-rotation-footer">
      {!autosave && <button type="button" className="relay-button" disabled={busy} onClick={dismiss}>{t("common.cancel")}</button>}
      <button type="button" className="relay-button primary" disabled={!dirty && !pending && !readFailed} aria-disabled={busy || undefined}
        onClick={() => { if (readFailed) reread(); else void save(); }}>{t(readFailed || pending ? "common.retry" : "common.save")}</button>
    </div>}>
      {options.length > 1 && <div className="relay-tabs live-rotation-scopes" role="group" aria-label={t("pool.memberTypes")}>
        {options.map(([id, label]) => <button key={id} type="button" className={scope === id ? "active" : ""}
          aria-pressed={scope === id} disabled={dirty || busy || !!pending} onClick={() => {
            if (scope === id) return;
            reread(); setScope(id);
          }}>{t(label)}</button>)}
      </div>}
      {!scope ? <p className="live-rotation-note">{t("pool.rotation.unavailable")}</p>
        : scope === "models" && modelRoutes ? <ModelSupply rules={modelRoutes} csrf={csrf} disabled={blocked || busy}
          setBusy={setBusy} refreshRules={refreshRules} />
        : snapshot && draft ? <fieldset className="live-rotation-form" disabled={closing || (!autosave && busy) || !!pending}>
        <legend className="sr-only">{t("pool.rotation.strategy")}</legend>
        <OwnerPoolRotation restricted={snapshot.kind === "api"} policy={draft} connections={connections(snapshot)}
          minuteLimits={snapshot.kind === "api" || snapshot.data.rpm_supported === true}
          executor={snapshot.kind === "api" ? snapshot.data.executor : undefined}
          onChange={next => { setDraft(next); setError(undefined); }} />
      </fieldset> : !readFailed && <WorkspacePending as="p" className="live-rotation-note" />}
    {error && <FailureNotice className="live-rotation-note" message={t(error)} />}
    {busy && <span className="sr-only" role="status">{t("unavailable.connecting")}</span>}
  </PoolRotationDialog>;
}
