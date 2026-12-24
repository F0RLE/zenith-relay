import { memo, type ReactNode } from "react";
import { sameSnapshot } from "@shared/collections/sameSnapshot";
import type { UsageRow } from "./usageData";

export type UsageColumns<Key extends string> = Record<Key, { label: string; cell: (row: UsageRow) => ReactNode }>;

type RowProps<Key extends string> = {
  row: UsageRow;
  columns: UsageColumns<Key>;
  order: Key[];
};

function TableRow<Key extends string>({ row, columns, order }: RowProps<Key>) {
  return <tr>{order.map((columnId) => <td key={columnId} data-column={columnId}
    data-label={columns[columnId].label}
    data-relay-tooltip={columnId === "model" ? row.model ?? undefined : columnId === "connection" ? row.connection : undefined}
  >{columns[columnId].cell(row)}</td>)}</tr>;
}

export const UsageTableRow = memo(TableRow, (previous, next) => previous.columns === next.columns
  && previous.order === next.order && sameSnapshot(previous.row, next.row)) as typeof TableRow;
