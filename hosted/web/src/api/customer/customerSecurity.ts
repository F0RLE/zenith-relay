import { ControlError, InvalidControlResponse, control, isUuid, record } from "../control";
import { customerAuthorizationUrl, readCustomerEmailDelivery, type CustomerEmailReceipt } from "./customer";
import type { MessageKey } from "@/i18n/types";

const path = "account/totp";
const send = (body: object, csrf?: string): RequestInit => ({
  method: "POST",
  headers: { "Content-Type": "application/json", ...(csrf ? { "X-Relay-CSRF": csrf } : {}) },
  body: JSON.stringify(body),
});

export async function readCustomerTotp(signal?: AbortSignal) {
  const data = await control(path, signal && { signal });
  if (typeof data.enabled !== "boolean") throw new InvalidControlResponse("Invalid authenticator status");
  return { enabled: data.enabled, canUnlinkWithoutCode: data.can_unlink_without_code === true };
}

export async function beginCustomerTotp(csrf: string, locale: string, allowPreview: boolean, email?: string, signal?: AbortSignal):
  Promise<{ kind: "provider"; url: string } | { kind: "email"; receipt: CustomerEmailReceipt | undefined }> {
  const data = await control(`${path}/begin`, {
    ...send({ locale, email }, csrf), ...(signal && { signal }),
  });
  if ("authorization_url" in data) return { kind: "provider", url: customerAuthorizationUrl(data.authorization_url) };
  if (data.address_required === true) return { kind: "email", receipt: undefined };
  return { kind: "email", receipt: { ...(email && { email }), preview: readCustomerEmailDelivery(data, allowPreview, true) } };
}

export async function prepareCustomerTotp(csrf: string, confirmation: string) {
  if (!isUuid(confirmation)) throw new Error("Invalid authenticator confirmation");
  const data = await control(`${path}/prepare`, send({ confirmation }, csrf));
  const { enrollment, secret, qr } = data;
  if (!isUuid(enrollment)
    || typeof secret !== "string" || !/^[A-Z2-7]{32}$/.test(secret) || !record(qr))
    throw new Error("Invalid authenticator setup");
  const { size, modules } = qr;
  if (typeof size !== "number" || !Number.isInteger(size) || size < 21 || size > 177 || (size - 21) % 4 !== 0
    || typeof modules !== "string" || modules.length !== size * size || !/^[01]+$/.test(modules))
    throw new Error("Invalid authenticator QR");
  return { enrollment, secret, size, modules };
}

export async function changeCustomerTotp(csrf: string, enable: boolean, code?: string, enrollment?: string) {
  const data = await control(`${path}/${enable ? "enable" : "disable"}`, send({ code, enrollment }, csrf));
  if (data.enabled !== enable) throw new InvalidControlResponse("Authenticator change unconfirmed");
}

export async function finishCustomerTotp(code: string) {
  const data = await control("auth/customer/totp", send({ code }));
  if (data.signed_in !== true) throw new Error("Sign-in unconfirmed");
}

const errors: Record<string, MessageKey> = {
  customer_totp_invalid: "security.invalid",
  customer_totp_expired: "security.expired",
  customer_totp_wrong_account: "security.wrongAccount",
  customer_totp_no_method: "security.noMethod",
  customer_totp_limited: "security.limited",
  customer_email_delivery: "customer.emailSendFailed",
  customer_rate_limited: "customer.rateLimited",
};
export const securityError = (error: unknown, fallback: MessageKey = "unavailable.server") =>
  error instanceof ControlError && error.code && Object.hasOwn(errors, error.code)
    ? errors[error.code] ?? fallback : fallback;
