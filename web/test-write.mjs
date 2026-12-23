// Headless run of the web page's write path on testnet, both sides of a
// sale, with local keys in place of the wallet extension.
//
//   cd web && npm ci && node test-write.mjs <contract id>
//
// Funds three throwaway keypairs with friendbot (a seller and two bidders),
// issues a test asset from the seller, and then uses the same functions the
// page uses (tenderbox.js: checkTerms, send, read, commitment, cost, explain)
// to open an auction with an allowlist, approve and revoke bidders, commit,
// reveal, settle and claim on both sides, checking every amount. The only
// part of the page this skips is the wallet: signing here is done by a
// Keypair instead of Varial.
import * as sdk from "@stellar/stellar-sdk";
import * as tb from "./tenderbox.js";

const contract = process.argv[2] || process.env.TENDERBOX_CONTRACT;
if (!contract) {
  console.error("usage: node test-write.mjs <contract id>");
  process.exit(2);
}
const net = tb.TESTNET;
const rpc = new sdk.rpc.Server(net.rpcUrl);
const UNIT = tb.UNIT;
let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "ok  " : "FAIL"}  ${name}${detail ? "  " + detail : ""}`);
  if (!ok) failed++;
}
const show = (v) => JSON.stringify(v, (k, x) => (typeof x === "bigint" ? x.toString() : x));

// Stands in for the wallet's signTransaction.
const signer = (kp) => async (xdr) => {
  const tx = sdk.TransactionBuilder.fromXDR(xdr, net.passphrase);
  tx.sign(kp);
  return tx.toXDR();
};

async function fund(kp) {
  const r = await fetch(`https://friendbot.stellar.org/?addr=${kp.publicKey()}`);
  if (!r.ok) throw new Error("friendbot: " + r.status);
}

// Sends one operation from kp (prepared for Soroban when needed) and waits.
async function submit(kp, op, soroban) {
  const acc = await rpc.getAccount(kp.publicKey());
  let tx = new sdk.TransactionBuilder(acc, { fee: "1000000", networkPassphrase: net.passphrase })
    .addOperation(op)
    .setTimeout(120)
    .build();
  if (soroban) tx = await tb.retry(() => rpc.prepareTransaction(tx));
  tx.sign(kp);
  const sent = await rpc.sendTransaction(tx);
  if (sent.status === "ERROR") throw new Error("rejected: " + show(sent.errorResult));
  for (let i = 0; i < 60; i++) {
    const got = await tb.retry(() => rpc.getTransaction(sent.hash));
    if (got.status === "SUCCESS") return got;
    if (got.status === "FAILED") throw new Error("failed: " + sent.hash);
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error("timeout " + sent.hash);
}

async function ledger() {
  return (await tb.retry(() => rpc.getLatestLedger())).sequence;
}
async function waitPast(target) {
  while ((await ledger()) <= target) await new Promise((r) => setTimeout(r, 5000));
}

const seller = sdk.Keypair.random();
const bidder = sdk.Keypair.random();
const bidder2 = sdk.Keypair.random();
await fund(seller);
await fund(bidder);
await fund(bidder2);
console.log("seller", seller.publicKey());
console.log("bidder", bidder.publicKey());

const asset = new sdk.Asset("WEBT", seller.publicKey());
await submit(bidder, sdk.Operation.changeTrust({ asset }), false);
await submit(bidder2, sdk.Operation.changeTrust({ asset }), false);
await submit(seller, sdk.Operation.createStellarAssetContract({ asset }), true);
const lot = asset.contractId(net.passphrase);
const pay = sdk.Asset.native().contractId(net.passphrase);

// The seller's side, with the same functions the page's Sell sections use.
const sell = seller.publicKey();
const terms = {
  lot_token: lot, pay_token: pay, supply: 10n * UNIT, lot_unit: UNIT, reserve: tb.parseAmount("0.97"),
  min_quantity: UNIT, min_deposit: UNIT, forfeit_bps: 100, allowlist: true, commit_ledgers: 16, reveal_ledgers: 12,
};
check("the page's terms check accepts these terms", tb.checkTerms(terms) === null);
const created = await tb.send(sdk, net, contract, sell, "create", { seller: sell, terms }, signer(seller));
const id = created.result;
console.log("create", created.hash, "auction", String(id));
const a = await tb.read(sdk, net, contract, "auction", { id });
check("read auction", a.seller === sell && a.terms.supply === 10n * UNIT && a.terms.allowlist === true);
// A wrong call shows a named error, as the page shows it.
try {
  await tb.read(sdk, net, contract, "auction", { id: 999999n });
  check("unknown auction is refused", false);
} catch (e) {
  check("unknown auction shows a named error", tb.explain(e).startsWith("NoAuction:"), tb.explain(e));
}

const me = bidder.publicKey();
const other = bidder2.publicKey();
const stranger = sdk.Keypair.random().publicKey();
const ap = await tb.send(sdk, net, contract, sell, "approve", { id, bidders: [me, other, stranger] }, signer(seller));
console.log("approve", ap.hash);
const rv = await tb.send(sdk, net, contract, sell, "revoke", { id, bidders: [stranger] }, signer(seller));
console.log("revoke", rv.hash);
const approvedNow = await Promise.all([me, other, stranger].map((x) => tb.read(sdk, net, contract, "approved", { id, bidder: x })));
check("approve then revoke leaves the two bidders approved", show(approvedNow) === show([true, true, false]), show(approvedNow));

const quantity = 2n * UNIT;
const price = tb.parseAmount("0.985"); // 0.985 XLM per WEBT
const salt = tb.randomSalt();
const c = await tb.commitment(id, me, quantity, price, salt);
check("the page's cost function matches the contract's rounding", tb.cost(quantity, price, UNIT) === tb.parseAmount("1.97"));
const commit = await tb.send(sdk, net, contract, me, "commit", { id, bidder: me, commitment: c, deposit: 10n * UNIT }, signer(bidder));
console.log("commit", commit.hash);
const salt2 = tb.randomSalt();
const c2 = await tb.commitment(id, other, quantity, tb.parseAmount("0.99"), salt2);
const commit2 = await tb.send(sdk, net, contract, other, "commit", { id, bidder: other, commitment: c2, deposit: 5n * UNIT }, signer(bidder2));
console.log("commit 2", commit2.hash);
const b = await tb.read(sdk, net, contract, "bid", { id, bidder: me });
check("bid stored with the page's commitment", tb.bytesToHex(b.commitment) === c);
try {
  await tb.send(sdk, net, contract, sell, "revoke", { id, bidders: [me] }, signer(seller));
  check("revoking a bidder who committed is refused", false);
} catch (e) {
  check("revoking a bidder who committed is refused", tb.explain(e).startsWith("AlreadyBid:"), tb.explain(e));
}

await waitPast(a.commit_end);
const rev = await tb.send(sdk, net, contract, me, "reveal", { id, bidder: me, quantity, price, salt }, signer(bidder));
console.log("reveal", rev.hash);
const rev2 = await tb.send(sdk, net, contract, other, "reveal", { id, bidder: other, quantity, price: tb.parseAmount("0.99"), salt: salt2 }, signer(bidder2));
console.log("reveal 2", rev2.hash);
const mid = await tb.read(sdk, net, contract, "auction", { id });
check("the seller's view counts two committed and two revealed bids", mid.bid_count === 2 && mid.revealed_count === 2);
const book = await tb.read(sdk, net, contract, "book", { id });
check("the book lists both bids, highest price first", book.length === 2 && book[0].bidder === other, show(book.map((e) => e.bidder)));

await waitPast(a.reveal_end);
const st = await tb.send(sdk, net, contract, sell, "settle", { id }, signer(seller));
console.log("settle", st.hash);
// Undersubscribed (4 of 10): the price is the reserve, 0.97 XLM per WEBT,
// so 2 WEBT cost 1.94 XLM for each bidder.
const refund = await tb.send(sdk, net, contract, me, "claim_refund", { id, bidder: me }, signer(bidder));
console.log("claim_refund", refund.hash);
check("refund is 10 - 1.94 = 8.06 XLM", show(refund.result) === show(tb.parseAmount("8.06")), show(refund.result));
const units = await tb.send(sdk, net, contract, me, "claim_units", { id, bidder: me }, signer(bidder));
console.log("claim_units", units.hash);
check("units are 2 WEBT", show(units.result) === show(2n * UNIT), show(units.result));
const both = await tb.send(sdk, net, contract, other, "claim", { id, bidder: other }, signer(bidder2));
console.log("claim 2", both.hash);
check("the second bidder gets 2 WEBT and 3.06 XLM back", show(both.result) === show([2n * UNIT, tb.parseAmount("3.06")]), show(both.result));
const sc = await tb.send(sdk, net, contract, sell, "claim_seller", { id }, signer(seller));
console.log("claim_seller", sc.hash);
check("seller gets 6 unsold WEBT and 3.88 XLM", show(sc.result) === show([6n * UNIT, tb.parseAmount("3.88")]), show(sc.result));
const end = await tb.read(sdk, net, contract, "auction", { id });
check("the auction owes nothing at the end", end.owed_pay === 0n && end.owed_lot === 0n && end.seller_claimed === true);

if (failed) {
  console.log(`${failed} check(s) failed`);
  process.exit(1);
}
console.log("all write-path checks passed");
