import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { hostedDesktopAccessPath } from "@shared/hosted/hostedOwnerWorkspace";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { checkCopy, clearCopy, confirmCopy, getCopyReview, listCopySources, prepareCopy, saveCopyReview } from "@/features/relay/api/hostedDevice";
import type { HostedCopyReview, HostedCopyState } from "@/features/relay/api/types/hostedDevice";
import { Button, CopyButton } from "@/features/relay/components/Ui";

const MAX_SOURCES = 8;
const WAITING = "awaiting_approval";
const errors = {
  copy_source_unavailable: "hostedCopy.sourceUnavailable",
  invalid_copy_review: "hostedCopy.sourceUnavailable",
  copy_source_changed: "hostedCopy.sourceChanged",
  copy_not_authorized: "hostedCopy.notAuthorized",
  copy_review_pending: "hostedCopy.pending",
  copy_review_file_unavailable: "hostedCopy.saveFailed",
  device_storage_unavailable: "hosted.storage",
} as const;

type Action = "prepare" | "save" | "check" | "confirm" | "clear";
type CopyError = { key: keyof typeof errors | "unconfirmed"; operation: string | undefined };
type CopyProps = { invitation: string; onRecoveryComplete?: () => void };

function CopyForm({ invitation, onRecoveryComplete }: CopyProps) {
  const { t } = useTranslation();
  const [sources, setSources] = useState<Awaited<ReturnType<typeof listCopySources>>>();
  const [review, setReview] = useState<HostedCopyReview>();
  const [selected, setSelected] = useState<string[]>([]);
  const [unavailable, setUnavailable] = useState<string[]>([]);
  const [states, setStates] = useState<Record<string, HostedCopyState>>({});
  const [error, setError] = useState<CopyError>();
  const [busy, setBusy] = useState(false);
  const [clearing, setClearing] = useState<string>();
  const [reload, setReload] = useState(0);
  const running = useRef(false);

  useEffect(() => {
    let live = true;
    void getCopyReview(invitation).then(async pending => {
      if (!live) return;
      if (pending) setReview(pending);
      else if (onRecoveryComplete) onRecoveryComplete();
      else {
        const rows = await listCopySources(invitation);
        if (live) setSources(rows);
      }
    }).catch(() => { if (live) setError({ key: "device_storage_unavailable", operation: undefined }); });
    return () => { live = false; };
  }, [invitation, reload, onRecoveryComplete]);

  async function run(action: Action, operation?: string) {
    if (running.current || (action === "prepare" ? onRecoveryComplete || !selected.length : action === "save" ? !review : !operation)) return;
    running.current = true;
    setBusy(true);
    setError(undefined);
    setClearing(undefined);
    try {
      if (action === "prepare") {
        const prepared = await prepareCopy(invitation, selected);
        setUnavailable(prepared.unavailable);
        setSelected([]);
        setReview(prepared.review ?? undefined);
        setStates({});
      } else if (action === "save" && review) {
        await saveCopyReview(invitation, review.plans.map(plan => plan.operation_id));
      } else if (operation) {
        if (action === "clear") {
          const remaining = await clearCopy(invitation, operation);
          setReview(remaining ?? undefined);
          if (!remaining && onRecoveryComplete) onRecoveryComplete();
          else if (!remaining) {
            setSources(undefined);
            setUnavailable([]);
            setReload(n => n + 1);
          }
        } else {
          const result = await (action === "check" ? checkCopy : confirmCopy)(invitation, operation);
          setStates(current => ({ ...current, [operation]: result }));
        }
      }
    } catch (e) {
      setError({ operation, key: typeof e === "string" && Object.hasOwn(errors, e) ? e as keyof typeof errors : "unconfirmed" });
      if (action !== "clear" && operation) setStates(current => ({ ...current, [operation]: WAITING }));
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  const awaiting = review?.plans.some(plan => (states[plan.operation_id] ?? WAITING) === WAITING);
  const errorText = error ? t(error.key === "unconfirmed" ? "hostedCopy.unconfirmed" : errors[error.key]) : null;
  return <div className="hosted-copy-body">
    {error && !error.operation && <FailureNotice message={errorText} />}
    {unavailable.length > 0 && <ul className="hosted-source-list" aria-label={t("hostedCopy.sourceUnavailable")}>
      {unavailable.map(id => <li key={id}><strong>{sources?.find(s => s.id === id)?.label ?? id}</strong>
        <small>{t("hostedCopy.sourceUnavailable")}</small></li>)}
    </ul>}
    {!review && (sources ? sources.length > 0
      ? <form onSubmit={e => { e.preventDefault(); void run("prepare"); }}>
        <fieldset className="hosted-copy-choices" disabled={busy}>
          <legend>{t("hostedCopy.selectSources", { count: MAX_SOURCES })}</legend>
          <div className="hosted-copy-picker">
            {sources.map(s => {
              const checked = selected.includes(s.id);
              return <label key={s.id}><input type="checkbox" checked={checked}
                disabled={!checked && selected.length >= MAX_SOURCES}
                onChange={e => {
                  const next = e.target.checked;
                  setSelected(ids => next ? (ids.length < MAX_SOURCES ? [...ids, s.id] : ids)
                    : ids.filter(id => id !== s.id));
                }} />{s.label}</label>;
            })}
          </div>
        </fieldset>
        <Button type="submit" disabled={busy || !selected.length}>{t("hostedCopy.preview")}</Button>
      </form>
      : <p>{t("hostedCopy.empty")}</p>
      : !error ? <p role="status">{t("common.loading")}</p>
      : <Button onClick={() => { setError(undefined); setReload(n => n + 1); }}>{t("common.retry")}</Button>)}
    {review && <>
      <small>{review.plans[0]?.origin} · {t(review.plans.length === 1 ? "hostedCopy.unchanged" : "hostedCopy.unchangedBatch")}</small>
      {awaiting && <>
        <label className="relay-field">
          <span>{t("hostedCopy.paste", { path: hostedDesktopAccessPath })}</span>
          <textarea readOnly dir="ltr" wrap="off" rows={2} value={review.code} onFocus={e => e.currentTarget.select()} />
        </label>
        <div className="hosted-device-actions">
          <CopyButton value={review.code} label={t("common.copy")} disabled={busy} />
          <Button disabled={busy} onClick={() => void run("save")}>{t("hostedCopy.saveFile")}</Button>
        </div>
      </>}
      <ul className="hosted-source-list" aria-label={t("hostedCopy.title")}>
        {review.plans.map(plan => {
          const op = plan.operation_id;
          const state = states[op] ?? WAITING;
          const binding = plan.proxy?.binding_id;
          const shared = binding && review.plans.some(other => other !== plan && other.proxy?.binding_id === binding);
          return <li key={op} aria-label={plan.label}>
            <dl className="hosted-copy-plan">
              <div><dt>{t("hostedCopy.source")}</dt><dd>{plan.label}<small>{plan.endpoint}</small></dd></div>
              <div><dt>{t("hostedCopy.route")}</dt><dd>{plan.proxy?.endpoint ?? t("hostedCopy.direct")}
                {shared && <small>{t("hostedCopy.sharedProxy")}</small>}
                {plan.proxy?.authenticated && <small>{t("hostedCopy.proxyAuth")}</small>}</dd></div>
            </dl>
            <p role="status">{t(state === WAITING ? "hostedCopy.waiting" : `hostedCopy.${state}`)}</p>
            {error?.operation === op && <FailureNotice message={errorText} />}
            <div className="hosted-device-actions">
              {state === "approved" && <Button variant="primary" disabled={busy} onClick={() => void run("confirm", op)}>{t("hostedCopy.confirm")}</Button>}
              {(state === WAITING || state === "approved") &&
                <Button disabled={busy} onClick={() => void run("check", op)}>{t("hostedCopy.check")}</Button>}
              <Button variant="ghost" disabled={busy} onClick={() => clearing === op ? void run("clear", op) : setClearing(op)}>
                {t(clearing === op ? "hostedCopy.confirmClear" : "hostedCopy.clear")}
              </Button>
              {clearing === op && <Button disabled={busy} onClick={() => setClearing(undefined)}>{t("common.cancel")}</Button>}
            </div>
            <small><code>{op}</code></small>
          </li>;
        })}
      </ul>
    </>}
  </div>;
}

export function HostedSourceCopy(props: CopyProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return <details className="hosted-copy" onToggle={e => setOpen(e.currentTarget.open)}>
    <summary>{t("hostedCopy.title")}</summary>
    {open && <CopyForm key={props.invitation} {...props} />}
  </details>;
}
