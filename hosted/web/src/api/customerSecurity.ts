import { ControlError, control, record, uuidText } from "./control";
import type { MessageKey } from "../i18n/types";

const path = "account/totp";
const send = (code?: string, csrf?: string, enrollment?: string): RequestInit => ({
  method: "POST",
  headers: { "Content-Type": "application/json", ...(csrf ? { "X-Relay-CSRF": csrf } : {}) },
  ...(code === undefined ? {} : { body: JSON.stringify({ code, ...(enrollment ? { enrollment } : {}) }) }),
});

export async function readCustomerTotp(signal: AbortSignal) {
  const data = await control(path, { signal });
  if (typeof data.enabled !== "boolean") throw new Error("Invalid authenticator status");
  return data.enabled;
}

export async function prepareCustomerTotp(csrf: string) {
  const data = await control(`${path}/prepare`, send(undefined, csrf));
  const { enrollment, secret, recovery_code: recovery, qr } = data;
  if (typeof enrollment !== "string" || !uuidText.test(enrollment)
    || typeof secret !== "string" || !/^[A-Z2-7]{32}$/.test(secret)
    || typeof recovery !== "string" || !/^[0-9a-f]{32}$/.test(recovery) || !record(qr))
    throw new Error("Invalid authenticator setup");
  const { size, modules } = qr;
  if (typeof size !== "number" || !Number.isInteger(size) || size < 21 || size > 177 || (size - 21) % 4 !== 0
    || typeof modules !== "string" || modules.length !== size * size || !/^[01]+$/.test(modules))
    throw new Error("Invalid authenticator QR");
  return { enrollment, secret, recovery, size, modules };
}

export async function changeCustomerTotp(csrf: string, enable: boolean, code: string, enrollment?: string) {
  const data = await control(`${path}/${enable ? "enable" : "disable"}`, send(code, csrf, enrollment));
  if (data.enabled !== enable) throw new Error("Authenticator change unconfirmed");
}

export async function finishCustomerTotp(code: string) {
  const data = await control("auth/customer/totp", send(code));
  if (data.signed_in !== true) throw new Error("Sign-in unconfirmed");
}

const errors: Record<string, MessageKey> = {
  customer_totp_invalid: "security.invalid",
  customer_totp_expired: "security.expired",
  customer_totp_recent_login: "security.reauthenticate",
  customer_totp_limited: "security.limited",
};
export const securityError = (error: unknown) => error instanceof ControlError
  ? errors[error.code ?? ""] ?? "unavailable.server" : "unavailable.server";
