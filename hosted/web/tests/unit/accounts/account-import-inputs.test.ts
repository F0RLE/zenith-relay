import { expect, test } from "bun:test";
import { importFilesTooLarge, importTextTooLarge, isProtectedAccountFile } from "@/features/owner/accounts/import/accountImportInputs";

test("account import accepts exact file limits but rejects either limit exceeded", () => {
  const files = [{ size: 3 }, { size: 2 }];
  expect(importFilesTooLarge(files, 2, 5)).toBe(false);
  expect(importFilesTooLarge(files, 2, 4)).toBe(true);
  expect(importFilesTooLarge(files, 1, 5)).toBe(true);
});

test("pasted account text is bounded by UTF-8 bytes", () => {
  expect(importTextTooLarge("aя🔑", 7)).toBe(false);
  expect(importTextTooLarge("aя🔑", 6)).toBe(true);
  expect(importTextTooLarge("abcd", 3)).toBe(true);
});

test("protected accounts use a case-insensitive final file extension", () => {
  expect(isProtectedAccountFile({ name: "accounts.AGE" })).toBe(true);
  expect(isProtectedAccountFile({ name: "accounts.age.json" })).toBe(false);
});
