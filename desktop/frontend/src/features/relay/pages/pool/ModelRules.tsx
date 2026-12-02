import { useEffect, useMemo, useRef, useState } from "react";
import { BrainCircuit, ChevronDown, ChevronRight, GripVertical } from "lucide-react";
import { useTranslation } from "react-i18next";
import { reorderById } from "../../../../../../../shared/frontend/modelCatalog";
import { relayCommands } from "../../api/commands";
import type { DefaultServiceTier, ModelSummary } from "../../api/types";
import { Dialog, EmptyState, IconButton, ToggleSwitch } from "../../components/Ui";
import { currentPoolModelSummaries, groupModelSummaries } from "../../modelSummaries";
import { formatReasoningEffort } from "../../poolFormatting";
import {
  initialReasoningLevels,
  toggleReasoningLevel,
} from "./modelReasoningPolicy";
import {
  completeModelDisplayOrder,
  modelSignature,
  modelSpeedTiers,
  modelShowsContextControl,
  modelShowsReasoningControl,
  normalizeReasoningSelection,
  pendingModelEnabled,
  reorderModelGroups,
  supportedReasoningLevels,
} from "./modelRulesModel";
import { useRelayState } from "../../state/RelayStateProvider";
import { clearPendingValues, reconcilePendingValues } from "../../state/pendingValues";
import { PoolSpeedControl } from "./PoolSpeedControl";
import { PoolContextControl, type ModelContextPolicy } from "./PoolContextControl";
import { sameModelContextPolicy } from "./modelContextPolicy";
import { usePointerDragListeners, type PointerDragPosition } from "../../hooks/usePointerDragListeners";

type ModelDragItem = {
  kind: "group" | "model";
  id: string;
};

type ModelPointerDrag = ModelDragItem & PointerDragPosition;

const DEFAULT_CONTEXT = { mode: "short" } as const satisfies ModelContextPolicy;

export function ModelRulesView() {
  const { t } = useTranslation();
  const { runtime, perform } = useRelayState();
  const [reasoningModelId, setReasoningModelId] = useState<string | null>(null);
  // Model Rules configures the complete pool inventory. Route health and
  // cooldowns are runtime state; they must not make a member's model vanish
  // from the policy editor while the relay can still recover or adapt it.
  const models = useMemo(() => runtime ? currentPoolModelSummaries(runtime) : [], [runtime]);
  const reasoningModel = models.find((model) => model.id === reasoningModelId);
  const [orderedModels, setOrderedModels] = useState<ModelSummary[]>(models);
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({});
  const [pendingEnabled, setPendingEnabled] = useState<Record<string, boolean>>({});
  const [pendingSpeed, setPendingSpeed] = useState<Record<string, DefaultServiceTier>>({});
  const [pendingContext, setPendingContext] = useState<Record<string, ModelContextPolicy>>({});
  const [contextReset, setContextReset] = useState<Record<string, number>>({});
  const contextMutations = useRef(new Map<string, { next: ModelContextPolicy | null }>());
  const orderMutation = useRef(false);
  const latestModelsRef = useRef(models);
  latestModelsRef.current = models;
  const catalogSignature = useMemo(() => modelSignature(models), [models]);
  useEffect(() => {
    setOrderedModels(models);
    setPendingEnabled((previous) => reconcilePendingValues(previous, models, model => model.enabled));
    setPendingSpeed((previous) => reconcilePendingValues(previous, latestModelsRef.current, model => model.speedTier ?? "standard"));
    setPendingContext((previous) => reconcilePendingValues(
      previous, latestModelsRef.current,
      model => contextMutations.current.has(model.id) ? undefined : model.contextPolicy ?? DEFAULT_CONTEXT,
      { matches: sameModelContextPolicy },
    ));
  }, [catalogSignature]);
  const modelGroups = useMemo(
    () => groupModelSummaries(orderedModels, runtime?.accounts ?? []),
    [orderedModels, runtime?.accounts],
  );
  const toggleModel = (model: ModelSummary) => {
    const enabled = !pendingModelEnabled(pendingEnabled, model);
    setPendingEnabled((previousPendingEnabled) => ({ ...previousPendingEnabled, [model.id]: enabled }));
    let saved = false;
    void perform(
      `model-toggle-${model.id}`,
      async () => {
        await relayCommands.setModelEnabled(model.id, enabled);
        saved = true;
      },
      "feedback.saved",
      { backgroundRefresh: true, uiLock: false },
    ).then((ok) => {
      if (saved || ok) return;
      setPendingEnabled((previous) => clearPendingValues(previous, [model.id], enabled));
    });
  };
  const setModelSpeed = (model: ModelSummary, nextTier: DefaultServiceTier) => {
    setPendingSpeed((previous) => ({ ...previous, [model.id]: nextTier }));
    void perform(`model-speed-${model.id}`, () => relayCommands.setModelServiceTier(model.id, nextTier),
      "feedback.saved", { backgroundRefresh: true, uiLock: false },
    ).then((ok) => {
      if (!ok) setPendingSpeed((previous) => clearPendingValues(previous, [model.id], nextTier));
    });
  };
  const persistModelOrder = (orderedModelsToSave: ModelSummary[]) => perform(
    "model-order",
    () => relayCommands.setModelDisplayOrder(completeModelDisplayOrder(orderedModelsToSave, models)),
    "feedback.saved",
    { backgroundRefresh: true },
  );
  const saveModelOrder = async (orderedModelsToSave: ModelSummary[]) => {
    if (orderMutation.current) return;
    orderMutation.current = true;
    setOrderedModels(orderedModelsToSave);
    try {
      if (!await persistModelOrder(orderedModelsToSave)) setOrderedModels(latestModelsRef.current);
    } finally {
      orderMutation.current = false;
    }
  };
  const reorderModels = (sourceId: string, targetId: string) => {
    const sourceGroup = modelGroups.find((group) => group.models.some((model) => model.id === sourceId));
    if (!sourceGroup?.models.some((model) => model.id === targetId)) return;
    const reorderedModels = reorderById(orderedModels, sourceId, targetId);
    if (!reorderedModels) return;
    void saveModelOrder(reorderedModels);
  };
  const reorderGroups = (sourceId: string, targetId: string) => {
    const reorderedModels = reorderModelGroups(modelGroups, sourceId, targetId);
    if (!reorderedModels) return;
    void saveModelOrder(reorderedModels);
  };
  const setModelContext = (model: ModelSummary, nextPolicy: ModelContextPolicy) => {
    setPendingContext((previous) => ({ ...previous, [model.id]: nextPolicy }));
    const existing = contextMutations.current.get(model.id);
    if (existing) { existing.next = nextPolicy; return; }
    const mutation: { next: ModelContextPolicy | null } = { next: nextPolicy };
    contextMutations.current.set(model.id, mutation);
    void (async () => {
      let lastSaved = true;
      let submitted = nextPolicy;
      try {
        while (mutation.next) {
          submitted = mutation.next;
          mutation.next = null;
          const policy = submitted;
          lastSaved = await perform(`model-context-${model.id}`, () => relayCommands.setModelContext(model.id, policy),
          "feedback.saved", { backgroundRefresh: true, uiLock: false });
        }
      } finally {
        contextMutations.current.delete(model.id);
        if (!lastSaved) setContextReset((previous) => ({ ...previous, [model.id]: (previous[model.id] ?? 0) + 1 }));
        const saved = latestModelsRef.current.find((item) => item.id === model.id)?.contextPolicy ?? DEFAULT_CONTEXT;
        if (!lastSaved || sameModelContextPolicy(saved, submitted)) {
          setPendingContext((previous) => clearPendingValues(previous, [model.id], submitted, sameModelContextPolicy));
        }
      }
    })();
  };
  const { isDragging, dragRowProps } = useModelRuleDrag({ orderMutationRef: orderMutation, reorderModels, reorderGroups });
  const toggleGroup = (groupId: string) => {
    setCollapsedGroups((previousCollapsedGroups) => ({
      ...previousCollapsedGroups,
      [groupId]: !previousCollapsedGroups[groupId],
    }));
  };
  if (!models.length) {
    return <div className="model-rules-empty"><EmptyState title={t("models.emptyTitle")} description={t("models.emptyDescription")} /></div>;
  }
  return <>
    <section className="model-rules relay-compact-content" aria-label={t("models.visible")}>
      <div className="relay-table-wrap">
        <table className="relay-table model-rules-table">
          <colgroup><col data-column="model" /><col data-column="actions" /></colgroup>
          <thead><tr><th>{t("common.model")}</th><th>{t("common.actions")}</th></tr></thead>
          {modelGroups.map((group) => {
            const groupCollapsed = Boolean(collapsedGroups[group.id]);
            const groupLabel = t(`modelGroups.${group.id}`, { defaultValue: group.label });
            return <tbody key={group.id} id={`model-group-${group.id}`}>
              <tr
                className={`model-group-row${isDragging("group", group.id) ? " model-dragging" : ""}`}
                data-group-id={group.id}
                {...dragRowProps("group", group.id)}
              >
                <th colSpan={2} scope="rowgroup">
                  <span className="model-group-content">
                    <button
                      className="model-group-toggle"
                      type="button"
                      aria-expanded={!groupCollapsed}
                      aria-controls={`model-group-${group.id}`}
                      aria-label={t(groupCollapsed ? "models.expandGroup" : "models.collapseGroup", { group: groupLabel })}
                      data-relay-tooltip={t(groupCollapsed ? "models.expandGroup" : "models.collapseGroup", { group: groupLabel })}
                      onClick={() => toggleGroup(group.id)}
                    >{groupCollapsed ? <ChevronRight aria-hidden /> : <ChevronDown aria-hidden />}</button>
                    <span className="model-group-drag-handle" data-relay-tooltip={t("models.dragGroup", { group: groupLabel })}><GripVertical aria-hidden /></span>
                    <strong>{groupLabel}</strong>
                    <small>{t("models.groupCount", { count: group.models.length })}</small>
                  </span>
                </th>
              </tr>
              {!groupCollapsed && group.models.map((model) => {
                const enabled = pendingModelEnabled(pendingEnabled, model);
                const displayName = model.catalogName || model.codexDisplayName || model.id;
                const toggleLabel = t(enabled ? "models.disable" : "models.enable", { model: model.id });
                const hasReasoningModes = modelShowsReasoningControl(model);
                const canEditReasoning = Boolean(model.reasoningConfigurable);
                const speedTiers = modelSpeedTiers(model);
                const requestedTier = pendingSpeed[model.id] ?? model.speedTier ?? "standard";
                const speedTier = speedTiers.includes(requestedTier) ? requestedTier : speedTiers[0] ?? "standard";
                const canEditContext = modelShowsContextControl(model);
                const canEditSpeed = model.speedSupported === true
                  && model.speedConfigurable === true
                  && speedTiers.length > 1;
                return <tr
                  key={model.id}
                  data-model-id={model.id}
                  data-enabled={enabled ? "true" : "false"}
                  className={isDragging("model", model.id) ? "model-dragging" : undefined}
                  {...dragRowProps("model", model.id)}
                >
                  <td data-column="model">
                    <button
                      className="model-rule-drag-handle"
                      type="button"
                      aria-label={t("models.dragModel", { model: displayName })}
                      data-relay-tooltip={t("models.dragModel", { model: displayName })}
                    >
                      <GripVertical aria-hidden />
                    </button>
                    <div className="model-rule-identity">
                      <strong data-relay-tooltip={displayName}>{displayName}</strong>
                    </div>
                  </td>
                  <td data-column="actions"><div className="model-rule-actions">
                    {canEditSpeed ? <div className="model-rule-setting" data-setting="speed">
                      <PoolSpeedControl
                      className="model-speed-toggle"
                      iconsOnly
                      modelId={model.id}
                      value={speedTier}
                      tiers={speedTiers}
                      disabled={false}
                      saving={pendingSpeed[model.id] !== undefined && pendingSpeed[model.id] !== model.speedTier}
                      onChange={(nextTier) => setModelSpeed(model, nextTier)} /></div> : null}
                    {canEditContext ? <div className="model-rule-setting" data-setting="context">
                      <PoolContextControl
                      className="model-context-toggle"
                      value={pendingContext[model.id] ?? model.contextPolicy ?? DEFAULT_CONTEXT}
                      maximumTokens={(model.contextWindows ? model.contextWindows.maximumTokens : model.catalogContextLimit) ?? undefined}
                      defaultTokens={model.contextWindows?.defaultTokens ?? undefined}
                      resetRevision={contextReset[model.id] ?? 0}
                      disabled={false}
                      saving={pendingContext[model.id] !== undefined && !sameModelContextPolicy(pendingContext[model.id], model.contextPolicy ?? DEFAULT_CONTEXT)}
                      onChange={(nextPolicy) => setModelContext(model, nextPolicy)}
                    /></div> : null}
                    {hasReasoningModes ? <div className="model-rule-setting" data-setting="reasoning"><IconButton
                      data-model-reasoning-edit={model.id}
                      label={t(canEditReasoning ? "models.editReasoning" : "models.viewReasoning", { model: model.id })}
                      icon={<BrainCircuit aria-hidden />}
                      onClick={() => setReasoningModelId(model.id)}
                    /></div> : null}
                    <div className="model-rule-setting" data-setting="enabled"><ToggleSwitch
                      data-model-toggle={model.id}
                      label={toggleLabel}
                      className="model-toggle"
                      checked={enabled}
                      onChange={() => void toggleModel(model)}
                    /></div>
                  </div></td>
                </tr>;
              })}
            </tbody>;
          })}
        </table>
      </div>
    </section>
    {reasoningModel ? <ModelReasoningDialog key={reasoningModel.id} model={reasoningModel} onClose={() => setReasoningModelId(null)} /> : null}
  </>;
}

function useModelRuleDrag({
  orderMutationRef,
  reorderModels,
  reorderGroups,
}: {
  orderMutationRef: { current: boolean };
  reorderModels: (sourceId: string, targetId: string) => void;
  reorderGroups: (sourceId: string, targetId: string) => void;
}) {
  const [drag, setDrag] = useState<(ModelDragItem & { pointerId?: number }) | null>(null);
  const [dropId, setDropId] = useState<string | null>(null);
  const pointerDragRef = useRef<ModelPointerDrag | null>(null);
  const startDrag = (item: ModelDragItem, pointer: PointerDragPosition | null = null) => {
    pointerDragRef.current = pointer && { ...item, ...pointer };
    setDrag(pointer ? { ...item, pointerId: pointer.pointerId } : item);
    setDropId(null);
  };
  const clearDrag = () => {
    pointerDragRef.current = null;
    setDrag(null);
    setDropId(null);
  };
  const targetAt = (item: ModelDragItem, x: number, y: number) => {
    const attribute = `data-${item.kind}-id`;
    return document.elementFromPoint(x, y)?.closest(`[${attribute}]`)?.getAttribute(attribute) ?? null;
  };
  const hoverTarget = (item: ModelDragItem, targetId: string | null) => {
    setDropId(targetId === item.id ? null : targetId);
  };
  const dropOnTarget = (item: ModelDragItem, targetId: string | null) => {
    if (targetId && targetId !== item.id) {
      const reorder = item.kind === "group" ? reorderGroups : reorderModels;
      reorder(item.id, targetId);
    }
    clearDrag();
  };
  usePointerDragListeners({
    dragRef: pointerDragRef,
    activeKey: drag?.pointerId === undefined ? null : `${drag.kind}:${drag.id}:${drag.pointerId}`,
    onMove: (item, x, y) => {
      if (item === pointerDragRef.current) hoverTarget(item, targetAt(item, x, y));
    },
    onDrop: (item, x, y) => {
      if (item === pointerDragRef.current) dropOnTarget(item, targetAt(item, x, y));
    },
    onCancel: (item) => { if (item === pointerDragRef.current) clearDrag(); },
  });
  const isDragControl = (target: EventTarget) => (target as Element)
    .closest(".pool-speed-control, .pool-context-control, button, input, textarea, a");
  return {
    isDragging: (kind: ModelDragItem["kind"], id: string) => drag?.kind === kind && drag.id === id,
    dragRowProps: (kind: ModelDragItem["kind"], id: string) => {
      const rowDrag = drag?.kind === kind ? drag : null;
      return {
        "data-drop-target": rowDrag && dropId === id ? "true" : undefined,
        draggable: true,
        onPointerDown: (event: React.PointerEvent<HTMLTableRowElement>) => {
          if (orderMutationRef.current || event.button !== 0) return;
          const isHandle = (event.target as Element).closest(".model-rule-drag-handle, .model-group-drag-handle");
          if (!isHandle && isDragControl(event.target)) return;
          event.preventDefault();
          const { pointerId, clientX, clientY } = event;
          startDrag({ kind, id }, { pointerId, clientX, clientY });
        },
        onDragStart: (event: React.DragEvent<HTMLTableRowElement>) => {
          if (orderMutationRef.current || (kind === "model" && isDragControl(event.target))) {
            event.preventDefault();
            return;
          }
          event.dataTransfer.effectAllowed = "move";
          event.dataTransfer.setData("text/plain", `${kind}:${id}`);
          startDrag({ kind, id });
        },
        onDragOver: (event: React.DragEvent<HTMLTableRowElement>) => {
          event.preventDefault();
          if (rowDrag) hoverTarget(rowDrag, id);
        },
        onDrop: () => { if (rowDrag) dropOnTarget(rowDrag, id); },
        onDragEnd: () => { if (rowDrag?.id === id) clearDrag(); },
      };
    },
  };
}

function ModelReasoningDialog({ model, onClose }: { model: ModelSummary; onClose: () => void }) {
  const { t } = useTranslation();
  const { perform } = useRelayState();
  // The backend owns the provider contract and its order. Never synthesize
  // or reorder levels in the editor, and discard stale custom values from old
  // local policies before they can be sent back to the runtime.
  const supportedLevels = supportedReasoningLevels(model);
  const editable = Boolean(model.reasoningConfigurable);
  const normalizeToSupported = (levels: string[]) => {
    return normalizeReasoningSelection(supportedLevels, levels);
  };
  const [allowedLevels, setAllowedLevels] = useState(() => normalizeToSupported(
    initialReasoningLevels(model.reasoningAllowedLevels, model.reasoningLevels ?? []),
  ));
  const allowedLevelsRef = useRef(allowedLevels);
  const policyRevision = useRef(0);
  const mutationLock = useRef(false);
  const queuedLevels = useRef<string[] | null>(null);
  const operation = `model-reasoning-${model.id}`;
  const label = (level: string) => t(`usage.reasoningEfforts.${level}`, { defaultValue: formatReasoningEffort(level) });
  const updateAllowedLevels = (updatedLevels: string[]) => {
    allowedLevelsRef.current = updatedLevels;
    setAllowedLevels(updatedLevels);
  };
  const snapshotSelection = JSON.stringify([supportedLevels, model.reasoningAllowedLevels, model.reasoningLevels]);
  useEffect(() => {
    // Follow metadata refreshes without replacing an in-flight optimistic edit.
    if (mutationLock.current || queuedLevels.current) return;
    updateAllowedLevels(normalizeToSupported(initialReasoningLevels(model.reasoningAllowedLevels, model.reasoningLevels ?? [])));
  }, [snapshotSelection]);
  const runSerialized = async (operationId: string, work: () => Promise<unknown>, successKey?: string) => {
    if (mutationLock.current) return false;
    mutationLock.current = true;
    try {
      return await perform(operationId, work, successKey, { backgroundRefresh: true, uiLock: false });
    } finally {
      mutationLock.current = false;
    }
  };
  const saveLevels = async (levelsToSave: string[]) => {
    const normalized = normalizeToSupported(levelsToSave);
    const previousAllowedLevels = allowedLevelsRef.current;
    if (normalized.join("\0") === previousAllowedLevels.join("\0")) return;
    policyRevision.current += 1;
    updateAllowedLevels(normalized);
    queuedLevels.current = normalized;
    if (mutationLock.current) return;
    let confirmedAllowedLevels = previousAllowedLevels;
    while (queuedLevels.current) {
      const queuedLevelsSnapshot = queuedLevels.current;
      const queuedPolicyRevision = policyRevision.current;
      queuedLevels.current = null;
      const ok = await runSerialized(operation, () => relayCommands.setModelReasoning(model.id, queuedLevelsSnapshot), "feedback.saved");
      if (ok) confirmedAllowedLevels = queuedLevelsSnapshot;
      else if (queuedPolicyRevision === policyRevision.current && queuedLevels.current === null) {
        updateAllowedLevels(confirmedAllowedLevels);
        return;
      }
    }
  };
  const toggleAllowedLevel = (level: string) => {
    const updatedLevels = normalizeToSupported(toggleReasoningLevel(allowedLevelsRef.current, level));
    if (updatedLevels === allowedLevelsRef.current) return;
    void saveLevels(updatedLevels);
  };
  return <Dialog className="model-reasoning-dialog" title={t("models.reasoningTitle")} onClose={onClose}>
    <div className="model-reasoning-form">
      <code className="model-reasoning-model" data-relay-tooltip={model.id}>{model.id}</code>
      {supportedLevels.length > 0 ? <div className="model-reasoning-options" role="group" aria-label={t("models.reasoningTitle")}>
        {supportedLevels.map((level) => <button
          key={level}
          type="button"
          role="checkbox"
          aria-checked={allowedLevels.includes(level)}
          className={allowedLevels.includes(level) ? "selected" : undefined}
          disabled={!editable}
          onClick={() => toggleAllowedLevel(level)}
        ><span>{label(level)}</span></button>)}
      </div> : null}
    </div>
  </Dialog>;
}
