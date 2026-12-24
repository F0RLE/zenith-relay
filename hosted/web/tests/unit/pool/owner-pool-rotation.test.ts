import { describe, expect, test } from "bun:test";
import { poolMemberKey, rotationMove, usesManualOrder, usesRequestShares, type PoolRoutingPolicy } from "@shared/pool/poolRotation";
import { applyRotationEdit, movePoolRotationMember, updatePoolRotationMember } from "@/features/owner/pool/rotation/poolRotation";

const initial = (): PoolRoutingPolicy => ({
  version: 3, mode: "automatic", members: [
    { kind: "source", id: "api", weight: 1, maxConcurrency: 0 },
    { kind: "account", id: "account-a", weight: 1, maxConcurrency: 0 },
    { kind: "account", id: "account-b", weight: 1, maxConcurrency: 0 },
  ],
});

describe("owner pool rotation", () => {
  test("the same keyed edits work in both directions and ignore removed targets", () => {
    const policy = applyRotationEdit(initial(), { type: "mode", mode: "weighted_round_robin" });
    const updated = applyRotationEdit(policy, { type: "member", member: "source:api", field: "weight", value: 31 });
    const down = rotationMove(updated.members, 0, 2)!;
    expect(down).toEqual({ type: "move", member: "source:api", target: "account:account-b", placement: "after" });
    const moved = applyRotationEdit(updated, down);
    expect(moved.members.map(poolMemberKey)).toEqual(["account:account-a", "account:account-b", "source:api"]);
    expect(applyRotationEdit(moved, rotationMove(moved.members, 2, 0)!)).toEqual(updated);
    const removed = { ...updated, members: updated.members.slice(0, 2) };
    expect(applyRotationEdit(removed, down)).toBe(removed);
    expect(rotationMove(updated.members, 0, 0)).toBeUndefined();
    expect(rotationMove(updated.members, -1, 0)).toBeUndefined();
  });

  test("shares Desktop's order and request-share rules", () => {
    for (const [mode, manual, shares] of [
      ["automatic", false, true],
      ["subscription_expiry", false, true],
      ["round_robin", true, false],
      ["weighted_round_robin", true, true],
      ["failover", true, false],
    ] as const) {
      expect(usesManualOrder(mode)).toBe(manual);
      expect(usesRequestShares(mode)).toBe(shares);
      const policy = { ...initial(), mode };
      expect(movePoolRotationMember(policy, 0, 1) === policy).toBe(!manual);
    }
  });

  test("moves only existing members in manual-order strategies", () => {
    const auto = initial();
    expect(movePoolRotationMember(auto, 0, 2)).toBe(auto);
    const manual = updatePoolRotationMember(
      updatePoolRotationMember({ ...auto, mode: "round_robin" }, "source:api", "weight", 7),
      "source:api", "maxConcurrency", 8,
    );
    expect(movePoolRotationMember(manual, -1, 0)).toBe(manual);
    expect(movePoolRotationMember(manual, 0, 9)).toBe(manual);
    expect(movePoolRotationMember(manual, 0, 0)).toBe(manual);
    const moved = movePoolRotationMember(manual, 0, 2);
    expect(moved.members.map(member => member.id)).toEqual(["account-a", "account-b", "api"]);
    expect(moved.members[2]).toEqual({ id: "api", kind: "source", weight: 7, maxConcurrency: 8 });
    expect(manual.members.map(member => member.id)).toEqual(["api", "account-a", "account-b"]);
  });

  test("updates only the chosen member with validated controls", () => {
    const policy = initial();
    for (const value of [NaN, Infinity, 0, 101, 3.8]) {
      expect(updatePoolRotationMember(policy, "source:api", "weight", value)).toBe(policy);
    }
    for (const value of [-1, 1025]) {
      expect(updatePoolRotationMember(policy, "source:api", "maxConcurrency", value)).toBe(policy);
    }
    const changed = updatePoolRotationMember(policy, "source:api", "maxConcurrency", 1024);
    expect(changed.members.map(member => member.maxConcurrency)).toEqual([1024, 0, 0]);
    expect(updatePoolRotationMember(changed, "source:api", "maxConcurrency", 0)).toEqual(policy);
    expect(policy.members.map(member => member.maxConcurrency)).toEqual([0, 0, 0]);
  });
});
