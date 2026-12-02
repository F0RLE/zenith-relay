import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

test.each(["en", "ru"])("Desktop Help shows the native beta Messages thread shape (%s)", (locale) => {
  const help = readFileSync(new URL(`../../../docs/help/${locale}/README.md`, import.meta.url), "utf8");
  const thread = help.split("**Anthropic Message Threads (Desktop)**")[1]!.split("\n### ")[0]!;
  expect(thread).toContain("POST /v1/messages?beta=true");
  expect(thread).toContain("Authorization: Bearer YOUR_LOCAL_KEY");
  expect(thread).toContain("anthropic-version: 2026-10-21");
  expect(thread).toContain("anthropic-beta: message-threads-2026-08-12");
  const [first, next] = [...thread.matchAll(/```json\s+([\s\S]+?)\s+```/g)].map(match => JSON.parse(match[1]!));
  expect(first.thread).toEqual({ type: "create" });
  expect(next.thread).toEqual({ type: "continue", previous_message_id: "PREVIOUS_MESSAGE_ID" });
  expect(next.model).toBe(first.model);
  expect(next.messages).toHaveLength(1);
  expect(next).not.toHaveProperty("system");
  expect(next).not.toHaveProperty("tools");
  expect(thread).toContain("404 thread_not_found");
});
