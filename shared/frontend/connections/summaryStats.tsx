import type { ReactNode } from "react";
import { CircleAlert, CircleCheck, CirclePause, Clock3 } from "../ui/Icons";
import type { PoolStatusCounts } from "../pool/poolStatus";
import type { inventoryCounts } from "./connectionInventory";

type Counts = ReturnType<typeof inventoryCounts>;
type CommonLabels<Key extends string> = { errors: Key; disabled: Key };

function stat<Key extends string>(id: string, label: Key, value: number, icon: ReactNode, tone: "ready" | "warning" | "error" | "muted") {
  return { id, label, value, icon, tone: value ? tone : "muted" as const };
}

function statusStats<Key extends string>(errors: number, disabled: number, labels: CommonLabels<Key>) {
  return [
    stat("errors", labels.errors, errors, <CircleAlert aria-hidden />, "error"),
    stat("disabled", labels.disabled, disabled, <CirclePause aria-hidden />, "muted"),
  ];
}

export function inventorySummaryStats<const Key extends string>(
  counts: Counts, labels: CommonLabels<Key> & { total: Key; inPool: Key }, totalIcon: ReactNode,
) {
  return [
    { id: "total", label: labels.total, value: counts.total, icon: totalIcon },
    stat("inPool", labels.inPool, counts.inPool, <CircleCheck aria-hidden />, "ready"),
    ...statusStats(counts.withErrors, counts.disabled, labels),
  ];
}

export function poolSummaryStats<const Key extends string>(
  counts: PoolStatusCounts, labels: CommonLabels<Key> & { rotation: Key; waiting: Key },
) {
  return [
    stat("rotation", labels.rotation, counts.rotation, <CircleCheck aria-hidden />, "ready"),
    stat("waiting", labels.waiting, counts.waiting, <Clock3 aria-hidden />, "warning"),
    ...statusStats(counts.errors, counts.disabled, labels),
  ];
}
