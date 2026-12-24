export function pair(): Promise<CryptoKeyPair>;
export function encode(bytes: ArrayBuffer | Uint8Array): string;
export function publicPart(key: CryptoKey): Promise<string>;
export function digest(value: string): Promise<string>;
export function handoffKey(privateKey: CryptoKey, peer: string, request: string, usage: "encrypt" | "decrypt"): Promise<CryptoKey>;
export function receiveLocalOwnerProof(
  options: PublicKeyCredentialRequestOptionsJSON,
  onRequest: (request: string) => void,
  signal?: AbortSignal,
): Promise<unknown>;
