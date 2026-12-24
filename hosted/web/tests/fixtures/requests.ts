import type { TokenCounters } from "@shared/usage/usageMath";

const families = [
  { name: "Editor", model: "demo-gpt" },
  { name: "My project", model: "demo-claude" },
  { name: "Bot", model: "demo-gemini" },
];

export interface RequestRecord {
  startedAt: string;
  family: number;
  model: string;
  keyName: string;
  execution: "completed" | "running" | "failed";
  accounting: "posted" | "pending" | "held";
  tokens: TokenCounters;
  timing: { firstTokenMs: number | null; totalMs: number | null; generationMs: number | null };
  billing: { postedMicroUsd: bigint | null; reservedMicroUsd: bigint };
}

export const requestFixtures: RequestRecord[] = Array.from({ length: 36 }, (_, index): RequestRecord => {
  const family = index % 3;
  const running = index === 0 || index === 3 || index === 6;
  const pending = index === 1;
  const failed = index === 7 || index === 14;
  const known = !running && !pending;
  const input = 2420 + index * 60;
  const output = 435 + index * 10;
  const tokens: TokenCounters = {
    input: known ? input : null, output: known ? output : null,
    cacheRead: known ? 1064 : null, cacheWrite: known ? 84 : null,
    reasoning: known ? family === 2 ? 0 : 65 : null,
  };
  const firstTokenMs = 420 + family * 90;
  const generationMs = 7700 + index * 50;
  const day = index < 28 ? 20 : 20 - (index - 26) * 2;
  return {
    startedAt: new Date(Date.UTC(2026, 9, day, running ? 14 : 14 - Math.floor(index / 4), running ? 31 : 31 - (index % 4) * 7, 45 - index % 10)).toISOString(),
    family, model: families[family]!.model, keyName: families[family]!.name, tokens,
    execution: running ? "running" : failed ? "failed" : "completed",
    accounting: running ? "held" : pending ? "pending" : "posted",
    timing: { firstTokenMs: running ? null : firstTokenMs, totalMs: running ? null : generationMs + firstTokenMs, generationMs: known ? generationMs : null },
    billing: { postedMicroUsd: known ? 1179n + 36n * BigInt(index) : null, reservedMicroUsd: running ? 60000n : 0n },
  };
}).sort((left, right) => Date.parse(right.startedAt) - Date.parse(left.startedAt));
