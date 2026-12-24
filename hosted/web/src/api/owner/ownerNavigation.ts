import { hostedOwnerPages, ownerSectionPath } from "@shared/hosted/hostedOwnerWorkspace";
import { isOwnerConnectionsTarget, legacyOwnerEconomicsPath, legacyOwnerModelsPath, legacyOwnerWorkersPath, ownerPoolModelsPath, ownerServicePath, ownerUsagePath, ownerWorkersPath, readinessPage } from "@/features/app/routes";
import { ControlError, isUuid } from "../control";
import { ownerRequestPath, parseOwnerUsageView } from "./ownerUsage";

function ownerReturnTarget(target: string, reauth: boolean) {
  const customer = "/admin/customers/";
  if (isOwnerConnectionsTarget(target) ||
    hostedOwnerPages.some(page => (reauth || page.login) && ownerSectionPath(page.id) === target) ||
    [readinessPage, ownerServicePath, legacyOwnerEconomicsPath, legacyOwnerModelsPath, ownerPoolModelsPath, ownerWorkersPath, legacyOwnerWorkersPath].includes(target) ||
    (reauth && (["/admin/payments", "/admin/operations"].includes(target) ||
      (target.startsWith(customer) && isUuid(target.slice(customer.length)))))) return true;
  const start = target.indexOf("?");
  const path = start < 0 ? target : target.slice(0, start);
  return !/[\s\\#]/.test(target) && (path === ownerUsagePath || ownerRequestPath(path) !== null)
    && parseOwnerUsageView(start < 0 ? "" : target.slice(start + 1)) !== null;
}

export function ownerLoginHref({ pathname, search }: Pick<Location, "pathname" | "search">, reauth = false) {
  const target = pathname + search;
  const query = new URLSearchParams(reauth ? { reauth: "passkey" } : undefined);
  if (ownerReturnTarget(target, reauth)) query.set("return", target);
  return "/admin/login" + (query.size ? `?${query}` : "");
}

export function redirectOnOwnerUnauthorized(error: unknown) {
  if (!(error instanceof ControlError) || error.status !== 401) return false;
  location.replace(ownerLoginHref(location));
  return true;
}

export function ownerSignInDestination(query: string, reauth = false) {
  const params = new URLSearchParams(query.length <= 3500 ? query : "");
  if (reauth && params.getAll("reauth").length === 1 && params.get("reauth") === "passkey")
    params.delete("reauth");
  const target = params.get("return");
  if (params.size !== 1 || !target?.startsWith("/admin/") || !ownerReturnTarget(target, reauth)) return "/admin/overview";
  return "/admin/" + target.slice("/admin/".length);
}
