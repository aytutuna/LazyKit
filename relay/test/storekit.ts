// Makes App Store signed data for the tests: Apple publishes no sample that chains to its root, so a stand-in
// root, intermediate and leaf carry Apple's two marks, and the code under test is given the stand-in root.
import { der, makeCert, newKey, type Key } from "./pki";

const enc = new TextEncoder();
export const b64 = (b: Uint8Array) => btoa(String.fromCharCode(...b));
export const b64u = (b: Uint8Array | string) => b64(typeof b === "string" ? enc.encode(b) : b).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");

const MARK = (oid: string) => ({ oid, value: der(0x05) });

export interface AppleChain {
  root: Uint8Array;
  intermediate: Uint8Array;
  leaf: Uint8Array;
  leafKey: Key;
}

export async function appleChain(o: { marks?: boolean; intermediateCa?: boolean } = {}): Promise<AppleChain> {
  const rootKey = await newKey("P-384");
  const midKey = await newKey("P-384");
  const leafKey = await newKey("P-256");
  const marks = o.marks ?? true;
  const root = await makeCert({ subject: "Test Apple Root", issuer: "Test Apple Root", key: rootKey, signer: rootKey, ca: true });
  const intermediate = await makeCert({
    subject: "Test Apple Intermediate",
    issuer: "Test Apple Root",
    key: midKey,
    signer: rootKey,
    ca: o.intermediateCa ?? true,
    extensions: marks ? [MARK("1.2.840.113635.100.6.2.1")] : [],
  });
  const leaf = await makeCert({
    subject: "Test Apple Leaf",
    issuer: "Test Apple Intermediate",
    key: leafKey,
    signer: midKey,
    extensions: marks ? [MARK("1.2.840.113635.100.6.11.1")] : [],
  });
  return { root, intermediate, leaf, leafKey };
}

// A compact JWS signed ES256 by the chain's leaf key.
export async function signJws(chain: AppleChain, claims: Record<string, unknown>, header: Record<string, unknown> = {}): Promise<string> {
  const head = b64u(JSON.stringify({ alg: "ES256", x5c: [b64(chain.leaf), b64(chain.intermediate), b64(chain.root)], ...header }));
  const body = b64u(JSON.stringify({ signedDate: Date.now(), ...claims }));
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, chain.leafKey.pair.privateKey, enc.encode(`${head}.${body}`)));
  return `${head}.${body}.${b64u(sig)}`;
}

// A .p8 for the App Store Server API, and the public half to check the bearer tokens with.
export async function apiKey() {
  const pair = (await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey("pkcs8", pair.privateKey));
  return { pem: `-----BEGIN PRIVATE KEY-----\n${b64(pkcs8)}\n-----END PRIVATE KEY-----\n`, publicKey: pair.publicKey };
}
