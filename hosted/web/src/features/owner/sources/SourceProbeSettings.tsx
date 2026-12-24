import { useEffect, useRef, useState } from "react";
import { ControlError, readControlOnce } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readSourceProbe, saveSourceProbe, validProbeInterval } from "@/api/connections/sourceProbe";
import { WorkspacePending } from "@/components/WorkspacePending";
import { changeFailure, readFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import { useLocale } from "@/i18n/LocaleProvider";

const units = [60, 3600, 86400] as const;
const unitLabels = ["sourceProbe.minutes", "sourceProbe.hours", "sourceProbe.days"] as const;
type Unit = typeof units[number];
type Snapshot = Awaited<ReturnType<typeof readSourceProbe>>;

export function SourceProbeSettings({ source, csrf, blocked, workerEnabled, onBusy }: {
  source: string; csrf: string; blocked: boolean; workerEnabled: boolean; onBusy?: (busy: boolean) => void;
}) {
  const { t } = useLocale();
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [enabled, setEnabled] = useState(false);
  const [amount, setAmount] = useState("15");
  const [unit, setUnit] = useState<Unit>(60);
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [issue, setIssue] = useState<MessageKey>();
  const saved = useRef<string | undefined>(undefined);
  const active = useRef(false);

  useEffect(() => readControlOnce(signal => readSourceProbe(source, signal), result => {
    setSnapshot(result); setIssue(undefined); saved.current = undefined;
    setEnabled(result.interval_s !== null);
    if (result.interval_s !== null) {
      const seconds = result.interval_s;
      const display = seconds % 86400 === 0 ? 86400 : seconds % 3600 === 0 ? 3600 : 60;
      setUnit(display); setAmount(String(seconds / display));
    }
  }, error => {
    if (!redirectOnOwnerUnauthorized(error)) setIssue(saved.current === source ? "change.stale" : readFailure(error));
  }), [source, reload]);
  useEffect(() => { onBusy?.(busy); return () => onBusy?.(false); }, [busy, onBusy]);

  const interval = enabled ? Number(amount) * unit : null;
  const invalid = interval !== null && (!/^[1-9][0-9]*$/.test(amount) || !validProbeInterval(interval));
  const disabled = blocked || busy || !snapshot || !!issue || (!workerEnabled && enabled);
  const changed = !!snapshot && snapshot.interval_s !== interval;
  async function save() {
    if (active.current || !snapshot || disabled || invalid || !changed) return;
    active.current = true;
    setBusy(true); setIssue(undefined);
    try {
      await saveSourceProbe(source, csrf, snapshot.revision, interval);
      saved.current = source;
      setSnapshot(undefined); setReload(n => n + 1);
    } catch (error) {
      if (!redirectOnOwnerUnauthorized(error))
        setIssue(error instanceof ControlError && error.status === 409 ? "source.configurationChanged"
          : changeFailure(error, "change.unknown"));
    } finally { active.current = false; setBusy(false); }
  }

  return <form className="catalog-form owner-setup-form source-probe-form" onSubmit={event => { event.preventDefault(); void save(); }}>
    <div className="owner-member-setting">
      <strong data-relay-tooltip={t("sourceProbe.hint")}>{t("sourceProbe.title")}</strong>
      <input type="checkbox" role="switch" className="owner-member-switch" aria-label={t("sourceProbe.title")} checked={enabled}
        disabled={blocked || busy || !snapshot || !!issue || !workerEnabled && !enabled}
        onChange={event => setEnabled(event.currentTarget.checked)} />
    </div>
    {!snapshot && !issue && <WorkspacePending blocksNavigation={false} />}
    {enabled && <fieldset disabled={disabled} className="catalog-fields">
      <legend className="sr-only">{t("sourceProbe.interval")}</legend>
      <label><span>{t("sourceProbe.interval")}</span>
        <input inputMode="numeric" maxLength={5} value={amount} aria-invalid={invalid || undefined}
          type="text" onChange={event => setAmount(event.currentTarget.value)} /></label>
      <label><span>{t("sourceProbe.unit")}</span>
        <select value={unit} onChange={event => setUnit(Number(event.currentTarget.value) as Unit)}>
          {units.map((value, index) => <option key={value} value={value}>{t(unitLabels[index]!)}</option>)}
        </select></label>
    </fieldset>}
    {!workerEnabled && <small>{t("sourceProbe.workerDisabled")}</small>}
    {invalid && <small role="status">{t("sourceProbe.range")}</small>}
    {issue && <small role="alert">{t(issue)}</small>}
    {issue && <button type="button" className="relay-button"
      onClick={() => { setIssue(undefined); setSnapshot(undefined); setReload(n => n + 1); }}>{t("source.reload")}</button>}
    {changed && <button type="submit" className="relay-button primary" disabled={disabled || invalid}>{t("common.save")}</button>}
  </form>;
}
