import { useEffect, useState } from "react";
import { ChevronRight, RotateCcw, X } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { ModelProfile, ReferenceChoice, RouteProfile } from "../../api/types/model";
import { Button, Dialog, IconButton, OptionMenu } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";

const empty: RouteProfile = { budgets: {} };
type Editor = Awaited<ReturnType<typeof relayCommands.getModelProfile>>;

function useReferences(modelId: string, value: RouteProfile["reference"], hints: ReferenceChoice[] = []) {
  const [result, setResult] = useState<ReferenceChoice[] | null>();
  const [query, setQuery] = useState("");
  const search = value || query.trim();
  const rows = search ? result ?? [] : hints;
  const status = search && !rows.length && result !== undefined
    ? result ? "common.noResults" : "common.failed" : "";
  const selected = rows.find(row => row.id === value);
  useEffect(() => {
    if (selected || search.length < 2) return;
    let active = true;
    const timer = setTimeout(() => {
      void relayCommands.searchModelReferences(modelId, search).catch(() => null)
        .then(items => { if (active) setResult(items); });
    }, value ? 0 : 180);
    return () => { active = false; clearTimeout(timer); };
  }, [modelId, search, selected, value]);
  function update(text = "", row?: ReferenceChoice) {
    setQuery(text);
    if (row || text.trim() !== search) setResult(row ? [row] : undefined);
  }
  return { rows, selected, query, update, status };
}

export function ModelProfileDialog({ modelId, title, levelLabel, onClose }: {
  modelId: string; title: string; levelLabel: (level: string) => string; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const { perform } = useRelayState();
  const [editor, setEditor] = useState<Editor | null>();
  const [edited, setEdited] = useState<ModelProfile>();
  const draft = edited ?? editor?.profile;
  const [saving, setSaving] = useState(false);
  const sources = editor?.scopes ?? [];
  const [scope, setScope] = useState("");
  useEffect(() => {
    let active = true;
    void relayCommands.getModelProfile(modelId).catch(() => null)
      .then(data => { if (active) setEditor(data); });
    return () => { active = false; };
  }, [modelId]);

  const id = sources.length === 1 ? sources[0]!.value : scope;
  const shared = !id;
  const own = shared ? draft?.api : draft?.sources[id];
  const rule = own ?? draft?.api ?? empty;
  const { selected, rows, update, query, status } = useReferences(modelId, rule.reference, editor?.hints);
  const targets = sources.filter(s => shared ? !draft?.sources[s.value] : s.value === id);
  const options = rule.reference ? selected?.budget : editor?.budget;
  const range = targets.length && targets.every(s => s.wire)
    ? options?.[targets.some(s => s.wire === "messages") ? "messages" : "gemini"] : null;
  const max = Math.min(range?.max ?? Infinity, ...targets.map(s => s.max ?? Infinity));
  const limits = range && range.min <= max ? range : null;
  const number = (n: number) => n.toLocaleString(i18n.language);
  const tokens = rule.budgetTokens;
  const invalid = tokens != null && (!limits || !Number.isSafeInteger(tokens) || tokens < limits.min || tokens > max);

  function change(next: RouteProfile | null, publisher = draft?.publisher ?? null, reset = false) {
    if (!draft) return;
    const sources = { ...draft.sources };
    if (!shared) {
      if (next) sources[id] = next;
      else if (!reset && (draft.api.reference || draft.api.budgetTokens != null)) sources[id] = empty;
      else delete sources[id];
    }
    const api = shared ? next ?? empty : draft.api;
    if (!next?.reference && rule.reference) {
      const fallback = api.reference || Object.values(sources).find(s => s.reference)?.reference;
      publisher = fallback?.includes("/") ? fallback.split("/")[0]! : null;
    }
    if (reset) update();
    setEdited({ ...draft, publisher, sources, api });
  }
  function select(row?: ReferenceChoice) {
    update("", row);
    change(row ? { ...empty, reference: row.id } : null, row?.publisher || null);
  }
  function description(id: string, row?: ReferenceChoice) {
    return <div data-relay-tooltip={id}><strong>{query ? id : row?.name || id}</strong>{!!row?.levels.length &&
      <small>{row.levels.map(levelLabel).join(" · ")}</small>}</div>;
  }
  async function save() {
    if (!draft || saving || invalid) return;
    setSaving(true);
    const ok = await perform(`model-profile-${modelId}`, () => relayCommands.setModelProfile(modelId, draft),
      "feedback.saved", { backgroundRefresh: true });
    setSaving(false);
    if (ok) onClose();
  }
  return <Dialog className="relay-editor-dialog model-profile-dialog" title={t("models.profile.title")}
    subject={title} dismissible={!saving}
    onClose={onClose} footer={<>
      {own && !shared && (sources.length > 1 || draft?.api.reference || draft?.api.reasoning || draft?.api.budgetTokens != null) &&
        <IconButton className="model-profile-reset" label={t("common.reset")} icon={<RotateCcw aria-hidden />}
          disabled={saving} onClick={() => change(null, draft?.publisher, true)} />}
      <Button variant="ghost" disabled={saving} onClick={onClose}>{t("common.cancel")}</Button>
      <Button variant="primary" busy={saving} disabled={!edited || invalid} onClick={() => void save()}>
        {t("common.save")}
      </Button>
    </>}>
    {!draft ? <span role="status">{t(editor === null ? "common.failed" : "common.loading")}</span> :
      !sources.length ? <span role="status">{t("models.profile.unavailable")}</span> :
      <fieldset className="model-profile" disabled={saving}>
        {sources.length > 1 && <OptionMenu label={t("models.profile.scope")} value={scope} onChange={s => { update(); setScope(s); }} disabled={invalid || saving}
          options={[{ value: "", label: t("models.profile.allApi") }, ...sources]} />}
        <div className="relay-field">
          <span>{t("models.profile.reference")}</span>
          {rule.reference ? <div className="reference-choice">
            {description(rule.reference, selected)}
            <IconButton label={t("models.profile.unlink")} icon={<X aria-hidden />} onClick={() => select()} />
          </div> : <>
            <input type="search" autoFocus aria-label={t("models.profile.reference")}
              placeholder={t("models.profile.search")} value={query}
              onChange={event => update(event.target.value)}
              onKeyDown={event => {
                if (event.key === "Enter" && rows[0] && !event.nativeEvent.isComposing) select(rows[0]);
                if (event.key === "ArrowDown" && rows.length) {
                  event.preventDefault();
                  event.currentTarget.nextElementSibling?.querySelector("button")?.focus();
                }
              }} />
            {!!rows.length && <div className="reference-results">
              {rows.map(row => <button className="reference-choice" type="button" key={row.id} onClick={() => select(row)}>
                {description(row.id, row)}<ChevronRight width={16} />
              </button>)}
            </div>}
          </>}
          {status && <small role="status">{t(status)}</small>}
        </div>
        {(limits || tokens != null || rule.reasoning === "budget_tokens") &&
          <label className="relay-field model-budget">
            <span>{t("models.profile.budget")}
              {limits && <small id="budget-range" role={invalid ? "alert" : undefined}>
                {Number.isFinite(max) ? `${number(limits.min)} – ${number(max)}` : `≥ ${number(limits.min)}`}
              </small>}
            </span>
            {limits && !rule.reasoning && !rule.levels ?
              <input type="number" min={limits.min} max={Number.isFinite(max) ? max : undefined}
                aria-label={t("models.profile.budget")} aria-describedby="budget-range" aria-invalid={invalid}
                placeholder={limits.default != null && limits.default <= max ? String(limits.default) : t("models.profile.auto")}
                value={tokens ?? ""} onChange={({ currentTarget: input }) =>
                  change({ ...rule, budgetTokens: input.validity.badInput ? -1 : input.value ? input.valueAsNumber : null })} /> :
              <IconButton label={t("common.reset")} icon={<RotateCcw aria-hidden />}
                onClick={() => change({ ...rule, budgetTokens: null, reasoning: null, levels: null, budgets: {} })} />}
          </label>}
      </fieldset>}
  </Dialog>;
}
