import { isPoolMemberControlValue, poolMemberKey, usesManualOrder, type PoolMemberControl, type PoolRoutingPolicy, type RotationEdit } from "@shared/pool/poolRotation";

export function movePoolRotationMember(policy: PoolRoutingPolicy, from: number, to: number): PoolRoutingPolicy {
  if (!usesManualOrder(policy.mode) || from === to || !policy.members[from] || !policy.members[to]) return policy;
  const members = [...policy.members];
  const [member] = members.splice(from, 1);
  members.splice(to, 0, member!);
  return { ...policy, members };
}

export function updatePoolRotationMember(policy: PoolRoutingPolicy, key: string, field: PoolMemberControl, value: number): PoolRoutingPolicy {
  if (!isPoolMemberControlValue(field, value)) return policy;
  return { ...policy, members: policy.members.map(member => poolMemberKey(member) === key ? { ...member, [field]: value } : member) };
}

export function applyRotationEdit(policy: PoolRoutingPolicy, edit: RotationEdit): PoolRoutingPolicy {
  switch (edit.type) {
    case "mode": return { ...policy, mode: edit.mode };
    case "member": return updatePoolRotationMember(policy, edit.member, edit.field, edit.value);
    case "move": {
      const from = policy.members.findIndex(member => poolMemberKey(member) === edit.member);
      const target = policy.members.findIndex(member => poolMemberKey(member) === edit.target);
      if (from < 0 || target < 0 || from === target) return policy;
      const to = target - Number(from < target) + Number(edit.placement === "after");
      return movePoolRotationMember(policy, from, to);
    }
  }
}
