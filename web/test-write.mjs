// Headless run of the web page's write path on testnet, with a local key in
// place of the wallet extension.
//
//   cd web && npm ci && node test-write.mjs <contract id>
//
// Funds two throwaway keypairs with friendbot, issues a test asset from the
// seller, opens a small auction (no allowlist, no forfeit), and then uses the
// same functions the page uses (tenderbox.js: commitment, send, read) to
// commit, reveal, settle and claim. The only part of the page this skips is
// the wallet: signing here is done by a Keypair instead of Varial.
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
await fund(seller);
await fund(bidder);
console.log("seller", seller.publicKey());
console.log("bidder", bidder.publicKey());

const asset = new sdk.Asset("WEBT", seller.publicKey());
await submit(bidder, sdk.Operation.changeTrust({ asset }), false);
await submit(seller, sdk.Operation.createStellarAssetContract({ asset }), true);
const lot = asset.contractId(net.passphrase);
const pay = sdk.Asset.native().contractId(net.passphrase);

// The page has no create form, so this uses a client built from the
// contract's on-chain interface.
const client = await sdk.contract.Client.from({
  contractId: contract,
  rpcUrl: net.rpcUrl,
  networkPassphrase: net.passphrase,
  publicKey: seller.publicKey(),
  ...sdk.contract.basicNodeSigner(seller, net.passphrase),
});
const created = await tb.retry(() => client.create({
  seller: seller.publicKey(),
  terms: {
    lot_token: lot, pay_token: pay, supply: 10n * UNIT, lot_unit: UNIT, reserve: 9_700_000n, min_quantity: UNIT,
    min_deposit: UNIT, forfeit_bps: 100, allowlist: false, commit_ledgers: 14, reveal_ledgers: 10,
  },
}));
const sentCreate = await created.signAndSend();
const id = sentCreate.result.unwrap();
console.log("auction", String(id));

const a = await tb.read(sdk, net, contract, "auction", { id });
check("read auction", a.seller === seller.publicKey() && a.terms.supply === 10n * UNIT);
// A wrong call shows a named error, as the page shows it.
try {
  await tb.read(sdk, net, contract, "auction", { id: 999999n });
  check("unknown auction is refused", false);
} catch (e) {
  check("unknown auction shows a named error", tb.explain(e).startsWith("NoAuction:"), tb.explain(e));
}

const me = bidder.publicKey();
const quantity = 2n * UNIT;
const price = tb.parseAmount("0.985"); // 0.985 XLM per WEBT
const salt = tb.randomSalt();
const c = await tb.commitment(id, me, quantity, price, salt);
check("the page's cost function matches the contract's rounding", tb.cost(quantity, price, UNIT) === tb.parseAmount("1.97"));
const commit = await tb.send(sdk, net, contract, me, "commit", { id, bidder: me, commitment: c, deposit: 10n * UNIT }, signer(bidder));
console.log("commit", commit.hash);
const b = await tb.read(sdk, net, contract, "bid", { id, bidder: me });
check("bid stored with the page's commitment", tb.bytesToHex(b.commitment) === c);

await waitPast(a.commit_end);
const rev = await tb.send(sdk, net, contract, me, "reveal", { id, bidder: me, quantity, price, salt }, signer(bidder));
console.log("reveal", rev.hash);
check("reveal accepted", (await tb.read(sdk, net, contract, "bid", { id, bidder: me })).revealed === true);

await waitPast(a.reveal_end);
const st = await tb.send(sdk, net, contract, me, "settle", { id }, signer(bidder));
console.log("settle", st.hash);
// Only bid, undersubscribed: the price is the reserve, 0.97 XLM per WEBT,
// so 2 WEBT cost 1.94 XLM.
const refund = await tb.send(sdk, net, contract, me, "claim_refund", { id, bidder: me }, signer(bidder));
console.log("claim_refund", refund.hash);
check("refund is 10 - 1.94 = 8.06 XLM", show(refund.result) === show(tb.parseAmount("8.06")), show(refund.result));
const units = await tb.send(sdk, net, contract, me, "claim_units", { id, bidder: me }, signer(bidder));
console.log("claim_units", units.hash);
check("units are 2 WEBT", show(units.result) === show(2n * UNIT), show(units.result));
const sc = await tb.send(sdk, net, contract, seller.publicKey(), "claim_seller", { id }, signer(seller));
console.log("claim_seller", sc.hash);
check("seller gets 8 unsold WEBT and 1.94 XLM", show(sc.result) === show([8n * UNIT, tb.parseAmount("1.94")]), show(sc.result));

if (failed) {
  console.log(`${failed} check(s) failed`);
  process.exit(1);
}
console.log("all write-path checks passed");
