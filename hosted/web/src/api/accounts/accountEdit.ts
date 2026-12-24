import { ControlError, ControlTransportError, InvalidControlResponse, control, isNonNilUuid } from "../control";

type Receipt = Record<string, unknown>;

// Once a write may have reached the server, only read its original receipt.
// A second write could undo a newer edit even if the requested flag is the same.
export async function withAccountReceipt<T>(
  write: (operationId: string) => Promise<T>,
  applied: (receipt: Receipt) => T | Promise<T>,
): Promise<T> {
  const operationId = crypto.randomUUID();
  try {
    return await write(operationId);
  } catch (error) {
    if (error instanceof ControlError && error.status < 500) throw error;
    for (const wait of [0, 250, 750, 1500]) {
      if (wait) await new Promise(resolve => setTimeout(resolve, wait));
      const receipt = await control(`admin/local-accounts/operations/${operationId}`, {}, 3000).catch(readError => {
        // A missing receipt may still be waiting for its reservation.
        if (readError instanceof ControlError && (readError.status === 404 || readError.status >= 500)
          || readError instanceof ControlTransportError
          || readError instanceof DOMException && readError.name === "TimeoutError") return;
        throw readError;
      });
      if (!receipt) continue;
      if (receipt.operation_id !== operationId) throw new InvalidControlResponse("Mismatched account operation");
      if (receipt.status === "applied") return applied(receipt);
      if (receipt.status === "rejected") throw new ControlError(409, "local_account_changed");
      if (receipt.status !== "pending") throw new InvalidControlResponse("Invalid account operation");
    }
    throw error;
  }
}

export function confirmedModelRevision(receipt: Receipt) {
  // A superseded edit stays applied but cannot authorize a follow-up write.
  if (!isNonNilUuid(receipt.model_revision)) throw new ControlError(409, "model_order_changed");
  return receipt.model_revision;
}
