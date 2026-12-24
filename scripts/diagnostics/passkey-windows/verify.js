// The test page is mapped locally by WebView2. No backend and no real identity.
const rp = "relay-passkey.test";
const send = (status) => window.chrome.webview.postMessage(status);
const hex = (value) => Uint8Array.from(value.match(/../g), (v) => parseInt(v, 16));
const bytes = (s) => new TextEncoder().encode(s);
const hash = async (data) => new Uint8Array(await crypto.subtle.digest("SHA-256", data));
const equal = (a, b) => a.length === b.length && a.every((n, i) => n === b[i]);
function assert(valid) {
  if (!valid) throw new Error("invalid");
}

function rawSignature(der) {
  assert(der[0] === 0x30 && der[1] === der.length - 2);
  let offset = 2;
  const result = new Uint8Array(64);
  for (const end of [32, 64]) {
    assert(der[offset++] === 2);
    const size = der[offset++];
    assert(size > 0 && size <= 33 && offset + size <= der.length && der[offset] < 128);
    if (size > 1 && !der[offset]) assert(der[offset + 1] >= 128);
    if (size === 33) assert(der[offset] === 0);
    const n = Math.min(size, 32);
    offset += size;
    result.set(der.slice(offset - n, offset), end - n);
  }
  assert(offset === der.length);
  return result;
}

async function publicKey(registration) {
  assert(registration.length === 164 && registration[32] === 0x45);
  assert(equal(registration.slice(0, 32), await hash(bytes(rp))));
  // A client may redact the AAGUID for "none" attestation.
  const model = registration.slice(37, 53);
  assert(equal(model, hex("e97c91e3379c4c06b610fdac170cc40f")) || model.every((n) => n === 0));
  assert(equal(registration.slice(53, 55), hex("0020")));
  assert(equal(registration.slice(87, 97), hex("a5010203262001215820")));
  assert(equal(registration.slice(129, 132), hex("225820")));
  const point = Uint8Array.of(4, ...registration.slice(97, 129), ...registration.slice(132));
  return crypto.subtle.importKey("raw", point, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
}

async function verify(key, auth, clientHash, signature) {
  assert(auth.length === 37 && auth[32] === 5 && clientHash.length === 32);
  assert(equal(auth.slice(0, 32), await hash(bytes(rp))));
  const message = Uint8Array.of(...auth, ...clientHash);
  const signatureBytes = rawSignature(signature);
  const algorithm = { name: "ECDSA", hash: "SHA-256" };
  assert(await crypto.subtle.verify(algorithm, key, signatureBytes, message));
  message[message.length - 1] ^= 1;
  assert(!(await crypto.subtle.verify(algorithm, key, signatureBytes, message)));
}

async function checkClient(response, challenge, type) {
  const data = JSON.parse(new TextDecoder().decode(response.clientDataJSON));
  assert(data.origin === location.origin && !data.crossOrigin && data.type === type);
  const expected = btoa(String.fromCharCode(...challenge)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
  assert(data.challenge === expected);
  return hash(response.clientDataJSON);
}

function promptForTest() {
  const button = document.querySelector("button");
  let saved;
  button.disabled = false;
  button.onclick = async () => {
    button.disabled = true;
    try {
      const challenge = crypto.getRandomValues(new Uint8Array(32));
      const options = { challenge, timeout: 90000 };
      if (!saved) {
        send(document.hasFocus() ? "create-request" : "create-unfocused");
        const created = await navigator.credentials.create({ publicKey: {
          ...options, rp: { id: rp, name: "Relay Test" },
          user: { id: bytes("RELAY"), name: "relay-test", displayName: "relay-test" },
          pubKeyCredParams: [{ type: "public-key", alg: -7 }],
          authenticatorSelection: { residentKey: "required", userVerification: "required" },
        } });
        send("create-response");
        await checkClient(created.response, challenge, "webauthn.create");
        const data = new Uint8Array(created.response.getAuthenticatorData());
        assert(equal(new Uint8Array(created.rawId), data.slice(55, 87)));
        saved = { key: await publicKey(data), id: created.rawId };
        button.textContent = "Проверить вход";
        button.disabled = false;
      } else {
        send(document.hasFocus() ? "get-request" : "get-unfocused");
        const result = await navigator.credentials.get({ publicKey: {
          ...options, rpId: rp, userVerification: "required",
          allowCredentials: [{ type: "public-key", id: saved.id }],
        } });
        send("get-response");
        const client = await checkClient(result.response, challenge, "webauthn.get");
        assert(equal(new Uint8Array(result.rawId), new Uint8Array(saved.id)));
        assert(equal(new Uint8Array(result.response.userHandle), bytes("RELAY")));
        await verify(saved.key, new Uint8Array(result.response.authenticatorData), client,
          new Uint8Array(result.response.signature));
        send("verified");
      }
    } catch (error) {
      const known = ["NotAllowedError", "SecurityError", "AbortError", "InvalidStateError", "NotSupportedError"];
      send(known.includes(error.name) ? error.name : "invalid");
    }
  };
}

window.chrome.webview.addEventListener("message", async (event) => {
  try {
    if (location.origin !== `https://${rp}` || !isSecureContext || !window.PublicKeyCredential ||
        !navigator.credentials?.create || !navigator.credentials?.get) return send("unsupported");
    const [mode, ...test] = event.data.split(",");
    const [registration, auth, clientHash, signature] = test.map(hex);
    await verify(await publicKey(registration), auth, clientHash, signature);
    const available = await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
    send(available ? "uv-available" : "uv-unavailable");
    send("offline-verified");
    if (mode === "interactive") promptForTest();
  } catch {
    send("invalid");
  }
}, { once: true });
send("loaded");
