import { describe, expect, test } from "bun:test";
import { emailCodeTarget, mailboxLinkTarget, parseMailboxBookmark } from "@shared/accounts/sign-in/emailCode";

const address = "person+notes@example.test";
const prefix = "https://api.icmail.pro/api/free/v4/getcode?id=";

describe("mailbox link in login notes", () => {
  test("a copy-only bookmark is not permission to look up a code", () => {
    const link = "https://mail.example.test/key?type=html&orderNo=fixture";
    expect(parseMailboxBookmark(link)).not.toBeNull();
    expect(emailCodeTarget(address, link)).toBeNull();
    expect(mailboxLinkTarget(address, link)).toBeNull();
    expect(parseMailboxBookmark(link.padEnd(2048, "a"))).not.toBeNull();
    for (const bad of ["", "http://mail.example.test", "https:///mail.example.test", "https://@mail.example.test",
      "https://user:pass@mail.example.test", "https://bad host", `${link}\\`, `${link}\n`, link + "я".repeat(1000)]) {
      expect(parseMailboxBookmark(bad)).toBeNull();
    }
  });

  test("Hosted still requires the built-in service for the current address", () => {
    expect(emailCodeTarget(` ${address} `, ` ${prefix}${address} `)).toBe(address);
    expect(emailCodeTarget(address, prefix + encodeURIComponent(address))).toBe(address);
    for (const link of ["", "  ", address, prefix, prefix + "other@example.test", prefix + "%zz",
      prefix + address + "&extra=1", prefix + address + "#fragment", `https://example.test/?id=${address}`]) {
      expect(emailCodeTarget(address, link)).toBeNull();
    }
  });

  test("Desktop accepts the current mailbox in one path segment or query value", () => {
    for (const link of [
      prefix + address,
      `https://inbox.example.test/messages/${encodeURIComponent(address)}/latest`,
      `https://mail.example.test:443/box/${address}?view=html`,
      `https://api.example.test/latest?format=json&to=${address}&filter=a+b`,
      `https://api.example.test/?mailbox=${encodeURIComponent(address)}&extra=x=y`,
    ]) {
      expect(mailboxLinkTarget(` ${address} `, ` ${link} `)).toBe(address);
    }
  });

  test("Desktop rejects mismatched, ambiguous, local or malformed links", () => {
    for (const link of [
      "https://mail.example.test/inbox", "https://mail.example.test/?to=other@example.test",
      `https://mail.example.test/?to=not-${address}`, `https://mail.example.test/?${address}=id`,
      `https://mail.example.test/${address}?to=other%40example.test`,
      `https://mail.example.test/?to=${address}&to=${address}`,
      `https://mail.example.test/%zz/${address}`, `https://mail.example.test/#${address}`,
      `https:///mail.example.test/${address}`, `http://mail.example.test/${address}`,
      `https://user:pass@mail.example.test/${address}`, `https://mail.example.test:8080/${address}`,
      `https://localhost/${address}`, `https://box.local/${address}`, `https://127.0.0.1/${address}`,
      `https://[::1]/${address}`, `https://mail.example.test/?to=${address}\n&view=html`,
    ]) {
      expect(mailboxLinkTarget(address, link)).toBeNull();
    }
  });

  test("neither a link alone nor a malformed note can start a lookup", () => {
    for (const target of [emailCodeTarget, mailboxLinkTarget]) {
      expect(target("", prefix + address)).toBeNull();
      for (const value of ["", "not-an-email", "a@b@c", "a b@c", "@example.test", "a@", "a".repeat(320) + "@b"]) {
        expect(target(value, prefix + value)).toBeNull();
      }
    }
  });
});
