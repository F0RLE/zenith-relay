import { useEffect, useMemo, useRef, useState } from "react";
import { orderByModelIds } from "@shared/models/modelCatalog";
import { ControlError, inventoryPollMs, observeControl } from "@/api/control";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { changeMemberModels, readMemberModels, type MemberModels, type MemberModelsChange } from "@/api/accounts/memberModels";
import type { MessageKey } from "@/i18n/types";
import { useSourceModelOrder } from "../../models/useSourceModelOrder";
import type { ModelControls } from "./MemberModelControls";
import { useMemberModelDraft } from "./useMemberModelDraft";

export function useLiveMemberModels({ source, csrf, blocked, saved, enabled = true, inventoryRevision }: {
  source: string; csrf: string; blocked: boolean; saved: () => void;
  enabled?: boolean; inventoryRevision?: string;
}) {
  const [policy, setSnapshot] = useState<MemberModels>();
  const { pending, publishers, order } = useSourceModelOrder(policy?.items);
  const [reload, setReload] = useState(0);
  const [error, setError] = useState<MessageKey>();
  const [readProblem, setReadProblem] = useState<MessageKey>();
  const readFailed = !!readProblem;
  const [busy, setBusy] = useState(false);
  const [retry, setRetry] = useState<MemberModelsChange>();
  const changing = useRef(false);
  const snapshot = pending ? undefined : policy;
  const draft = useMemberModelDraft(snapshot?.items ?? []);
  const dirty = draft.changes.size > 0;
  const editing = dirty || busy;

  const models = useMemo(() => orderByModelIds(snapshot?.items ?? [], order,
    item => item.model).map(item => item.model), [snapshot, order]);

  useEffect(() => {
    // Keep an in-progress batch tied to the revisions from its original read.
    if (!enabled || editing) return;
    return observeControl(signal => readMemberModels(source, signal), value => {
      setSnapshot(value);
      setReadProblem(undefined);
    }, e => {
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      setSnapshot(undefined);
      setReadProblem(e instanceof ControlError && e.status === 404 ? "pool.memberModelsUnavailable" : readFailure(e));
    }, { pollMs: inventoryPollMs });
  }, [source, enabled, inventoryRevision, reload, editing]);

  function reloadPolicy(note?: MessageKey) {
    setSnapshot(undefined);
    draft.clear();
    setRetry(undefined);
    setReadProblem(undefined);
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
      } else if (e instanceof ControlError && e.status < 500) {
        reloadPolicy(changeFailure(e, "change.unknown"));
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
    change: (models, allowed) => { setError(undefined); draft.change(models, allowed); },
  };
  return {
    snapshot, models, publishers, controls, busy, dirty, error, readProblem, readFailed, save,
    canSave: enabled && !blocked && (readFailed || dirty), retry: readFailed || !!retry,
  };
}
