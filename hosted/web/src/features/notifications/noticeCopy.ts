import type { Notice, PublishedNotice } from "@/api/notices";
import type { Locale } from "@/i18n/catalog";
import type { Translator } from "@/i18n/types";
import { priceChange, type PriceChange } from "../models/priceChange";
import { localPublicationTime } from "../models/publicationTime";
import { payoutLabels } from "../referrals/payoutPresentation";

export function noticeCopy(notice: Notice, t: Translator, locale: Locale): {
  title: string; message: string; price?: PriceChange;
} {
  if (notice.supplierCost) return {
    title: t("notifications.supplierCost"),
    message: t("notifications.supplierCostMessage", notice.supplierCost),
  };
  if (notice.referralEvent) return {
    title: notice.referralEvent === "requested" ? t("referral.noticeRequested")
      : t("referral.noticeTitle", { status: t(payoutLabels[notice.referralEvent]) }),
    message: t(`referral.notice.${notice.referralEvent}`),
  };
  if (notice.suspendedModel) return {
    title: t("notifications.modelSuspended"),
    message: t("notifications.modelSuspendedMessage", { model: notice.suspendedModel }),
  };
  const change = notice.modelChange;
  if (!change) return notice;
  if (change.action === "price") {
    const price = priceChange(change);
    return { price, message: change.model, title: t(price.trend === "up" ? "priceChange.increase"
      : price.trend === "down" ? "priceChange.decrease" : "notifications.priceScheduled") };
  }
  const fields = { model: change.model, time: localPublicationTime(change.effective_at_s, locale) };
  return change.action === "withdraw" ? {
    title: t("notifications.withdrawalScheduled"),
    message: t("notifications.withdrawalScheduledMessage", fields),
  } : {
    title: t("notifications.modelChangeCancelled"),
    message: t("notifications.modelChangeCancelledMessage", fields),
  };
}

export function inboxGroups(items: PublishedNotice[]) {
  const groups = new Map<string, PublishedNotice[]>();
  for (const item of items) {
    const c = item.modelChange;
    // Batch announcements in the same displayed minute, not unrelated future plans.
    const id = c?.action === "price"
      ? `${Math.floor(item.publishedAt / 60000)}:${Math.floor(c.effective_at_s / 60)}:${c.applied}`
      : item.id;
    const group = groups.get(id);
    if (group) group.push(item);
    else groups.set(id, [item]);
  }
  return [...groups.values()];
}
