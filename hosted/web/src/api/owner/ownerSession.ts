import { ControlError, control as request, controlResponse, isUuid, record } from "../control";
import { canUseCredentials, invalidateDesktopAccess, readDesktopAccess } from "../desktopAuthorization";
export { ControlError as OwnerApiError } from "../control";

export class OwnerConfirmationCancelled extends Error {}

const confirmationMessages = {
  owner_confirmation_expired: "ownerConfirmation.expired",
  owner_recent_sign_in_required: "ownerConfirmation.signInRequired",
  owner_totp_expired: "ownerTotp.settingsExpired",
  owner_totp_rate_limited: "ownerTotp.limited",
} as const;

export function ownerConfirmationMessage(error: unknown) {
  if (error instanceof ControlError && error.code && Object.hasOwn(confirmationMessages, error.code))
    return confirmationMessages[error.code as keyof typeof confirmationMessages];
}

export type OwnerConfirmationPrompt =
  | { method: "totp"; verify: (code: string) => Promise<void> }
  | { method: "sign-in"; different: boolean };
type Prompt = (request: OwnerConfirmationPrompt) => Promise<void>;
let prompt: Prompt | undefined;

export function bindOwnerConfirmation(next: Prompt) {
  prompt = next;
  return () => { if (prompt === next) prompt = undefined; };
}

export async function withOwnerSignIn<T>(action: () => Promise<T>) {
  try { return await action(); }
  catch (error) {
    if (prompt && error instanceof ControlError &&
      (error.code === "owner_recent_sign_in_required" || error.code === "different_passkey_required")) {
      await prompt({ method: "sign-in", different: error.code === "different_passkey_required" });
      throw new OwnerConfirmationCancelled();
    }
    throw error;
  }
}

export function isServiceMode(v: unknown): v is "setup" | "maintenance" | "qualification" {
  return v === "setup" || v === "maintenance" || v === "qualification";
}

export type OwnerSessionWindow = { idleUntil: number; absoluteUntil: number };

function sessionWindow(value: unknown, requestedAt: number): OwnerSessionWindow {
  const duration = (v: unknown, max: number): v is number => typeof v === "number" && Number.isInteger(v) && v > 0 && v <= max;
  if (!record(value) || !duration(value.idle_remaining_ms, 1_200_000) || !duration(value.absolute_remaining_ms, 28_800_000))
    throw new Error("Invalid owner session window");
  // A slow response or suspended tab must not move the estimated cutoff later.
  return { idleUntil: requestedAt + value.idle_remaining_ms, absoluteUntil: requestedAt + value.absolute_remaining_ms };
}

export async function readOwnerOverview(signal: AbortSignal) {
  const requestedAt = Date.now();
  const data = await request("admin/overview", { signal });
  const methods = data.connection_methods;
  if (!isServiceMode(data.service_mode) || typeof data.csrf_token !== "string" || !/^[a-f0-9]{64}$/.test(data.csrf_token)
    || !Array.isArray(methods) || methods.length > 1 || methods.some(method => method !== "api_key")
    || (data.runtime_workspace !== undefined && typeof data.runtime_workspace !== "boolean")
    || (data.local_account_workspace !== undefined && typeof data.local_account_workspace !== "boolean")
    || (data.server_account_supply !== undefined && typeof data.server_account_supply !== "boolean")
    || (data.server_account_supply === true && data.local_account_workspace === true)
    || (data.source_catalog_refresh !== undefined && typeof data.source_catalog_refresh !== "boolean")) {
    throw new Error("Invalid owner overview");
  }
  await readDesktopAccess(data.desktop_auth, signal);
  const connectionMethods: "api_key"[] = methods.length === 1 && canUseCredentials() ? ["api_key"] : [];
  return { mode: data.service_mode, csrf: data.csrf_token, connectionMethods,
    runtimeWorkspace: data.runtime_workspace === true,
    localAccountWorkspace: data.local_account_workspace === true || data.server_account_supply === true,
    serverAccountSupply: data.server_account_supply === true,
    sourceCatalogRefresh: data.source_catalog_refresh === true, sessionWindow: sessionWindow(data.session_window, requestedAt) } as const;
}

export async function markOwnerActivity(csrf: string, signal: AbortSignal) {
  const requestedAt = Date.now();
  const data = await request("auth/admin/activity", { method: "POST", headers: { "X-Relay-CSRF": csrf }, signal });
  return sessionWindow(data.session_window, requestedAt);
}

export async function changeCustomerAccess(csrf: string, operation: string, revision: string, ids: string[], pause: boolean, runtime = false) {
  await confirmOwnerAction("admin/operations/service/transitions", csrf, {
    operation_id: operation, expected_revision: revision, candidate_ids: ids,
    target: pause ? "maintenance" : "qualification",
    reason_code: runtime ? (pause ? "pause_runtime" : "resume_runtime") : (pause ? "pause_customer_access" : "verify_customer_access"),
  });
}

export function confirmPaymentAction<T extends { operation_id: string }>(path: string, csrf: string, command: T) {
  return confirmOwnerAction(path, csrf, command, "admin/payments/confirmations");
}

export function confirmDesktopAction<T extends { operation_id: string }>(path: string, csrf: string, command: T) {
  return confirmOwnerAction(path, csrf, command, "admin/desktop/confirmations");
}

function operationApplied(data: Record<string, unknown>, id: string) {
  return data.applied === true && data.operation_id === id;
}

export async function confirmOwnerAction<T extends { operation_id: string }>(path: string, csrf: string, command: T, verify = path) {
  await confirmWithOwner(path, csrf, command, verify, data =>
    operationApplied(data, command.operation_id) ? true : undefined);
}

export async function postOwnerOperation<T extends { operation_id: string }>(path: string, csrf: string, command: T) {
  const data = await postOwnerJson(path, csrf, command);
  if (!operationApplied(data, command.operation_id)) throw new Error("Operation not acknowledged");
}

export function postOwnerJson(path: string, csrf: string, body: unknown) {
  return request(path, {
    method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: JSON.stringify(body),
  });
}

export async function confirmWithOwner<R>(path: string, csrf: string, command: object, verify: string,
  receipt: (data: Record<string, unknown>) => R | undefined) {
  const post = (route: string, body: unknown) => postOwnerJson(route, csrf, body);
  const start = await withOwnerSignIn(() => post(`${path}/options`, command));
  const prior = receipt(start);
  if (prior !== undefined) return prior;
  const id = start.confirmation_id;
  if (!isUuid(id) || (start.method !== "totp" && start.method !== "recent_verification"))
    throw new Error("Invalid confirmation options");
  const apply = async (body: object) => {
    const acknowledged = receipt(await post(`${verify}/${id}/verify`, body));
    if (acknowledged === undefined) throw new Error("Operation not acknowledged");
    return acknowledged;
  };
  if (start.method === "recent_verification") return withOwnerSignIn(() => apply({}));
  const confirm = prompt;
  if (!confirm) throw new Error("Owner code prompt unavailable");
  let acknowledged: R | undefined;
  await withOwnerSignIn(() => confirm({ method: "totp", verify: async code => { acknowledged = await apply({ code }); } }));
  if (acknowledged === undefined) throw new Error("Operation not acknowledged");
  return acknowledged;
}

function assertionOptions(pk: unknown): PublicKeyCredentialRequestOptionsJSON {
  if (!record(pk) || typeof pk.challenge !== "string" || pk.userVerification !== "required")
    throw new Error("Invalid passkey options");
  return { ...pk, challenge: pk.challenge, userVerification: pk.userVerification };
}

export function supportsOwnerPasskey() {
  return window.isSecureContext && typeof PublicKeyCredential !== "undefined"
    && typeof PublicKeyCredential.parseRequestOptionsFromJSON === "function";
}

export async function getAssertion(options: PublicKeyCredentialRequestOptionsJSON) {
  const key = await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options) });
  if (!(key instanceof PublicKeyCredential)) throw new Error("No passkey assertion");
  return key.toJSON();
}

export async function createPasskey(options: PublicKeyCredentialCreationOptionsJSON) {
  const key = await navigator.credentials.create({ publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options) });
  if (!(key instanceof PublicKeyCredential)) throw new Error("No passkey");
  return key.toJSON();
}

export async function signInOwner(assert: (options: PublicKeyCredentialRequestOptionsJSON) => Promise<unknown> = getAssertion) {
  const options = await request("auth/admin/sign-in/options", { method: "POST" });
  const proof = await assert(assertionOptions(options.publicKey));
  const data = await request("auth/admin/sign-in/verify", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(proof),
  });
  if (data.signed_in === true && data.second_factor_required === undefined) return "signed-in";
  if (data.second_factor_required === true && data.signed_in === undefined) return "code";
  throw new Error("Sign-in not confirmed");
}

export async function verifyOwnerCode(code: string) {
  const data = await request("auth/admin/second-factor/verify", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ code }),
  });
  if (data.signed_in !== true || data.second_factor_required !== undefined) throw new Error("Sign-in not confirmed");
}

export function cancelOwnerCode() {
  return controlResponse("auth/admin/second-factor/cancel", { method: "POST" });
}

export async function signOutOwner(csrf: string) {
  invalidateDesktopAccess();
  const data = await request("auth/admin/logout", { method: "POST", headers: { "X-Relay-CSRF": csrf } });
  if (data.signed_out !== true) throw new Error("Sign-out not confirmed");
}
