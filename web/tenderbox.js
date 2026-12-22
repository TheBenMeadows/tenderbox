// Tenderbox client functions shared by the web page and its Node test.
// Every function that talks to the network takes the Stellar JS SDK as its
// first argument, so the same code runs with the browser bundle and with the
// npm package.

export const TESTNET = {
  rpcUrl: "https://soroban-testnet.stellar.org",
  passphrase: "Test SDF Network ; September 2015",
  explorer: "https://stellar.expert/explorer/testnet",
};

// Token amounts on Stellar Asset Contracts have 7 decimals.
export const UNIT = 10_000_000n;

function hexToBytes(hex) {
  if (!/^([0-9a-fA-F]{2})*$/.test(hex)) throw new Error("not a hex string");
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
  return out;
}

export function bytesToHex(bytes) {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function beBytes(value, size) {
  let v = BigInt(value);
  if (v < 0n) throw new Error("negative values are not supported");
  const out = new Uint8Array(size);
  for (let i = size - 1; i >= 0; i--) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  if (v !== 0n) throw new Error("value does not fit");
  return out;
}

// SHA-256 of: auction id (8 bytes, big-endian) || bidder strkey (ASCII) ||
// quantity (16 bytes, big-endian) || price (16 bytes, big-endian) || salt.
// Same layout as commitment_of in the contract and scripts/commitment.sh.
export async function commitment(id, bidder, quantity, price, saltHex) {
  const salt = hexToBytes(saltHex);
  if (salt.length !== 32) throw new Error("salt must be 32 bytes");
  const parts = [
    beBytes(id, 8),
    new TextEncoder().encode(bidder),
    beBytes(quantity, 16),
    beBytes(price, 16),
    salt,
  ];
  const pre = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let o = 0;
  for (const p of parts) {
    pre.set(p, o);
    o += p.length;
  }
  const digest = await globalThis.crypto.subtle.digest("SHA-256", pre);
  return bytesToHex(new Uint8Array(digest));
}

export function randomSalt() {
  const b = new Uint8Array(32);
  globalThis.crypto.getRandomValues(b);
  return bytesToHex(b);
}

// Contract call arguments, typed the way the contract expects them.
export function args(sdk, name, v) {
  const { nativeToScVal, Address } = sdk;
  const u64 = (x) => nativeToScVal(BigInt(x), { type: "u64" });
  const i128 = (x) => nativeToScVal(BigInt(x), { type: "i128" });
  const addr = (x) => new Address(x).toScVal();
  const bytes = (hex) => nativeToScVal(hexToBytes(hex), { type: "bytes" });
  switch (name) {
    case "auction":
    case "book":
    case "phase":
    case "settle":
    case "claim_seller":
      return [u64(v.id)];
    case "bid":
    case "claim":
    case "approved":
      return [u64(v.id), addr(v.bidder)];
    case "commit":
      return [u64(v.id), addr(v.bidder), bytes(v.commitment), i128(v.deposit)];
    case "reveal":
      return [u64(v.id), addr(v.bidder), i128(v.quantity), i128(v.price), bytes(v.salt)];
    case "commitment":
      return [u64(v.id), addr(v.bidder), i128(v.quantity), i128(v.price), bytes(v.salt)];
    case "count":
      return [];
    default:
      throw new Error("unknown function " + name);
  }
}

function server(sdk, net) {
  return new sdk.rpc.Server(net.rpcUrl, { allowHttp: net.rpcUrl.startsWith("http://") });
}

// Simulates a read-only call and returns the decoded result. The source
// account does not need to exist for a simulation.
export async function read(sdk, net, contractId, name, v = {}) {
  const src = new sdk.Account(sdk.Keypair.random().publicKey(), "0");
  const tx = new sdk.TransactionBuilder(src, { fee: "100", networkPassphrase: net.passphrase })
    .addOperation(new sdk.Contract(contractId).call(name, ...args(sdk, name, v)))
    .setTimeout(30)
    .build();
  const sim = await server(sdk, net).simulateTransaction(tx);
  if (sdk.rpc.Api.isSimulationError(sim)) throw new Error(sim.error);
  return sdk.scValToNative(sim.result.retval);
}

// Builds, simulates and assembles a state-changing call, asks `sign` (a
// function from unsigned XDR to signed XDR) to sign it, submits it and waits
// for the result. Returns { hash, result }.
export async function send(sdk, net, contractId, source, name, v, sign) {
  const rpc = server(sdk, net);
  const account = await rpc.getAccount(source);
  const tx = new sdk.TransactionBuilder(account, { fee: "1000000", networkPassphrase: net.passphrase })
    .addOperation(new sdk.Contract(contractId).call(name, ...args(sdk, name, v)))
    .setTimeout(120)
    .build();
  const prepared = await rpc.prepareTransaction(tx);
  const signedXdr = await sign(prepared.toXDR());
  const signed = sdk.TransactionBuilder.fromXDR(signedXdr, net.passphrase);
  const sent = await rpc.sendTransaction(signed);
  if (sent.status === "ERROR") throw new Error("rejected: " + JSON.stringify(sent.errorResult));
  for (let i = 0; i < 60; i++) {
    const got = await rpc.getTransaction(sent.hash);
    if (got.status === "SUCCESS") {
      return { hash: sent.hash, result: got.returnValue ? sdk.scValToNative(got.returnValue) : null };
    }
    if (got.status === "FAILED") throw new Error("failed on chain: " + sent.hash);
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error("not confirmed after 120 s: " + sent.hash);
}

// Formats a base-unit amount as a decimal token amount.
export function fmt(base) {
  const v = BigInt(base);
  const whole = v / UNIT;
  const frac = (v % UNIT).toString().padStart(7, "0").replace(/0+$/, "");
  return frac ? `${whole}.${frac}` : `${whole}`;
}

// Parses a decimal token amount into base units.
export function parseAmount(text) {
  const m = /^\s*(\d+)(?:\.(\d{0,7}))?\s*$/.exec(text);
  if (!m) throw new Error("enter an amount like 6 or 2.5 (at most 7 decimals)");
  return BigInt(m[1]) * UNIT + BigInt((m[2] || "").padEnd(7, "0"));
}
