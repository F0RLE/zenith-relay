import { desktopAppearance } from "../components/desktopAppearance";

export type TrustedDesktopGrant = { id: string; public_key: string; verified_sign_in?: boolean };
type Access = { installation: string; strict: boolean; grants: TrustedDesktopGrant[] };
type Policy = Access & { current?: TrustedDesktopGrant };
type Host = EventTarget & { postMessage(message: object): void };
const idPattern = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const publicKey = /^[0-9a-f]{64}$/;
let policy: Policy | undefined;
let generation = 0;
let blocked = false;

export function invalidateDesktopAccess() {
  generation++;
  policy = undefined;
  blocked = true;
}

export function authorizationHost() {
  if (!desktopAppearance?.integrated || desktopAppearance.desktopAuthorization !== 1) return;
  return (window as Window & { chrome?: { webview?: Host } }).chrome?.webview;
}

function native(message: object, timeout: number) {
  const host = authorizationHost();
  if (!host) return Promise.resolve(undefined);
  const id = crypto.randomUUID();
  return new Promise<string | undefined>(resolve => {
    const done = (value?: string) => {
      host.removeEventListener("message", receive);
      window.clearTimeout(timer);
      resolve(value);
    };
    const receive = (event: Event) => {
      const data = (event as MessageEvent).data;
      if (data?.kind === "desktop-auth-result" && data.id === id)
        done(typeof data.value === "string" ? data.value : undefined);
    };
    const timer = window.setTimeout(() => done(), timeout);
    host.addEventListener("message", receive);
    try { host.postMessage({ ...message, id }); } catch { done(); }
  });
}

export async function installationKey(installation: string, create: boolean) {
  const value = await native({ kind: "desktop-auth-key", installation, create }, create ? 60000 : 2000);
  return value && publicKey.test(value) ? value : undefined;
}

// This projection only controls presentation. It is never a credential.
export async function readDesktopAccess(value: unknown, signal?: AbortSignal) {
  const revision = ++generation;
  if (signal?.aborted) return;
  if (value === undefined) {
    // Pre-upgrade server only. Missing data cannot downgrade a strict policy.
    if (policy?.strict || blocked) {
      invalidateDesktopAccess();
      throw new Error("Missing desktop policy");
    }
    policy = undefined;
    return;
  }
  const data = value as Access;
  if (!data || typeof data.strict !== "boolean" || !idPattern.test(data.installation) ||
    !Array.isArray(data.grants) || data.grants.length > 16 ||
    data.grants.some(g => !g || !idPattern.test(g.id) || !publicKey.test(g.public_key)
      || (g.verified_sign_in !== undefined && typeof g.verified_sign_in !== "boolean"))) {
    invalidateDesktopAccess();
    throw new Error("Invalid desktop policy");
  }
  if (policy?.installation !== data.installation || data.strict || policy.current) {
    policy = undefined;
    blocked = true;
  }
  const key = data.grants.length ? await installationKey(data.installation, false) : undefined;
  if (revision !== generation || signal?.aborted) return;
  const current = data.grants.find(g => g.public_key === key);
  policy = { installation: data.installation, strict: data.strict, grants: data.grants, ...(current && { current }) };
  blocked = false;
  return policy;
}

export const desktopAccess = () => policy;
export const privateSignIn = () => blocked || !!(policy?.strict || policy?.current);
export const canUseCredentials = () => !blocked && (!policy?.strict || !!policy.current);

export function protectedAction(path: string, init: RequestInit) {
  if (init.method === "PATCH") return /^admin\/local-accounts\/[^/]+\/notes$/.test(path);
  if (init.method !== "POST") return false;
  if (/^admin\/local-accounts\/[^/]+\/settings$/.test(path)) {
    if (typeof init.body !== "string") return true;
    const action = JSON.parse(init.body);
    return action.action === "proxy" && action.url != null;
  }
  return /^admin\/(?:desktop-auth\/enable\/options|connections\/(?:intake|[^/]+\/configuration)|proxies\/import|local-accounts\/(?:sign-in(?:\/[^/]+\/callback)?|[^/]+\/notes|import(?:\/[^/]+)?|export))$/.test(path);
}

// No protected request has been sent if approval itself failed. A lost
// response after dispatch must instead be reconciled with the server.
export class DesktopApprovalError extends Error {}
type IssueChallenge = (intent: object, csrf: string) => Promise<Record<string, unknown>>;

export async function approveRequest(path: string, init: RequestInit, headers: Headers, issue: IssueChallenge) {
  if (!privateSignIn() || !protectedAction(path, init)) return init;
  try {
    return await signedRequest(path, init, headers, issue);
  } catch (cause) {
    init.signal?.throwIfAborted();
    throw new DesktopApprovalError("Desktop approval unavailable", { cause });
  }
}

async function signedRequest(path: string, init: RequestInit, headers: Headers, issue: IssueChallenge) {
  const snapshot = policy;
  const csrf = headers.get("X-Relay-CSRF");
  if (!snapshot?.current || !csrf) throw new Error("Trusted Desktop required");
  // Serialize FormData once so the signed boundary matches the bytes sent.
  const serialized = new Response(init.body);
  const body = await serialized.arrayBuffer();
  if (init.body instanceof FormData) headers.set("Content-Type", serialized.headers.get("Content-Type")!);
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", body));
  const intent = { installation: snapshot.installation, grant: snapshot.current.id,
    method: init.method, path, body_sha256: Array.from(hash, b => b.toString(16).padStart(2, "0")).join("") };
  init.signal?.throwIfAborted();
  const challenge = await issue(intent, csrf);
  if (challenge.origin !== location.origin || typeof challenge.id !== "string" || !idPattern.test(challenge.id)
    || Object.entries(intent).some(([key, value]) => challenge[key] !== value)) throw new Error("Invalid approval");
  init.signal?.throwIfAborted();
  const signature = await native({ kind: "desktop-auth-approve", challenge }, 60000);
  init.signal?.throwIfAborted();
  if (!signature || !/^[0-9a-f]{128}$/.test(signature) || policy?.current?.id !== snapshot.current.id
    || policy.installation !== snapshot.installation || policy !== snapshot) throw new Error("Approval unavailable");
  headers.set("X-Relay-Challenge", challenge.id);
  headers.set("X-Relay-Signature", signature);
  return { ...init, body };
}
