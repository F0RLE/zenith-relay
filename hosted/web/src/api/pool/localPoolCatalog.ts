import { control, isUuid } from "../control";
import { confirmedModelRevision, withAccountReceipt } from "../accounts/accountEdit";

export const maxLocalModels = 4096;

export function isLocalModelId(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 256
    && value.trim() === value && !/[\p{Cc}*]/u.test(value);
}

export const maxImagePrice = 1_000_000_000;

export async function setLocalModelAccess(csrf: string, expected_revision: string, models: readonly string[], enabled: boolean,
  image_price_micro_usd?: number) {
  if (image_price_micro_usd !== undefined && (!enabled || models.length !== 1
    || !Number.isSafeInteger(image_price_micro_usd) || image_price_micro_usd < 1 || image_price_micro_usd > maxImagePrice))
    throw new Error("Invalid price per image");
  return withAccountReceipt(async operation_id => {
    const result = await control("admin/local-accounts/model-access", {
      method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
      body: JSON.stringify({ expected_revision, models, enabled, image_price_micro_usd, operation_id }),
    });
    if (!isUuid(result.revision) || result.enabled !== enabled) throw new Error("Invalid local model access");
    return result.revision;
  }, confirmedModelRevision);
}
