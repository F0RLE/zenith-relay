const curve = { name: "ECDH", namedCurve: "P-256" };
const text = new TextEncoder();
export const pair = () => crypto.subtle.generateKey(curve, false, ["deriveBits"]);
export const encode = bytes => btoa(String.fromCharCode(...new Uint8Array(bytes)))
  .replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
export const decode = value => Uint8Array.from(atob(value.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
export const publicPart = async key => encode(await crypto.subtle.exportKey("raw", key));
export const digest = async value => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", text.encode(value))),
  byte => byte.toString(16).padStart(2, "0")).join("");

export async function handoffKey(privateKey, peer, request, usage) {
  const publicKey = await crypto.subtle.importKey("raw", decode(peer), curve, false, []);
  const secret = await crypto.subtle.deriveBits({ name: "ECDH", public: publicKey }, privateKey, 256);
  const material = await crypto.subtle.importKey("raw", secret, "HKDF", false, ["deriveKey"]);
  return crypto.subtle.deriveKey({
    name: "HKDF", hash: "SHA-256", salt: text.encode(request), info: text.encode("Relay localhost owner handoff"),
  }, material, { name: "AES-GCM", length: 256 }, false, [usage]);
}

export async function receiveLocalOwnerProof(options, onRequest, signal = AbortSignal.timeout(100_000)) {
  if (location.protocol !== "https:" || location.hostname !== "localhost" || !location.port ||
      options.rpId !== "localhost" || options.userVerification !== "required" ||
      !/^[A-Za-z0-9_-]{32,128}$/.test(options.challenge)) throw new Error("Invalid local owner attempt");
  const browser = await pair();
  const request = `${options.challenge}.${await publicPart(browser.publicKey)}`;
  const path = `/assets/relay-local-owner/${await digest(request)}.json`;
  // The request contains only public data. The attempt cookie and private key stay in this view.
  onRequest(request);
  try {
    // Optional Windows development launcher. The local edge verifies the calling
    // Desktop process; neither the WebView marker nor a header grants approval.
    if (import.meta.env?.VITE_RELAY_LOCAL_DESKTOP_APPROVAL === "1") {
      const reply = await fetch("/assets/relay-local-owner/desktop/", {
        method: "POST", credentials: "omit", redirect: "error", referrerPolicy: "origin", cache: "no-store", signal,
        headers: { "X-Relay-Local-Request": request },
      });
      if (reply.status !== 202) throw new Error("Local Desktop request not accepted");
    }
    while (!signal.aborted) {
      const reply = await fetch(path, { cache: "no-store", credentials: "omit", redirect: "error", signal });
      if (reply.ok) {
        const packet = await reply.json();
        const key = await handoffKey(browser.privateKey, packet.peer, request, "decrypt");
        const proof = await crypto.subtle.decrypt({ name: "AES-GCM", iv: decode(packet.iv) }, key, decode(packet.proof));
        return JSON.parse(new TextDecoder().decode(proof));
      }
      if (reply.status !== 404) break;
      await new Promise(resolve => setTimeout(resolve, 750));
    }
    throw new Error("Local owner attempt not approved");
  } finally {
    onRequest("");
  }
}
