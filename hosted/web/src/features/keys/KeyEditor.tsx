import { useId, useRef, useState, type ReactNode } from "react";
import { maxKeyModels } from "@/api/customer/keys";
import { displayCalendarDate } from "@/components/calendar-date";
import { DatePicker } from "@/components/DatePicker";
import { Dialog } from "@/components/Dialog";
import { Check, ChevronDown, ChevronRight, Search } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatUsd } from "@/i18n/values";
import { KeyLimitField, useKeyLimit } from "./KeyBudget";
import { ModelCount } from "./KeyList";

type KeyDraft = { name: string; expires: string | null; allowedModels: string[] | null; limit: string | null };

function ModelPicker({ initial, choices, feedback, disabled, onApply, onCancel, create }: {
  initial: string[] | null; choices: string[] | undefined; feedback: ReactNode; disabled: boolean; create: boolean;
  onApply: (models: string[] | null) => void; onCancel: () => void;
}) {
  const { t } = useLocale();
  const [query, setQuery] = useState("");
  const [selection, select] = useState<Set<string> | null>(() => initial && new Set(initial));
  const options = Array.from(new Set([...(choices ?? []), ...(initial ?? [])]));
  const matches = options.filter(id => id.toLowerCase().includes(query.trim().toLowerCase()));
  const canApply = !disabled && selection?.size !== 0;
  return <form className="key-editor" aria-label={t("keys.modelAccess")} onSubmit={event => {
    event.preventDefault();
    if (canApply) onApply(selection && [...selection].sort());
  }}>
    <label className="key-search"><Search />
      <input type="search" autoFocus={create} data-initial-focus aria-label={t("keys.searchModel")} placeholder={t("keys.searchModel")}
        value={query} autoComplete="off" onChange={e => setQuery(e.target.value)} />
    </label>
    <div className="key-model-options" role="group" aria-label={t("keys.modelAccess")}>
      <button type="button" aria-pressed={selection === null} disabled={disabled} onClick={() => select(null)}>
        {t("keys.allModels")}{selection === null && <Check />}
      </button>
      {matches.map(model => {
        const checked = selection?.has(model) ?? false;
        return <button type="button" role="checkbox" aria-checked={checked} key={model}
          disabled={disabled || (!checked && selection?.size === maxKeyModels)}
          onClick={() => {
            const next = new Set(selection);
            if (checked) next.delete(model); else next.add(model);
            select(next);
          }}>
          <bdi>{model}</bdi>{checked && <Check />}
        </button>;
      })}
      {choices && !matches.length && <p className="key-note">{t("keys.noModels")}</p>}
      {feedback}
    </div>
    <div className="key-editor-actions">
      {selection && <span className="key-note"><ModelCount count={selection.size} /></span>}
      <button className="button quiet-button" type="button" disabled={disabled} onClick={onCancel}>{t("common.cancel")}</button>
      <button className="button primary-button" type="submit" disabled={!canApply}>{t(create ? "common.done" : "common.save")}</button>
    </div>
  </form>;
}

export function KeyEditor({ mode, initial, disabled, modelChoices, modelFeedback, error, onSave, onCancel }: {
  mode: "create" | "models"; initial?: Pick<KeyDraft, "name" | "allowedModels">; disabled: boolean;
  modelChoices: string[] | undefined; modelFeedback: ReactNode; error: ReactNode;
  onSave: (draft: KeyDraft) => void; onCancel: () => void;
}) {
  const { t, locale } = useLocale();
  const create = mode === "create";
  const [picking, setPicking] = useState(!create);
  const [advanced, setAdvanced] = useState(false);
  const settingsId = useId();
  const settings = useRef<HTMLDivElement>(null);
  const [name, setName] = useState(initial?.name ?? "");
  const [expires, setExpires] = useState("");
  const [models, setModels] = useState(initial?.allowedModels ?? null);
  const modelButton = useRef<HTMLButtonElement>(null);
  const limit = useKeyLimit();
  const modelLabel = models && (models.length === 1 ? <bdi>{models[0]}</bdi> : <ModelCount count={models.length} />);
  const preview = !advanced && !!(expires || models || limit.amount);
  const canSave = !disabled && !!name.trim() && limit.valid;
  const invalidSetting = () => settings.current?.querySelector<HTMLInputElement>("input:invalid");
  const toggleSettings = () => {
    const invalid = invalidSetting();
    if (invalid && !invalid.checkValidity()) { invalid.focus(); return; }
    setAdvanced(!advanced);
  };
  const close = () => {
    if (!create || !picking) { onCancel(); return; }
    setPicking(false);
    requestAnimationFrame(() => modelButton.current?.focus());
  };
  const save = (allowedModels: string[] | null) => onSave({ name: name.trim(), expires: expires || null,
    allowedModels, limit: limit.amount });
  return <Dialog className="key-dialog" title={t(picking ? "keys.modelAccess" : "keys.newKey")}
    {...(!create && { subtitle: name })} dismissible={!disabled} closeOnBackdrop={false} onClose={close}>
    {error}
    {create && <form className="key-editor" hidden={picking} aria-label={t("keys.createKey")}
      onSubmit={e => { e.preventDefault(); if (canSave && !picking) save(models); }}>
      <label className="key-name-field">{t("keys.name")}
        <input required maxLength={80} data-initial-focus autoComplete="off" disabled={disabled} value={name}
          placeholder={t("keys.nameExample")} onChange={e => setName(e.target.value)} />
      </label>
      <div className="key-create-controls">
        {preview && <div id={`${settingsId}-preview`} className="key-advanced-preview">
          {expires && <span>{t("keys.expirySummary", { date: displayCalendarDate(expires, locale) })}</span>}
          {models && <span>{modelLabel}</span>}
          {limit.amount && <span>{t("keys.limitSummary", { amount: formatUsd(BigInt(limit.amount), locale) })}</span>}
        </div>}
        <button type="button" className="key-advanced-toggle" aria-expanded={advanced} aria-controls={settingsId}
          aria-describedby={preview ? `${settingsId}-preview` : undefined}
          // Blur can add a wrapped error and move the centered dialog before pointerup.
          onPointerDown={event => { if (invalidSetting()) event.preventDefault(); }}
          disabled={disabled} onClick={toggleSettings}>
          {t("keys.advanced")}<ChevronDown />
        </button>
        <div className="key-settings" ref={settings} id={settingsId} hidden={!advanced}>
          <DatePicker label={t("keys.validThrough")} value={expires} disabled={disabled} onChange={setExpires}
            placeholder={t("keys.defaultExpiry")} />
          <button type="button" ref={modelButton} disabled={disabled} className="key-setting key-pick-models"
            onClick={() => setPicking(true)}>
            {t("nav.models")}<span>{modelLabel ?? t("keys.allModels")}<ChevronRight /></span>
          </button>
          <KeyLimitField limit={limit} disabled={disabled} />
        </div>
        <div className="key-editor-actions">
          <button className="button quiet-button" type="button" disabled={disabled} onClick={onCancel}>{t("common.cancel")}</button>
          <button className="button primary-button" type="submit" disabled={!canSave}>{t("keys.createKey")}</button>
        </div>
      </div>
    </form>}
    {picking && <ModelPicker create={create} initial={models} choices={modelChoices} feedback={modelFeedback}
      disabled={disabled} onCancel={close} onApply={ids => {
        if (!create) { save(ids); return; }
        setModels(ids); close();
      }} />}
  </Dialog>;
}
