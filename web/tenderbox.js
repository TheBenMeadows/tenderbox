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
    case "create":
      return [addr(v.seller), termsScVal(sdk, v.terms)];
    case "approve":
    case "revoke":
      return [u64(v.id), sdk.xdr.ScVal.scvVec(v.bidders.map((b) => new Address(b).toScVal()))];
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
  if (/tx_bad_seq/.test(text)) return "Another transaction from this account was still pending, so the network refused this one. Nothing changed. Wait for the first one to finish, then try again.";
  if (/not confirmed after 120 s/.test(text)) return text.replace(/^.*?not confirmed after 120 s: ?/, "The network did not confirm the transaction within 2 minutes. It may still land, so open its link in Activity before trying again: ");
  if (/MissingValue|non-existent|InvalidAction|trying to invoke non-existent/.test(text)) return "There is no contract, or no such token function, at this address on testnet. Check the address; for a classic asset its asset contract must be set up first, and asset codes are case-sensitive.";
  if (/failed on chain/.test(text)) return text + " (the network refused it after simulation, usually because another transaction changed the same contract entries first, for example two auctions opened at the same moment; nothing changed except the fee, so try again)";
  return text;
}

// The contract's Terms struct as a Soroban map (keys in sorted order).
export function termsScVal(sdk, t) {
  const { xdr, nativeToScVal, Address } = sdk;
  const i128 = (x) => nativeToScVal(BigInt(x), { type: "i128" });
  const u32 = (x) => nativeToScVal(Number(x), { type: "u32" });
  const fields = {
    allowlist: xdr.ScVal.scvBool(Boolean(t.allowlist)),
    commit_ledgers: u32(t.commit_ledgers),
    forfeit_bps: u32(t.forfeit_bps),
    lot_token: new Address(t.lot_token).toScVal(),
    lot_unit: i128(t.lot_unit),
    min_deposit: i128(t.min_deposit),
    min_quantity: i128(t.min_quantity),
    pay_token: new Address(t.pay_token).toScVal(),
    reserve: i128(t.reserve),
    reveal_ledgers: u32(t.reveal_ledgers),
    supply: i128(t.supply),
  };
  return xdr.ScVal.scvMap(Object.keys(fields).sort().map((k) => new xdr.ScMapEntry({ key: xdr.ScVal.scvSymbol(k), val: fields[k] })));
}

// Turns what a seller types into a token contract id: a contract id (C...),
// "native" or "XLM" for native XLM, or CODE:ISSUER for a classic asset.
export function resolveToken(sdk, net, text) {
  const t = String(text).trim();
  if (/^C[A-Z2-7]{55}$/.test(t)) return t;
  if (/^(native|xlm)$/i.test(t)) return sdk.Asset.native().contractId(net.passphrase);
  const m = /^([A-Za-z0-9]{1,12}):(G[A-Z2-7]{55})$/.exec(t);
  if (m) return new sdk.Asset(m[1], m[2]).contractId(net.passphrase);
  throw new Error("enter a token contract id (C...), native, or CODE:ISSUER");
}

const I128_MAX = (1n << 127n) - 1n;
export const BOOK_MAX = 100n;
export const MAX_WINDOW = 1_000_000;
export const CLAIM_GRACE = 120_960;

// The checks the contract's create makes, in the same order, with the same
// error codes, worded for a seller. `t` holds base units; `dec` gives the two
// tokens' decimals for the messages. Returns null when create would accept the
// terms, or { code, name, field, text } for the first problem.
export function checkTerms(t, dec = { lot: 7, pay: 7 }, maxTtl = 3_110_400) {
  const L = (x) => fmt(x, dec.lot);
  const P = (x) => fmt(x, dec.pay);
  const no = (code, field, text) => ({ code, name: ERRORS[code][0], field, text });
  const supply = BigInt(t.supply), unit = BigInt(t.lot_unit), reserve = BigInt(t.reserve);
  const minQ = BigInt(t.min_quantity), minDep = BigInt(t.min_deposit);
  const bps = Number(t.forfeit_bps), cw = Number(t.commit_ledgers), rw = Number(t.reveal_ledgers);
  if (supply < 1n) return no(2, "supply", "The supply must be more than zero.");
  if (unit < 1n) return no(27, "lotUnit", "The lot unit (how much one quoted price buys) must be more than zero.");
  if (reserve < 1n) return no(3, "reserve", "The reserve must be more than zero, so that units are never given away.");
  if (minQ < 1n || minQ > supply) return no(13, "minQty", `The smallest quantity must be more than zero and at most the supply (${L(supply)}).`);
  if (minQ * (BOOK_MAX - 1n) < supply) {
    const need = (supply + BOOK_MAX - 2n) / (BOOK_MAX - 1n);
    return no(13, "minQty", `The smallest quantity must be at least 1/99 of the supply, ${L(need)}, so that settlement stays bounded.`);
  }
  if (minDep < 1n) return no(26, "minDeposit", "The smallest deposit must be more than zero.");
  if (!(bps >= 1 && bps <= 10_000)) return no(20, "forfeit", "The forfeit must be between 0.01% and 100% of a sealed bid's deposit.");
  if (!(cw >= 1 && rw >= 1 && cw <= MAX_WINDOW && rw <= MAX_WINDOW)) return no(4, "windows", `Each window must be between 1 and ${MAX_WINDOW.toLocaleString("en-US")} ledgers.`);
  if (cw + rw + CLAIM_GRACE > maxTtl) return no(4, "windows", `The two windows together must be at most ${(maxTtl - CLAIM_GRACE).toLocaleString("en-US")} ledgers, so that every entry can stay live through the claims.`);
  if (t.lot_token === t.pay_token) return no(5, "payToken", "The lot token and the payment token must be different.");
  if (cost(minQ, reserve, unit) > I128_MAX) return no(3, "reserve", "The reserve is so large that the smallest bid's cost does not fit in a token amount.");
  return null;
}

// The deposit floor the contract will set: max(min_deposit, cost(min_quantity, reserve)).
export function depositFloor(t) {
  const c = cost(t.min_quantity, t.reserve, t.lot_unit);
  return BigInt(t.min_deposit) > c ? BigInt(t.min_deposit) : c;
}

// Sends one plain Stellar operation (not a contract call) the same way as
// `send`, for the page's token helpers. Soroban operations, such as deploying
// an asset contract, are prepared (simulated) first.
export async function sendOp(sdk, net, source, op, sign, soroban = false) {
  const rpc = server(sdk, net);
  const account = await retry(() => rpc.getAccount(source));
  let tx = new sdk.TransactionBuilder(account, { fee: "1000000", networkPassphrase: net.passphrase })
    .addOperation(op)
    .setTimeout(120)
    .build();
  if (soroban) tx = await retry(() => rpc.prepareTransaction(tx));
  const signed = sdk.TransactionBuilder.fromXDR(await sign(tx.toXDR()), net.passphrase);
  const sent = await retry(() => rpc.sendTransaction(signed));
  if (sent.status === "ERROR") throw new Error("rejected: " + JSON.stringify(sent.errorResult));
  for (let i = 0; i < 60; i++) {
    const got = await retry(() => rpc.getTransaction(sent.hash));
    if (got.status === "SUCCESS") return { hash: sent.hash };
    if (got.status === "FAILED") throw new Error("failed on chain: " + sent.hash);
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error("not confirmed after 120 s: " + sent.hash);
}

// The classic asset behind a Stellar Asset Contract, read from its name
// ("CODE:ISSUER" or "native"), or null for any other token.
export async function assetOf(sdk, net, tokenId) {
  const src = new sdk.Account(sdk.Keypair.random().publicKey(), "0");
  const tx = new sdk.TransactionBuilder(src, { fee: "100", networkPassphrase: net.passphrase })
    .addOperation(new sdk.Contract(tokenId).call("name"))
    .setTimeout(30)
    .build();
  const sim = await retry(() => server(sdk, net).simulateTransaction(tx));
  if (sdk.rpc.Api.isSimulationError(sim)) return null;
  const name = String(sdk.scValToNative(sim.result.retval));
  if (name === "native") return sdk.Asset.native();
  const m = /^([A-Za-z0-9]{1,12}):(G[A-Z2-7]{55})$/.exec(name);
  return m ? new sdk.Asset(m[1], m[2]) : null;
}

// Shortens an address for display: the first 5 and last 4 characters.
export function short(a) {
  const t = String(a);
  return t.length > 12 ? `${t.slice(0, 5)}…${t.slice(-4)}` : t;
}

// What a token contract is, for display next to its symbol, since any
// contract can call itself "XLM": the native asset, a classic asset (with its
// issuer), or some other contract (with its id).
export async function tokenIdentity(sdk, net, tokenId) {
  if (tokenId === sdk.Asset.native().contractId(net.passphrase)) return "native XLM";
  const asset = await assetOf(sdk, net, tokenId).catch(() => null);
  // Only a real Stellar Asset Contract has the id derived from its asset.
  if (asset && !asset.isNative() && asset.contractId(net.passphrase) === tokenId) {
    return `classic asset, issuer ${short(asset.getIssuer())}`;
  }
  return `contract ${short(tokenId)}`;
}
