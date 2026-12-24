import { forwardRef, memo, useCallback, useEffect, useImperativeHandle, useState } from "react";
import { RequestDetails } from "./RequestDetails";
import { physicalRequestKey, type UsageRow } from "./usageData";

export type RequestDetailsHandle = {
  open: (row: UsageRow) => void;
  close: () => void;
};

/** Opening/closing a report must not reconcile the underlying Usage workspace. */
export const RequestDetailsHost = memo(forwardRef<RequestDetailsHandle, { rows: UsageRow[]; local: boolean }>(
  function RequestDetailsHost({ rows, local }, ref) {
    const [selected, setSelected] = useState<UsageRow | null>(null);
    const selectedKey = selected ? physicalRequestKey(selected) : null;
    const close = useCallback(() => setSelected(null), []);
    useImperativeHandle(ref, () => ({ open: setSelected, close }), [close]);

    useEffect(() => {
      if (selectedKey === null) return;
      const current = rows.find((row) => physicalRequestKey(row) === selectedKey);
      if (current) setSelected(current);
    }, [rows, selectedKey]);

    return selected ? <RequestDetails
      key={selectedKey}
      row={selected}
      local={local}
      onClose={close}
    /> : null;
  },
));
