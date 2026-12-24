import { describe, expect, test } from "bun:test";
import {
  compareMemberPickerHealth,
  memberHealthOrder,
  memberPickerHealth,
} from "@shared/pool/poolPickerModel";
import { sourcePickerStatus } from "@/features/relay/pages/pool/memberPickerStatus";

describe("pool member picker status", () => {
  test("orders working, cooldown, unavailable, then the remaining states", () => {
    expect(memberHealthOrder).toEqual(["ready", "cooldown", "error", "disabled", "info"]);
    expect(memberPickerHealth("warning")).toBe("cooldown");
    expect(compareMemberPickerHealth("ready", "cooldown")).toBeLessThan(0);
    expect(compareMemberPickerHealth("cooldown", "error")).toBeLessThan(0);
    expect(compareMemberPickerHealth("error", "disabled")).toBeLessThan(0);
    expect(compareMemberPickerHealth("disabled", "info")).toBeLessThan(0);
  });

  test("an API source uses its reported error ahead of its operational status", () => {
    expect(sourcePickerStatus({ operationalStatus: "rotation", lastErrorCode: " upstream_failure " })).toEqual({
      tone: "error", health: "error", errorCode: "upstream_failure",
    });
    expect(sourcePickerStatus({ operationalStatus: "rotation", lastErrorCode: "   " }).tone).toBe("ready");
    expect(sourcePickerStatus({ operationalStatus: "quotaWait", lastErrorCode: null }).tone).toBe("warning");
    expect(sourcePickerStatus({ operationalStatus: "unavailable", lastErrorCode: null }).tone).toBe("error");
    expect(sourcePickerStatus({ operationalStatus: "disabled", lastErrorCode: null }).tone).toBe("disabled");
  });

  test("partial inventory does not put a working source in the error or cooldown group", () => {
    const catalogIssue = { code: "upstream_insufficient_balance", partial: true, protocol: "messages", status: 429 } as const;
    const result = sourcePickerStatus({ operationalStatus: "rotation", lastErrorCode: catalogIssue.code, catalogIssue });
    expect(result.tone).toBe("warning");
    expect(result.health).toBe("ready");
    expect(result.errorCode).toBeUndefined();
  });
});
