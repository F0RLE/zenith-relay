import { control, controlResponse, record, uuidText } from "./control";
import { postOwnerConfirmation, withOwnerSignIn } from "./ownerSession";

const path = "admin/totp";
export type OwnerTotpAction = "enable" | "replace" | "disable";
export type OwnerTotpEnrollment = {
  id: string;
  setup: { secret: string; size: number; modules: string } | null;
};

export async function readOwnerTotp(signal: AbortSignal) {
  const data = await control(path, { signal });
  if (typeof data.available !== "boolean" || typeof data.enabled !== "boolean")
    throw new Error("Invalid authenticator status");
  return { available: data.available, enabled: data.enabled };
}

export async function prepareOwnerTotp(csrf: string, action: OwnerTotpAction): Promise<OwnerTotpEnrollment> {
  const data = await withOwnerSignIn(() => postOwnerConfirmation(`${path}/options`, csrf, { action }));
  const invalid = () => new Error("Invalid authenticator enrollment");
  const id = data.enrollment_id;
  if (typeof id !== "string" || !uuidText.test(id) || data.current_code_required !== (action !== "enable")) throw invalid();
  if (action === "disable") {
    if (data.setup !== null) throw invalid();
    return { id, setup: null };
  }
  const setup = data.setup;
  if (!record(setup) || typeof setup.secret !== "string" || !/^[A-Z2-7]{32}$/.test(setup.secret) || !record(setup.qr)) throw invalid();
  const { size, modules } = setup.qr;
  if (typeof size !== "number" || !Number.isInteger(size) || size < 21 || size > 177 || (size - 21) % 4 !== 0
    || typeof modules !== "string" || modules.length !== size * size || !/^[01]+$/.test(modules)) throw invalid();
  return { id, setup: { secret: setup.secret, size, modules } };
}

export async function applyOwnerTotp(csrf: string, id: string, action: OwnerTotpAction, current: string, next: string) {
  const data = await withOwnerSignIn(() => control(`${path}/${id}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({
      current_code: action === "enable" ? null : current,
      new_code: action === "disable" ? null : next,
    }),
  }));
  if (data.applied !== true || data.enabled !== (action !== "disable")) throw new Error("Authenticator change unconfirmed");
}

export function cancelOwnerTotp(csrf: string, id: string) {
  return controlResponse(`${path}/${id}`, { method: "DELETE", headers: { "X-Relay-CSRF": csrf } });
}
