const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");

// Approve only a digest and MAC on the control plane. Send the actual secret to the transfer worker.
export async function withBoundTransfer<T>(text: string, run: (approval: {
  verifier_digest: string; payload_mac: string;
}, upload: RequestInit) => Promise<T>) {
  const verifier = crypto.getRandomValues(new Uint8Array(32));
  const body = new TextEncoder().encode(text);
  try {
    const signer = await crypto.subtle.importKey("raw", verifier, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const [digest, mac] = await Promise.all([
      crypto.subtle.digest("SHA-256", verifier), crypto.subtle.sign("HMAC", signer, body),
    ]);
    return await run({
      verifier_digest: hex(new Uint8Array(digest)), payload_mac: hex(new Uint8Array(mac)),
    }, {
      method: "POST", credentials: "omit", headers: {
        "Content-Type": "application/octet-stream", Authorization: `Bearer ${hex(verifier)}`,
      }, body,
    });
  } finally {
    verifier.fill(0);
    body.fill(0);
  }
}
