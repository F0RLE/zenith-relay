import { useCallback, useEffect, useRef, useState } from "react";
import { relayCommands } from "../api/commands";
import { createSignInNotesDraft } from "../accountLoginDraft";
import type { OAuthClientKind, OAuthCompletion, OAuthFlow, OAuthFlowEvent } from "../api/types";
import { useRelayState } from "../state/RelayStateProvider";
import { sanitizeFeedbackError } from "../state/feedback";
import { OPERATION_CANCELLED } from "../state/relayOperationModel";
import { applyOAuthFlowEvent } from "../oauthFlowEvent";

export type SignInAttempt = OAuthFlow & {
  completionError?: { code: string; reason: string | undefined; status: number | undefined };
};

export function useOAuthSignIn(onComplete: (result: OAuthCompletion) => void | Promise<void>) {
  const { perform } = useRelayState();
  const [flow, setFlow] = useState<SignInAttempt | null>(null);
  const [starting, setStarting] = useState(false);
  const flowRef = useRef<SignInAttempt | null>(null);
  const listenerRef = useRef<ReturnType<typeof relayCommands.onOAuthStatus> | null>(null);
  const handlerRef = useRef<(event: OAuthFlowEvent) => void>(() => undefined);
  const earlyEventsRef = useRef(new Map<string, OAuthFlowEvent>());
  const onCompleteRef = useRef(onComplete);
  const startingRef = useRef(false);
  const completingRef = useRef(false);
  const mountedRef = useRef(true);
  const lifecycleRef = useRef(0);
  const [loginDraft] = useState(() => createSignInNotesDraft(relayCommands));
  onCompleteRef.current = onComplete;

  const finish = useCallback(async (loginId: string) => {
    if (!mountedRef.current || completingRef.current || flowRef.current?.loginId !== loginId) return;
    const lifecycle = lifecycleRef.current;
    let saved = false;
    let completionError: SignInAttempt["completionError"];
    completingRef.current = true;
    try {
      await perform(
        "oauth-complete",
        async () => {
          let completed: OAuthCompletion;
          const notes = await loginDraft.forCompletion();
          try {
            completed = await relayCommands.completeOAuth(loginId, notes.revision);
          } catch (error) {
            const { code, reason, status } = sanitizeFeedbackError(error);
            // Suppress a second notification only for failures covered by
            // the dialog. Storage, recovery and post-save errors stay global.
            completionError = { code, reason, status };
            if (reason === "card_identity_unconfirmed" || (code === "invalid_state"
              && (status || flowRef.current?.diagnostic?.stage === "token_exchange"))) return OPERATION_CANCELLED;
            throw error;
          }
          saved = true;
          loginDraft.detach();
          // Link a route before the snapshot can filter or unmount its original card.
          try {
            await onCompleteRef.current(completed);
          } catch (cause) {
            const error = sanitizeFeedbackError(cause);
            throw { ...error, code: "account_saved_link_failed", reason: error.reason ?? error.code };
          }
          if (notes.failed || completed.notesSaveFailed) throw { code: "account_saved_notes_failed" };
          return undefined;
        },
        "feedback.accountAdded", { backgroundRefresh: true, refreshOnError: true },
      );
    } catch {
      // A post-save failure cannot undo the completed login or consume it again.
    } finally {
      completingRef.current = false;
      const activeFlow = flowRef.current;
      if (mountedRef.current && lifecycleRef.current === lifecycle && activeFlow?.loginId === loginId) {
        // A saved login closes even when linking fails; its error remains visible.
        // Only a failed save leaves the sign-in flow open for recovery.
        const nextFlow = saved ? null : { ...activeFlow, status: "failed" as const, ...(completionError && { completionError }) };
        flowRef.current = nextFlow;
        setFlow(nextFlow);
      }
    }
  }, [loginDraft, perform]);

  handlerRef.current = (event) => {
    if (!mountedRef.current) return;
    if (startingRef.current) {
      const previous = earlyEventsRef.current.get(event.loginId);
      earlyEventsRef.current.set(event.loginId, previous ? applyOAuthFlowEvent(previous, event) : event);
      return;
    }
    const activeFlow = flowRef.current;
    if (!activeFlow || activeFlow.loginId !== event.loginId) return;
    const updated = applyOAuthFlowEvent(activeFlow, event);
    flowRef.current = updated;
    setFlow(updated);
    if (activeFlow.status !== "callback_received" && updated.status === "callback_received") void finish(event.loginId);
  };

  const start = useCallback(async (openWindow = true, accountId?: string, proxyId?: string, clientKind?: OAuthClientKind, automaticLogin = false, routeAccountId?: string, quotaOwner?: string) => {
    if (!mountedRef.current || startingRef.current || completingRef.current || flowRef.current?.status === "callback_received") return;
    const lifecycle = lifecycleRef.current;
    const isCurrent = () => mountedRef.current && lifecycleRef.current === lifecycle;
    const previous = flowRef.current;
    if (accountId || routeAccountId || quotaOwner) loginDraft.detach();
    let previousCancelled = false;
    earlyEventsRef.current.clear();
    startingRef.current = true;
    setStarting(true);
    let started: OAuthFlow | undefined;
    try {
      await perform(
        "oauth-start",
        async () => {
          listenerRef.current ??= relayCommands.onOAuthStatus((event) => handlerRef.current(event)).catch((error) => {
            listenerRef.current = null;
            throw error;
          });
          await listenerRef.current;
          if (!isCurrent()) return;
          if (previous) {
            await relayCommands.cancelOAuth(previous.loginId);
            previousCancelled = true;
            flowRef.current = null;
          }
          if (!isCurrent()) return;
          const issued = await relayCommands.startOAuth(openWindow, accountId, proxyId, clientKind, automaticLogin, routeAccountId, true, quotaOwner);
          started = automaticLogin ? { ...issued, automaticLogin: issued.automaticLogin ?? true } : issued;
        },
        undefined, { backgroundRefresh: true },
      );
    } catch {
      // Retain an issued attempt even if renderer feedback fails afterwards.
    } finally {
      startingRef.current = false;
      if (mountedRef.current) setStarting(false);
    }
    const earlyEvents = earlyEventsRef.current;
    earlyEventsRef.current = new Map();
    if (!started) {
      if (previous && previousCancelled && isCurrent()) {
        // The previous flow has already been cancelled, so do not present it
        // as usable again. Keep the shell mounted with an explicit failure.
        setFlow({ ...previous, status: "failed" });
      } else if (previous && isCurrent()) {
        const earlyEvent = earlyEvents.get(previous.loginId);
        if (earlyEvent) handlerRef.current(earlyEvent);
      }
      return;
    }
    if (!isCurrent()) {
      await relayCommands.cancelOAuth(started.loginId).catch(() => undefined);
      return;
    }
    const startedFlow = { ...started, ...earlyEvents.get(started.loginId) };
    flowRef.current = startedFlow;
    setFlow(startedFlow);
    if (startedFlow.status === "callback_received") void finish(startedFlow.loginId);
    return startedFlow;
  }, [finish, loginDraft, perform]);

  const cancel = useCallback((keepDraft = false, denied?: OAuthFlow) => {
    if (completingRef.current) return false;
    const activeFlow = flowRef.current;
    if (denied && (denied !== activeFlow || !denied.signInPage?.issue
      || denied.status !== "pending" || denied.expiresAtMs <= Date.now())) return false;
    lifecycleRef.current += 1;
    if (!keepDraft) loginDraft.detach();
    flowRef.current = null;
    if (mountedRef.current) setFlow(null);
    if (activeFlow) {
      // Only the explicitly selected grant, never the card's group or its notes source.
      const trashAccountId = denied?.targetAccountId;
      void perform("oauth-cancel", () => relayCommands.cancelOAuth(activeFlow.loginId),
        trashAccountId ? "trash.movedOne" : undefined, trashAccountId ? {
          afterWork: () => relayCommands.trashAccounts([trashAccountId]),
          afterWorkFailureKey: "trash.moveFailed",
          refreshOnError: true, backgroundRefresh: true,
        } : undefined);
    }
    return true;
  }, [loginDraft, perform]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      lifecycleRef.current += 1;
      loginDraft.detach();
      const listener = listenerRef.current;
      listenerRef.current = null;
      if (listener) void listener.then((unlisten) => unlisten()).catch(() => undefined);
      const activeFlow = flowRef.current;
      flowRef.current = null;
      if (activeFlow && !completingRef.current) {
        void relayCommands.cancelOAuth(activeFlow.loginId).catch(() => undefined);
      }
    };
  }, [loginDraft]);

  return { flow, starting, start, cancel, loginDraft };
}
