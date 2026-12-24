import { useEffect, useRef, useState } from "react";
import { applyGroupProtocolEdits, type GroupProtocols } from "@shared/sources/sourceProtocolBindings";
import { ControlError, readControlOnce } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readSourceGeneration, saveSourceGeneration, type GenerationCatalog } from "@/api/connections/sourceGeneration";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { SourceGenerationPanel } from "./SourceGenerationPanel";

type Draft = { snapshot: GenerationCatalog; choices: GroupProtocols };
const changed = ({ snapshot: { saved }, choices }: Draft) => Object.keys(saved).length !== Object.keys(choices).length
  || Object.entries(choices).some(([group, wire]) => !Object.hasOwn(saved, group) || saved[group] !== wire);

export function useSourceGeneration({ source, csrf, enabled, catalogKey, blocked, empty, saved }: {
  source: string; csrf: string; enabled: boolean; catalogKey: string; blocked: boolean; empty: MessageKey; saved: () => void;
}) {
  const { t } = useLocale();
  const [draft, setDraft] = useState<Draft>();
  const [reload, setReload] = useState(0);
  const [issue, setIssue] = useState<MessageKey>();
  const [busy, setBusy] = useState(false);
  const flight = useRef(false);
  const snapshot = draft?.snapshot;
  const dirty = !!draft && changed(draft);
  useEffect(() => {
    if (!enabled || dirty) return;
    return readControlOnce(signal => readSourceGeneration(source, signal), value => {
      setDraft(current => current && changed(current) ? current : { snapshot: value, choices: value.saved });
      setIssue(undefined);
    }, error => { if (!redirectOnOwnerUnauthorized(error)) setIssue(readFailure(error)); });
  }, [source, enabled, reload, dirty, catalogKey]);
  const items = new Map(snapshot?.items.map(item => [item.model, item]));
  const hasVerification = snapshot?.items.every(item => item.verified_wires !== undefined);
  const canSave = enabled && snapshot?.revision != null && !blocked && !busy && dirty && !issue;
  async function save() {
    if (flight.current || !canSave || !draft || snapshot?.revision == null) return;
    flight.current = true; setBusy(true); setIssue(undefined);
    try { await saveSourceGeneration(source, csrf, snapshot.revision, draft.choices); saved(); }
    catch (error) {
      if (!redirectOnOwnerUnauthorized(error)) {
        setIssue(error instanceof ControlError && error.status === 409 ? "source.generationChanged"
          : changeFailure(error, "change.unknown"));
      }
    } finally { flight.current = false; setBusy(false); }
  }
  const reloadSettings = () => { setIssue(undefined); setDraft(undefined); setReload(n => n + 1); };
  const content = <>
    {draft && snapshot ? <SourceGenerationPanel models={snapshot.items.map(item => item.model)} hosted
      groupOf={model => items.get(model)?.group} saved={snapshot.saved} choices={draft.choices}
      disabled={snapshot.revision === null || blocked || busy || !!issue}
      supported={(wire, model) => model !== undefined && items.get(model)?.wires.some(candidate => candidate === wire) === true}
      verified={hasVerification ? (wire, model) => items.get(model)?.verified_wires?.some(candidate => candidate === wire) === true : undefined}
      onChange={(group, wire) => setDraft(current => current && {
        ...current, choices: applyGroupProtocolEdits(current.choices, { [group]: wire }),
      })}
      empty={empty} /> : !issue && <WorkspacePending />}
    {issue && <div className="source-editor-feedback">
      <small role="status">{t(issue)}</small>
      <button type="button" className="relay-button" onClick={reloadSettings}>
        {t("source.reload")}
      </button>
    </div>}
  </>;
  return { content, busy, save, canSave, editing: snapshot?.revision != null };
}
