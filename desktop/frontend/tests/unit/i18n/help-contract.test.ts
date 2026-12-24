import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { locales } from "@/i18n/registry";

const guides = [...new Set(locales.map(locale => locale.helpLocale))];
const readGuide = (locale: string) => readFileSync(new URL(`../../../../../docs/help/${locale}/README.md`, import.meta.url), "utf8");

function errorCodes(locale: string) {
  const reference = readGuide(locale).split("<!-- relay:error-reference -->")[1]!;
  return reference.split("\n").filter(row => row.startsWith("|"))
    .flatMap(row => row.split("|")[1]!.match(/`[^`]+`/g) ?? []).sort();
}

test.each(guides.filter(locale => locale !== "en"))("Desktop Help keeps the searchable error codes and aliases (%s)", locale => {
  expect(errorCodes(locale)).toEqual(errorCodes("en"));
});

test.each(guides)("Desktop Help distinguishes local moves and whole-request limits (%s)", locale => {
  const [guide, errors] = readGuide(locale).split("<!-- relay:error-reference -->");
  const move = guide!.split(/\r?\n\r?\n/).find(p => p.includes("localhost") && p.includes("Windows"));
  expect(move).toContain("HTTPS");
  expect(move).toContain("local-account-workspace");
  expect(move).toMatch(/compatibility mode|режим[ае]? совместимости|兼容模式/i);
  const limit = /128 (?:MiB|МиБ)/;
  expect(guide!.split("`/v1/images/edits`").at(-1)).toMatch(limit);
  const rows = errors!.split("\n");
  expect(rows.find(row => row.startsWith("| `request_too_large`"))).toMatch(limit);
  expect(rows.find(row => row.startsWith("| `request_encoding_invalid`"))).toMatch(limit);
});

test.each(guides)("Desktop Help shows the native beta Messages thread shape (%s)", (locale) => {
  const help = readGuide(locale);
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
