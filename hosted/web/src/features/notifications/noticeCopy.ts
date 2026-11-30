import type { Notice } from "../../api/notices";
import type { Locale } from "../../i18n/catalog";
import type { Translator } from "../../i18n/types";
import { formatModelPrice } from "../models/model";
import { publicationDateTime } from "../models/publicationTime";

export function noticeCopy(notice: Notice, t: Translator, locale: Locale) {
  if (notice.suspendedModel) return {
    title: t("notifications.modelSuspended"),
    message: t("notifications.modelSuspendedMessage", { model: notice.suspendedModel }),
  };
  const change = notice.modelChange;
  if (!change) return notice;
  const fields = { model: change.model, time: publicationDateTime(change.effective_at_s, locale) };
  if (change.action === "price") return {
    title: t("notifications.priceScheduled"),
    message: t("notifications.priceScheduledMessage", {
      ...fields,
      input: formatModelPrice(change.rates.input, locale),
      cached: formatModelPrice(change.rates.cached, locale),
      output: formatModelPrice(change.rates.output, locale),
    }),
  };
  return change.action === "withdraw" ? {
    title: t("notifications.withdrawalScheduled"),
    message: t("notifications.withdrawalScheduledMessage", fields),
  } : {
    title: t("notifications.modelChangeCancelled"),
    message: t("notifications.modelChangeCancelledMessage", fields),
  };
}
