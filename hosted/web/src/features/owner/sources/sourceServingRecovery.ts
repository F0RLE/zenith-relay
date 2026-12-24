import { servingActions, type ServingChange } from "@/api/connections/connections";
import { isNonNilUuid } from "@/api/control";
import { maxI64, parseNonnegativeI64 } from "@/api/wireDecimal";

const storageKey = "relay.owner.sourceServing";

export async function sourceServingRecoveryScope(csrf: string) {
  try {
    // Keep the recovery scoped to one sign-in without persisting its CSRF token.
    const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`relay:source-serving:${csrf}`));
    return btoa(String.fromCharCode(...new Uint8Array(hash)));
  } catch { return undefined; }
}

export function pendingSourceServing(scope: string | undefined) {
  if (!scope) return undefined;
  try {
    const value = sessionStorage.getItem(storageKey);
    if (!value) return undefined;
    const [savedScope, id, rawAction, expected_revision, operation_id, extra] = value.split(":");
    const action = servingActions.find(candidate => candidate === rawAction);
    const revision = parseNonnegativeI64(expected_revision);
    if (savedScope === scope && extra === undefined && action && expected_revision !== undefined &&
      isNonNilUuid(id) && isNonNilUuid(operation_id) && revision !== null && revision < maxI64) {
      return { source: { id, label: null }, command: { action, expected_revision, operation_id } };
    }
  } catch { /* Storage can be unavailable. */ }
  return undefined;
}

export function rememberSourceServing(scope: string | undefined, id: string, command: ServingChange, pending: boolean) {
  if (!scope) return;
  const value = `${scope}:${id}:${command.action}:${command.expected_revision}:${command.operation_id}`;
  try {
    if (pending) sessionStorage.setItem(storageKey, value);
    else if (sessionStorage.getItem(storageKey) === value) sessionStorage.removeItem(storageKey);
  } catch { /* In-memory recovery still works. */ }
}
