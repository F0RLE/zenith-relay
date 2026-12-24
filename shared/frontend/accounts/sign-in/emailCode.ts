export type EmailCodePreview = { code: string; link: string };
export type ReadEmailCode = (email: string, link: string) => Promise<string | null>;

function noteAddress(email: string) {
  const value = email.trim();
  return value.length <= 320 && /^[^\s@\u0000-\u001f\u007f]+@[^\s@\u0000-\u001f\u007f]+$/.test(value) ? value : null;
}

// Hosted accepts only the address and builds its own fixed provider URL.
const mailboxLinkPrefix = "https://api.icmail.pro/api/free/v4/getcode?id=";

export function emailCodeTarget(email: string, link: string): string | null {
  const value = link.trim();
  if (!value.startsWith(mailboxLinkPrefix)) return null;
  const trimmed = noteAddress(email);
  const id = value.slice(mailboxLinkPrefix.length);
  if (/[&#?]/.test(id)) return null;
  try {
    return decodeURIComponent(id) === trimmed ? trimmed : null;
  } catch {
    return null;
  }
}

// A bookmark can be copied even when it cannot be used for a code lookup.
export function parseMailboxBookmark(link: string) {
  if (!/^https:\/\/[^/?#@]+(?:[/?#]|$)/.test(link) || /[\s\\\u0000-\u001f\u007f-\u009f]/.test(link)
    || new TextEncoder().encode(link).length > 2048) return null;
  try {
    // Preserve plus-addresses instead of interpreting a literal '+' as a form space.
    return new URL(link.replaceAll("+", "%2B"));
  } catch {
    return null;
  }
}

// The native host rechecks the recipient and restricts the destination before I/O.
export function mailboxLinkTarget(email: string, link: string): string | null {
  const address = noteAddress(email);
  const url = parseMailboxBookmark(link.trim());
  if (!address || !url || link.includes("#") || url.port || !/\.[a-z][a-z0-9-]*$/.test(url.hostname)
    || /\.(local|localhost)$/.test(url.hostname)) return null;
  try {
    const parts = [...url.pathname.split("/").map(decodeURIComponent), ...url.searchParams.values()];
    const recipients = parts.filter(part => part.includes("@"));
    return recipients.length === 1 && recipients[0] === address ? address : null;
  } catch {
    return null;
  }
}
