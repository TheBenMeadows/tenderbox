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
    case "claim_units":
    case "claim_refund":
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

// Retries a call that the RPC refused because it was busy, or that failed
// on the network.
export async function retry(fn, tries = 5) {
  for (let i = 1; ; i++) {
    try {
      return await fn();
    } catch (e) {
      const busy = /queue full|retry later|429|503|fetch failed|ECONNRESET|ETIMEDOUT|socket hang up/i.test(String((e && e.message) || JSON.stringify(e)));
      if (!busy || i >= tries) throw e;
      await new Promise((r) => setTimeout(r, 3000 * i));
    }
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
  const sim = await retry(() => server(sdk, net).simulateTransaction(tx));
  if (sdk.rpc.Api.isSimulationError(sim)) throw new Error(sim.error);
  return sdk.scValToNative(sim.result.retval);
}

// Builds, simulates and assembles a state-changing call, asks `sign` (a
// function from unsigned XDR to signed XDR) to sign it, submits it and waits
// for the result. Returns { hash, result }.
export async function send(sdk, net, contractId, source, name, v, sign) {
  const rpc = server(sdk, net);
  const account = await retry(() => rpc.getAccount(source));
  const tx = new sdk.TransactionBuilder(account, { fee: "1000000", networkPassphrase: net.passphrase })
    .addOperation(new sdk.Contract(contractId).call(name, ...args(sdk, name, v)))
    .setTimeout(120)
    .build();
  const prepared = await retry(() => rpc.prepareTransaction(tx));
  const signedXdr = await sign(prepared.toXDR());
  const signed = sdk.TransactionBuilder.fromXDR(signedXdr, net.passphrase);
  const sent = await retry(() => rpc.sendTransaction(signed));
  if (sent.status === "ERROR") throw new Error("rejected: " + JSON.stringify(sent.errorResult));
  for (let i = 0; i < 60; i++) {
    const got = await retry(() => rpc.getTransaction(sent.hash));
    if (got.status === "SUCCESS") {
      return { hash: sent.hash, result: got.returnValue ? sdk.scValToNative(got.returnValue) : null };
    }
    if (got.status === "FAILED") throw new Error("failed on chain: " + sent.hash);
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error("not confirmed after 120 s: " + sent.hash);
}

// Formats a base-unit amount as a decimal amount of a token with
// `decimals` decimals (7 for Stellar Asset Contracts).
export function fmt(base, decimals = 7) {
  const v = BigInt(base);
  const one = 10n ** BigInt(decimals);
  const whole = v / one;
  const frac = decimals ? (v % one).toString().padStart(decimals, "0").replace(/0+$/, "") : "";
  return frac ? `${whole}.${frac}` : `${whole}`;
}

// Parses a decimal amount of a token with `decimals` decimals into base
// units.
export function parseAmount(text, decimals = 7) {
  const m = new RegExp(`^\\s*(\\d+)(?:\\.(\\d{0,${decimals}}))?\\s*$`).exec(text);
  if (!m) throw new Error(`enter an amount like 6 or 2.5 (at most ${decimals} decimals)`);
  return BigInt(m[1]) * 10n ** BigInt(decimals) + BigInt((m[2] || "").padEnd(decimals, "0") || "0");
}

// Reads a token's decimals and symbol from its contract ("native" is shown
// as XLM).
export async function tokenInfo(sdk, net, tokenId) {
  const call = async (fn) => {
    const src = new sdk.Account(sdk.Keypair.random().publicKey(), "0");
    const tx = new sdk.TransactionBuilder(src, { fee: "100", networkPassphrase: net.passphrase })
      .addOperation(new sdk.Contract(tokenId).call(fn))
      .setTimeout(30)
      .build();
    const sim = await retry(() => server(sdk, net).simulateTransaction(tx));
    if (sdk.rpc.Api.isSimulationError(sim)) throw new Error(sim.error);
    return sdk.scValToNative(sim.result.retval);
  };
  const decimals = Number(await call("decimals"));
  let symbol = await call("symbol").catch(() => "");
  if (symbol === "native") symbol = "XLM";
  return { decimals, symbol: String(symbol) };
}

// Payment base units for `quantity` lot base units at `price` per
// `lotUnit` lot base units, rounded up, as the contract computes it.
export function cost(quantity, price, lotUnit) {
  const x = BigInt(quantity) * BigInt(price);
  const u = BigInt(lotUnit);
  return x / u + (x % u === 0n ? 0n : 1n);
}

// Contract error codes (the Error enum in contracts/tenderbox/src/lib.rs).
export const ERRORS = {
  1: ["NoAuction", "There is no auction with this id."],
  2: ["BadSupply", "The supply must be at least 1."],
  3: ["BadReserve", "The reserve must be at least 1, and the smallest bid's cost must fit."],
  4: ["BadWindows", "The commit or reveal window is too short or too long."],
  5: ["SameToken", "The lot token and the payment token must differ."],
  6: ["NotCommitPhase", "The auction is not taking sealed bids now."],
  7: ["NotRevealPhase", "The auction is not in its reveal window now."],
  8: ["NotEnded", "The reveal window has not ended yet."],
  9: ["Settled", "The auction is already settled."],
  10: ["SellerBid", "The seller cannot bid on its own auction."],
  11: ["AlreadyBid", "This address already has a bid on this auction."],
  12: ["LowDeposit", "The deposit is below the auction's minimum."],
  13: ["BadMinQuantity", "The minimum quantity does not fit the supply."],
  14: ["NoBid", "This address has no bid on this auction."],
  15: ["Revealed", "This bid is already revealed."],
  16: ["BadQuantity", "The quantity is below the minimum or above the supply."],
  17: ["BadPrice", "The price must be at least 1 base unit."],
  18: ["HashMismatch", "The quantity, price and salt do not match the commitment."],
  19: ["OverDeposit", "The bid costs more than its deposit."],
  20: ["BadForfeit", "The forfeit must be between 1 and 10000 basis points."],
  21: ["NotApproved", "The seller has not approved this address for this auction."],
  22: ["NoAllowlist", "This auction has no allowlist."],
  23: ["NotSettled", "The auction is not settled yet."],
  24: ["Claimed", "This has already been claimed."],
  25: ["TokenMismatch", "The token moved a different amount than asked."],
  26: ["BadMinDeposit", "The minimum deposit must be at least 1."],
  27: ["BadLotUnit", "The lot unit must be at least 1."],
};

// Turns an error from the SDK or the RPC into a readable message, naming the
// contract error when there is one.
export function explain(e) {
  const text = String((e && e.message) || e);
  const m = /Error\(Contract, #(\d+)\)/.exec(text);
  if (m && ERRORS[m[1]]) return `${ERRORS[m[1]][0]}: ${ERRORS[m[1]][1]}`;
  if (/Cannot convert .* to a BigInt/.test(text)) return "Enter whole numbers for ids and amounts.";
  return text;
}
