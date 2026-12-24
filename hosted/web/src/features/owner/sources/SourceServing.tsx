import { createContext, useContext, useRef, useState, type ReactNode } from "react";
import { changeSourceServing, checkSourceServing, type SavedSource, type Serving, type ServingChange } from "@/api/connections/connections";
import { ControlError } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { changeFailure } from "@/features/changeFailure";
import { useWorkspaceFeedback, WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import type { MessageKey } from "@/i18n/types";
import { forgetReadsWithPrefix, useWorkspaceReads } from "@/features/app/WorkspaceReads";
import { pendingSourceServing, rememberSourceServing } from "./sourceServingRecovery";

export type ServingAction = ServingChange["action"];
export type PoolServingAction = Extract<ServingAction, "pause" | "resume" | "park">;
type Reviewed = Extract<ServingAction, "park" | "trash" | "restore" | "remove">;
type SourceIdentity = Pick<SavedSource, "id" | "label">;
type ServingTarget = SourceIdentity & Pick<SavedSource, "serving">;
type Target = { source: SourceIdentity; command: ServingChange; applied?: (id: string) => void };
type Pending = Target & { phase: "sending" | "lookup" | "retry" };
type Feedback = { key: MessageKey; source: SourceIdentity; cause: unknown; partial: boolean };
export const servingLabels = {
  pause: "connections.pause", resume: "connections.resume", park: "connections.removeFromPool",
  trash: "connections.moveToTrash", restore: "connections.restoreOutsidePool", remove: "sourceServing.remove",
} as const satisfies Record<ServingAction, MessageKey>;
const consequences = {
  park: "sourceServing.parkEffect", trash: "sourceServing.trashEffect", restore: "sourceServing.restoreEffect",
  remove: "sourceServing.removeEffect",
} as const satisfies Record<Reviewed, MessageKey>;
const confirmLabels = {
  park: "sourceServing.confirmPark", trash: "sourceServing.confirmTrash", restore: "sourceServing.confirmRestore",
  remove: "sourceServing.confirmRemove",
} as const satisfies Record<Reviewed, MessageKey>;

export function SourceServingStatus({ view, member = view.in_pool }: { view: Serving; member?: boolean }) {
  const { t } = useLocale();
  const membership = view.state === "trashed" ? "connections.inTrash" :
    member ? "connections.inPool" : "connections.outsidePool";
  return <span className="source-state" role="status">
    {t(membership)}
    {(view.draining || view.state === "paused") && <>
      <span aria-hidden="true"> · </span>{t(view.draining ? "sourceServing.draining" : "connections.paused")}
    </>}
  </span>;
}

function useServingCommands(csrf: string, scope: string | undefined) {
  const reads = useWorkspaceReads();
  const { t } = useLocale();
  const { success } = useWorkspaceFeedback();
  const [pending, setPending] = useState<Pending | undefined>(() => {
    const saved = pendingSourceServing(scope);
    return saved && { ...saved, phase: "lookup" };
  });
  const [message, setMessage] = useState<Feedback>();
  const [settled, setSettled] = useState(() => ({ version: 0, revisions: new Map<string, string>() }));
  const flight = useRef<boolean | Pending>(pending ?? false);

  async function execute(targets: readonly Target[], phase?: "lookup" | "retry") {
    if (!targets.length || flight.current !== (phase ? targets[0] : false)) return 0;
    flight.current = true;
    setMessage(undefined);
    const completed = new Map<string, string>();
    let retry: Pending | undefined;
    let failure: Feedback | undefined;
    let reload = false;
    try {
      for (const target of targets) {
        const { source, command, applied } = target;
        rememberSourceServing(scope, source.id, command, true);
        setPending({ ...target, phase: "sending" });
        try {
          if (phase === "lookup") await checkSourceServing(source.id, csrf, command);
          else await changeSourceServing(source.id, csrf, command);
          completed.set(source.id, command.expected_revision);
          applied?.(source.id);
        } catch (error) {
          if (redirectOnOwnerUnauthorized(error)) break;
          const problem = { source, cause: error, partial: completed.size > 0 };
          if (phase === "lookup" && error instanceof ControlError && error.code === "source_serving_not_applied") {
            retry = { ...target, phase: "retry" };
            failure = { ...problem, key: "sourceServing.notApplied" };
          } else if (error instanceof ControlError && (error.status === 404 || error.code === "source_serving_changed"
            || error.code === "source_draining")) {
            failure = { ...problem, key: "sourceServing.changed" };
            reload = true;
          } else if (error instanceof ControlError && [400, 403, 429].includes(error.status)) {
            if (phase) retry = { ...target, phase };
            failure = { ...problem, key: changeFailure(error, "sourceServing.noReply") };
          } else {
            retry = { ...target, phase: "lookup" };
            failure = { ...problem, key: "sourceServing.noReply" };
          }
          break;
        } finally {
          if (!retry) rememberSourceServing(scope, source.id, command, false);
        }
      }
    } finally {
      if (reload || completed.size) {
        forgetReadsWithPrefix(reads, "connections:");
        reads?.delete("pool-pricing");
        setSettled(current => ({ version: current.version + 1, revisions: completed.size ? completed : current.revisions }));
      }
      flight.current = retry ?? false;
      setPending(retry);
      setMessage(failure);
      if (!failure && completed.size === targets.length) success(t("feedback.saved"));
    }
    return completed.size;
  }

  function waiting(source: ServingTarget) {
    return !!source.serving && settled.revisions.get(source.id) === source.serving.revision;
  }
  return { pending, message, execute, waiting, inventoryVersion: settled.version,
    available: () => flight.current === false, clearMessage: () => setMessage(undefined) };
}

const ServingSession = createContext<ReturnType<typeof useServingCommands> | null>(null);

export function SourceServingSession({ csrf, recoveryScope, children }: {
  csrf: string; recoveryScope: string | undefined; children: ReactNode;
}) {
  const commands = useServingCommands(csrf, recoveryScope);
  const { t } = useLocale();
  const { pending, message, execute } = commands;
  const source = pending?.source ?? message?.source;
  const key = message?.key ?? (pending?.phase === "lookup" ? "sourceServing.noReply" : undefined);
  const phase = pending?.phase;
  return <ServingSession.Provider value={commands}>
    {children}
    {key && <WorkspaceFailure
      brief={t(message?.partial ? "feedback.partial" : phase === "lookup" ? "feedback.unconfirmed" : "feedback.failedChange")}
      title={message?.partial ? t("change.partialTitle") : undefined}
      subject={source?.label ?? source?.id} message={t(key)} cause={message?.cause} keep={pending && "check"}
      action={pending && (phase === "lookup" || phase === "retry") ? {
        label: t(phase === "lookup" ? "copy.checkResult" : servingLabels[pending.command.action]),
        run: () => void execute([pending], phase),
      } : undefined} />}
    {phase === "sending" && <span className="sr-only" role="status">{t("unavailable.connecting")}</span>}
  </ServingSession.Provider>;
}

export function useSourceServingSession() {
  const commands = useContext(ServingSession);
  if (!commands) throw new Error("Source lifecycle requires an owner session");
  return commands;
}

export function useSourceServing({ sources, stale, refresh, focusTab }: {
  sources: readonly ServingTarget[]; stale: boolean; refresh: () => void; focusTab: () => void;
}) {
  const { t } = useLocale();
  const { pending, waiting, execute, available, clearMessage } = useSourceServingSession();
  const [review, setReview] = useState<{ targets: Target[]; action: Reviewed }>();
  const blocked = stale || !!pending;

  function prepareBatch(sources: readonly ServingTarget[], action: ServingAction, applied?: (id: string) => void) {
    if (blocked || review || !available() || !sources.length) return;
    const targets: Target[] = [];
    for (const source of sources) {
      if (waiting(source) || !source.serving ||
        (source.serving.draining && action !== "park" && action !== "trash")) return;
      targets.push({ source, command: { action, expected_revision: source.serving.revision, operation_id: crypto.randomUUID() },
        ...(applied && { applied }) });
    }
    return targets;
  }

  function selectMany(sources: readonly ServingTarget[], action: ServingAction, applied?: (id: string) => void) {
    const targets = prepareBatch(sources, action, applied);
    if (!targets) return;
    clearMessage();
    if (action === "pause" || action === "resume") void execute(targets);
    else setReview({ targets, action });
  }

  function select(source: ServingTarget, action: ServingAction) {
    selectMany([source], action);
  }

  function applyBatch(sources: readonly ServingTarget[], action: PoolServingAction | "restore" | "remove", applied: (id: string) => void) {
    const targets = prepareBatch(sources, action, applied);
    if (targets) return execute(targets);
  }

  const changed = review?.targets.some(({ source, command }) => {
    const current = sources.find(row => row.id === source.id)?.serving;
    return !current || current.revision !== command.expected_revision ||
      current.draining && review.action !== "park" && review.action !== "trash";
  }) ?? false;
  const first = review?.targets[0]?.source;
  const dialog = review && <ActionConfirmationDialog title={t(servingLabels[review.action])}
    subject={review.targets.length === 1 && first ? first.label ?? first.id
      : t("connections.selectedCount", { count: review.targets.length })} consequence={t(consequences[review.action])}
    confirmLabel={t(confirmLabels[review.action])} destructive={review.action === "remove"}
    blocked={blocked || changed} close={() => setReview(undefined)} confirm={() => {
      if (blocked || changed || !available()) return;
      setReview(undefined);
      void execute(review.targets);
    }} focusFallback={focusTab}>
    {changed && <FailureNotice message={t("sourceServing.changed")} />}
    {!changed && stale && <FailureNotice message={t("unavailable.server")}>
      <button type="button" className="key-button key-secondary" onClick={refresh}>{t("common.retry")}</button></FailureNotice>}
  </ActionConfirmationDialog>;
  return { select, selectMany, applyBatch, waiting, blocked, dialog };
}
