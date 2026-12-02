import { useEffect, useRef, useState } from "react";
import { readModelDisplayOrder } from "../../api/catalog";
import { ControlError } from "../../api/control";
import { changeMemberModels, readMemberModels, type MemberModels, type MemberModelsChange } from "../../api/memberModels";
import type { MessageKey } from "../../i18n/types";
import type { ModelControls } from "./MemberModelControls";
import { useMemberModelDraft } from "./useMemberModelDraft";

export function useLiveMemberModels({ source, csrf, blocked, saved, enabled = true, inventoryRevision }: {
  source: string; csrf: string; blocked: boolean; saved: () => void;
  enabled?: boolean; inventoryRevision?: string;
}) {
  const [snapshot, setSnapshot] = useState<MemberModels>();
  const [publishers, setPublishers] = useState<ReadonlyMap<string, string | null>>();
  const [reload, setReload] = useState(0);
  const [error, setError] = useState<MessageKey>();
  const [readFailed, setReadFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [retry, setRetry] = useState<MemberModelsChange>();
  const changing = useRef(false);
  const draft = useMemberModelDraft(snapshot?.items ?? []);
  const dirty = draft.changes.size > 0;
  const editing = dirty || busy;

  useEffect(() => {
    const abort = new AbortController();
    void readModelDisplayOrder(abort.signal).then(({ items }) => {
      if (!abort.signal.aborted) setPublishers(new Map(items.map(item => [item.model, item.publisher])));
    }, () => { /* Publisher names are optional for source model editing. */ });
    return () => abort.abort();
  }, []);

  useEffect(() => {
    // Keep an in-progress batch tied to the revisions from its original read.
    if (!enabled || editing) return;
    const abort = new AbortController();
    void readMemberModels(source, abort.signal).then(value => {
      if (abort.signal.aborted) return;
      setSnapshot(value);
      setReadFailed(false);
      setError(note => note === "unavailable.server" || note === "pool.memberModelsUnavailable" ? undefined : note);
    }, e => {
      if (abort.signal.aborted) return;
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      setSnapshot(undefined);
      setReadFailed(true);
      setError(e instanceof ControlError && e.status === 404 ? "pool.memberModelsUnavailable" : "unavailable.server");
    });
    return () => abort.abort();
  }, [source, enabled, inventoryRevision, reload, editing]);

  function reloadPolicy(note?: MessageKey) {
    setSnapshot(undefined);
    draft.clear();
    setRetry(undefined);
    setReadFailed(false);
    setError(note);
    setReload(n => n + 1);
  }

  async function save() {
    if (!enabled || blocked || changing.current) return;
    if (readFailed) { reloadPolicy(); return; }
    if (!snapshot || !dirty) return;
    changing.current = true;
    setBusy(true);
    setError(undefined);
    const command = retry ?? {
      operation_id: crypto.randomUUID(),
      scope_id: snapshot.scope_id,
      expected_revision: snapshot.revision,
      expected_source_revision: snapshot.source_revision,
      changes: Array.from(draft.changes, ([model, allowed]) => ({ model, allowed })),
    };
    try {
      await changeMemberModels(source, csrf, command);
      saved();
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      else if (e instanceof ControlError && (e.code === "member_models_changed" || e.status === 404)) {
        reloadPolicy("pool.memberModelsChanged");
      } else {
        // Retry the same command so a committed write returns its receipt.
        setRetry(command);
        setError("catalog.retry");
      }
    } finally {
      changing.current = false;
      setBusy(false);
    }
  }

  const controls: ModelControls = {
    flags: draft.flags, disabled: !enabled || blocked || busy || !!retry,
    change: (model, allowed) => { setError(undefined); draft.change(model, allowed); },
  };
  return {
    snapshot, publishers, controls, busy, dirty, error, readFailed, save,
    canSave: enabled && !blocked && (readFailed || dirty), retry: readFailed || !!retry,
  };
}
