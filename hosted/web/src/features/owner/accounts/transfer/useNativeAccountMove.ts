import { useCallback, useEffect, useRef, useState } from "react";
import { accountMoveError, type AccountMoveError } from "@shared/accounts/transfer/accountMove";
import type { LocalAccount } from "@/api/accounts/localAccounts";
import { desktopAppearance } from "@/components/desktopAppearance";

type Selection = { id: string; revision: string };
type Command = { kind: "account-move"; selection: Selection[] }
  | { kind: "account-move-status" | "account-move-resume" };
type MoveHost = EventTarget & { postMessage(command: Command & { id: string }): void };
type MoveReply = { kind: "account-move-result"; id: string; pending: boolean; error: AccountMoveError | null };

function nativeMoveHost() {
  if (desktopAppearance?.integrated !== true || desktopAppearance.nativeAccountMove !== 1) return;
  return (window as Window & { chrome?: { webview?: MoveHost } }).chrome?.webview;
}

function send(host: MoveHost, command: Command) {
  const id = crypto.randomUUID();
  return new Promise<boolean>((resolve, reject) => {
    function finish() {
      window.clearTimeout(timeout);
      host.removeEventListener("message", receive);
    }
    function receive(event: Event) {
      const reply = (event as MessageEvent<MoveReply>).data;
      if (reply?.kind !== "account-move-result" || reply.id !== id) return;
      finish();
      if (reply.error !== null || typeof reply.pending !== "boolean") reject(accountMoveError(reply.error));
      else resolve(reply.pending);
    }
    const timeout = window.setTimeout(() => {
      finish();
      reject("account_move_unavailable");
    }, command.kind === "account-move-status" ? 15_000 : 55_000);
    host.addEventListener("message", receive);
    try { host.postMessage({ ...command, id }); } catch {
      finish();
      reject("account_move_unavailable");
    }
  });
}

export function useNativeAccountMove(refresh: () => void, enabled: boolean) {
  const host = enabled ? nativeMoveHost() : undefined;
  const [state, setState] = useState<"ready" | "pending">();
  const [moving, setMoving] = useState(false);
  const [error, setError] = useState<AccountMoveError>();
  const revision = useRef(0);
  const submitting = useRef(false);
  const reload = useCallback(async () => {
    if (!host) return;
    const ticket = ++revision.current;
    try {
      const pending = await send(host, { kind: "account-move-status" });
      if (ticket === revision.current) setState(pending ? "pending" : "ready");
    } catch {
      if (ticket === revision.current) setState(undefined);
    }
  }, [host]);
  useEffect(() => {
    if (!host) return;
    function updated(event: Event) {
      const kind = (event as MessageEvent<{ kind?: string }>).data?.kind;
      if (kind === "account-move-updated") refresh();
      if (kind === "account-move-ready" || kind === "account-move-updated") void reload();
    }
    const focus = () => void reload();
    void reload();
    host.addEventListener("message", updated);
    window.addEventListener("focus", focus);
    return () => {
      revision.current++;
      host.removeEventListener("message", updated);
      window.removeEventListener("focus", focus);
    };
  }, [host, refresh, reload]);
  async function move(accounts: readonly LocalAccount[]) {
    if (!host || submitting.current || (accounts.length ? state !== "ready" : state !== "pending")) return false;
    submitting.current = true;
    setMoving(true);
    setError(undefined);
    try {
      await send(host, accounts.length ? {
        kind: "account-move",
        selection: accounts.map(account => ({ id: account.id, revision: account.trash_revision ?? account.revision })),
      } : { kind: "account-move-resume" });
      return true;
    } catch (error) {
      setError(accountMoveError(error));
      return false;
    } finally {
      submitting.current = false;
      setMoving(false);
      refresh();
      void reload();
    }
  }
  return { available: !!host && state === "ready", pending: !!host && state === "pending", moving, error, move };
}
