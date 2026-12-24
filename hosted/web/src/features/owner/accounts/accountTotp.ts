import type { TotpPreview } from "@shared/accounts/sign-in/useTotpPreview";

const periodMs = 30_000;
const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

function decodeSecret(secret: string) {
  // Match Relay's account-note normalization before decoding Base32.
  const compact = secret.replace(/[\p{White_Space}-]/gu, "").replace(/=+$/, "");
  if (!/^[A-Za-z2-7]{8,128}$/.test(compact)) return null;
  const bytes = new Uint8Array(Math.floor(compact.length * 5 / 8));
  let buffer = 0;
  let bits = 0;
  let index = 0;
  for (const character of compact.toUpperCase()) {
    buffer = (buffer << 5) | alphabet.indexOf(character);
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      bytes[index++] = buffer >> bits;
      buffer &= (1 << bits) - 1;
    }
  }
  return bytes;
}

export async function previewAccountTotp(secret: string, nowMs = Date.now()): Promise<TotpPreview | null> {
  const keyBytes = decodeSecret(secret);
  const subtle = globalThis.crypto?.subtle;
  if (!keyBytes || !subtle) return null;

  const counter = Math.floor(nowMs / periodMs);
  const message = new DataView(new ArrayBuffer(8));
  message.setBigUint64(0, BigInt(counter));
  const key = await subtle.importKey("raw", keyBytes, { name: "HMAC", hash: "SHA-1" }, false, ["sign"]);
  const digest = new DataView(await subtle.sign("HMAC", key, message));
  const value = digest.getUint32(digest.getUint8(19) & 15) & 0x7fffffff;
  return {
    code: String(value % 1_000_000).padStart(6, "0"),
    validFromMs: counter * periodMs,
    expiresAtMs: (counter + 1) * periodMs,
  };
}
