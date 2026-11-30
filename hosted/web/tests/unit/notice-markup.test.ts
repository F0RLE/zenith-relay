import { expect, test } from "bun:test";
import { noticeMarks } from "../../src/features/notifications/noticeMarkup";

test("notice formats bold phrases and one cabinet link without consuming surrounding text", () => {
  const message = "До **15% дешевле**.\n[Модели и тарифы](/app/models)\n**更新**";
  const marks = noticeMarks(message);
  expect(marks.map(mark => message.slice(mark.start, mark.end))).toEqual([
    "**15% дешевле**", "[Модели и тарифы](/app/models)", "**更新**",
  ]);
  expect(marks).toMatchObject([
    { kind: "bold", text: "15% дешевле" },
    { kind: "link", text: "Модели и тарифы", href: "/app/models" },
    { kind: "bold", text: "更新" },
  ]);
});

test("only exact, approved cabinet destinations can become links", () => {
  for (const href of [
    "javascript:alert(1)", "https://example.invalid", "//example.invalid", "/\\example.invalid",
    " /app/models", "/app/models?next=/admin", "/app/models#example", "/app/../app/models",
    "/app/%6dodels", "/admin/notifications", "/app/missing",
  ]) expect(noticeMarks(`[label](${href})`)).toEqual([]);
  expect(noticeMarks("[first](/app/models) [second](/app/keys)")).toMatchObject([{ kind: "link", text: "first" }]);
});

test("HTML, images, italics and unfinished or multiline formatting stay literal", () => {
  expect(noticeMarks("<b>HTML</b>\n![Image](/app/models)\n_Italic_\n***Mixed***\n**\n**Unfinished")).toEqual([]);
  expect(noticeMarks("**two\nlines**\n[ ](/app/models)\n[text](/app/models")).toEqual([]);
});
