import { memo, useEffect, useMemo, useRef, useState } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { useRowAction } from "@shared/hooks/useRowAction";
import { BrainCircuit, ChevronDown, ChevronRight, GripVertical } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { reorderById, reorderModelGroups } from "@shared/models/modelCatalog";
import { relayCommands } from "@/features/relay/api/commands";
import type { DefaultServiceTier, ModelContextPolicy, ModelSummary } from "@/features/relay/api/types";
import { Button, Dialog, EmptyState, IconButton, ToggleSwitch } from "@/features/relay/components/Ui";
import { ModelProfileDialog } from "./ModelProfileDialog";
import { currentPoolModelSummaries, groupModelSummaries } from "./modelSummaries";
import { formatReasoningEffort } from "@/features/relay/poolFormatting";
import { toggleReasoningLevel } from "./modelReasoningPolicy";
import {
  completeModelDisplayOrder,
  isImageGenerationModel,
  modelSignature,
  modelSpeedTiers,
  modelShowsReasoningControl,
  normalizeReasoningSelection,
  pendingModelEnabled,
  supportedReasoningLevels,
} from "./modelRulesModel";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { clearPendingValues, reconcilePendingValues } from "@/features/relay/state/pendingValues";
import { PoolSpeedControl } from "./PoolSpeedControl";
import { PoolContextControl } from "./PoolContextControl";
import { sameModelContextPolicy } from "./modelContextPolicy";
import { usePointerDragListeners, type PointerDragPosition } from "@shared/hooks/usePointerDragListeners";

type ModelDragItem = {
  kind: "group" | "model";
  id: string;
};

type ModelPointerDrag = ModelDragItem & PointerDragPosition;

const modelTitle = (model: ModelSummary) => model.catalogName || model.codexDisplayName || model.id;

export function ModelRulesView() {
  const { t } = useTranslation();
  const { runtime, perform } = useRelayState();
  const [reasoningModelId, setReasoningModelId] = useState<string | null>(null);
  // Model Rules configures the complete pool inventory. Route health and
  // cooldowns are runtime state; they must not make a member's model vanish
  // from the policy editor while the relay can still recover or adapt it.
  const models = useMemo(() => runtime ? currentPoolModelSummaries(runtime) : [],
    [runtime?.accounts, runtime?.sources, runtime?.gateway.models, runtime?.gateway.visibleModelIds, runtime?.gateway.modelCatalog]);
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
      model => contextMutations.current.has(model.id) ? undefined : model.context?.policy,
      { matches: sameModelContextPolicy },
    ));
  }, [catalogSignature]);
  const modelGroups = useMemo(
    () => groupModelSummaries(orderedModels, runtime?.accounts ?? []),
    [orderedModels, runtime?.accounts],
  );
  const toggleModel = useRowAction((model: ModelSummary) => {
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
  });
  const setModelSpeed = useRowAction((model: ModelSummary, nextTier: DefaultServiceTier) => {
    setPendingSpeed((previous) => ({ ...previous, [model.id]: nextTier }));
    void perform(`model-speed-${model.id}`, () => relayCommands.setModelServiceTier(model.id, nextTier),
      "feedback.saved", { backgroundRefresh: true, uiLock: false },
    ).then((ok) => {
      if (!ok) setPendingSpeed((previous) => clearPendingValues(previous, [model.id], nextTier));
    });
  });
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
  const setModelContext = useRowAction((model: ModelSummary, nextPolicy: ModelContextPolicy) => {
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
        const saved = latestModelsRef.current.find((item) => item.id === model.id)?.context?.policy;
        if (!lastSaved || sameModelContextPolicy(saved, submitted)) {
          setPendingContext((previous) => clearPendingValues(previous, [model.id], submitted, sameModelContextPolicy));
        }
      }
    })();
  });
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
                return <tr
                  key={model.id}
                  data-model-id={model.id}
                  data-enabled={enabled ? "true" : "false"}
                  className={isDragging("model", model.id) ? "model-dragging" : undefined}
                  {...dragRowProps("model", model.id)}
                >
                  <ModelRuleCells model={model} enabled={enabled} speed={pendingSpeed[model.id]}
                    context={pendingContext[model.id]} resetRevision={contextReset[model.id] ?? 0}
                    toggle={toggleModel} setSpeed={setModelSpeed} setContext={setModelContext}
                    showReasoning={setReasoningModelId} />
                </tr>;
              })}
            </tbody>;
          })}
        </table>
      </div>
    </section>
    {reasoningModel && <ModelReasoningDialog key={reasoningModel.id} model={reasoningModel} onClose={() => setReasoningModelId(null)} />}
  </>;
}

const ModelRuleCells = memo(function ModelRuleCells({
  model, enabled, speed, context, resetRevision, toggle, setSpeed, setContext, showReasoning,
}: {
  model: ModelSummary;
  enabled: boolean;
  speed: DefaultServiceTier | undefined;
  context: ModelContextPolicy | undefined;
  resetRevision: number;
  toggle: (model: ModelSummary) => void;
  setSpeed: (model: ModelSummary, value: DefaultServiceTier) => void;
  setContext: (model: ModelSummary, value: ModelContextPolicy) => void;
  showReasoning: (id: string) => void;
}) {
  const { t } = useTranslation();
  const displayName = modelTitle(model);
  const dragLabel = t("models.dragModel", { model: displayName });
  const tiers = modelSpeedTiers(model);
  const levels = modelShowsReasoningControl(model);
  const requested = speed ?? model.speedTier ?? "standard";
  const canEditSpeed = model.speedSupported === true && model.speedConfigurable === true && tiers.length > 1;
  return <>
    <td data-column="model">
      <button className="model-rule-drag-handle" type="button" aria-label={dragLabel} data-relay-tooltip={dragLabel}>
        <GripVertical aria-hidden />
      </button>
      <div className="model-rule-identity"><strong data-relay-tooltip={displayName}>{displayName}</strong></div>
    </td>
    <td data-column="actions"><div className="model-rule-actions">
      {canEditSpeed && <div className="model-rule-setting" data-setting="speed">
        <PoolSpeedControl className="model-speed-toggle" iconsOnly modelId={model.id}
          value={tiers.includes(requested) ? requested : tiers[0] ?? "standard"} tiers={tiers} disabled={false}
          saving={speed !== undefined && speed !== model.speedTier} onChange={next => setSpeed(model, next)} />
      </div>}
      {model.context && <div className="model-rule-setting" data-setting="context">
        <PoolContextControl className="model-context-toggle" value={context ?? model.context.policy}
          limits={model.context.limits} origin={model.context.origin} resetRevision={resetRevision} disabled={false}
          saving={context !== undefined && !sameModelContextPolicy(context, model.context.policy)}
          onChange={next => setContext(model, next)} />
      </div>}
      {(levels || (model.hasApiSource && !isImageGenerationModel(model))) &&
        <div className="model-rule-setting" data-setting={levels ? "reasoning" : "profile"}>
        <IconButton data-model-reasoning-edit={levels ? model.id : undefined} data-model-profile-edit={levels ? undefined : model.id}
          label={levels ? t(model.reasoningConfigurable ? "models.editReasoning" : "models.viewReasoning", { model: model.id })
            : `${t("models.profile.title")}: ${model.id}`}
          icon={<BrainCircuit aria-hidden />} onClick={() => showReasoning(model.id)} />
      </div>}
      <div className="model-rule-setting" data-setting="enabled">
        <ToggleSwitch data-model-toggle={model.id} label={t(enabled ? "models.disable" : "models.enable", { model: model.id })}
          className="model-toggle" checked={enabled} onChange={() => toggle(model)} />
      </div>
    </div></td>
  </>;
}, (a, b) => sameRowProps(a, b, ["model", "context"]));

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
    onMove: (item, x, y) => hoverTarget(item, targetAt(item, x, y)),
    onDrop: (item, x, y) => dropOnTarget(item, targetAt(item, x, y)),
    onCancel: clearDrag,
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
  const [profile, setProfile] = useState(!supportedLevels.length);
  const title = modelTitle(model);
  const editable = Boolean(model.reasoningConfigurable);
  const saved = normalizeReasoningSelection(supportedLevels, model.reasoningAllowedLevels ?? model.reasoningLevels ?? []);
  const [allowedLevels, setAllowedLevels] = useState(saved);
  const allowedLevelsRef = useRef(allowedLevels);
  const mutationLock = useRef(false);
  const queuedLevels = useRef<string[] | null>(null);
  const operation = `model-reasoning-${model.id}`;
  const label = (level: string) => t(`usage.reasoningEfforts.${level}`, { defaultValue: formatReasoningEffort(level) });
  const updateAllowedLevels = (updatedLevels: string[]) => {
    allowedLevelsRef.current = updatedLevels;
    setAllowedLevels(updatedLevels);
  };
  const snapshotSelection = JSON.stringify([supportedLevels, saved]);
  useEffect(() => {
    // Follow metadata refreshes without replacing an in-flight optimistic edit.
    if (mutationLock.current || queuedLevels.current) return;
    updateAllowedLevels(saved);
  }, [snapshotSelection]);
  const toggleAllowedLevel = async (level: string) => {
    let confirmed = allowedLevelsRef.current;
    const normalized = toggleReasoningLevel(supportedLevels, confirmed, level);
    updateAllowedLevels(normalized);
    queuedLevels.current = normalized;
    if (mutationLock.current) return;
    // A second click while saving replaces the pending selection, not the
    // last confirmed one. Keep the lock until the entire burst is committed.
    mutationLock.current = true;
    try {
      while (queuedLevels.current) {
        const next = queuedLevels.current;
        queuedLevels.current = null;
        const ok = await perform(operation, () => relayCommands.setModelReasoning(model.id, next),
          "feedback.saved", { backgroundRefresh: true, uiLock: false });
        if (ok) confirmed = next;
        else if (!queuedLevels.current) updateAllowedLevels(confirmed);
      }
    } finally {
      mutationLock.current = false;
    }
  };
  if (profile) return <ModelProfileDialog modelId={model.id} title={title} levelLabel={label} onClose={onClose} />;
  return <Dialog className="model-reasoning-dialog" title={t("models.reasoningTitle")} onClose={onClose}>
    <div className="model-reasoning-form">
      <strong className="model-reasoning-model" data-relay-tooltip={title}>{title}</strong>
      <div className="model-reasoning-options" role="group" aria-label={t("models.reasoningTitle")}>
        {supportedLevels.map((level) => <button
          key={level}
          type="button"
          role="checkbox"
          aria-checked={allowedLevels.includes(level)}
          className={allowedLevels.includes(level) ? "relay-button primary" : "relay-button"}
          disabled={!editable}
          onClick={() => void toggleAllowedLevel(level)}
        ><span>{label(level)}</span></button>)}
      </div>
      {model.hasApiSource && <Button variant="ghost" data-model-profile-edit={model.id} onClick={() => setProfile(true)}>
        {t("models.profile.title")}
      </Button>}
    </div>
  </Dialog>;
}
