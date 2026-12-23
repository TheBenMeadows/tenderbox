// Drives web/index.html in headless Chromium through a whole auction on
// testnet: connect, load, seal (bid file download), commit, reveal (bid file
// upload), settle, claim refund, claim units, plus a named error and a
// phone-width layout check.
//
//   cd web && npm ci && node test-page.mjs
//
// Needs a Chromium that playwright-core can launch: either one installed with
// `npx playwright-core install chromium-headless-shell`, or a path in
// CHROMIUM. The Varial extension cannot run headless, so the test blocks the
// Varial script and puts a stand-in `window.freighterApi` in the page that
// signs with a local testnet key. Everything else is the real page and the
// real network. It opens its own contract-free auction setup on the contract
// in TENDERBOX_CONTRACT or the first argument (use your own deployment).
import * as sdk from "@stellar/stellar-sdk";
import { chromium } from "playwright-core";
import { createServer } from "node:http";
import { readFile, mkdtemp } from "node:fs/promises";
import { join, extname } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import * as tb from "./tenderbox.js";

const contract = process.argv[2] || process.env.TENDERBOX_CONTRACT;
if (!contract) {
  console.error("usage: node test-page.mjs <contract id>");
  process.exit(2);
}
const net = tb.TESTNET;
const rpc = new sdk.rpc.Server(net.rpcUrl);
const UNIT = tb.UNIT;
const here = fileURLToPath(new URL(".", import.meta.url));
let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "ok  " : "FAIL"}  ${name}${detail ? "  " + detail : ""}`);
  if (!ok) failed++;
}

// A static server for the web folder, at a sub-path to prove that the page
// only uses relative URLs.
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".json": "application/json" };
const server = createServer(async (req, res) => {
  const path = new URL(req.url, "http://x").pathname;
  if (!path.startsWith("/some/sub/path/")) return res.writeHead(404).end();
  const rel = path.slice("/some/sub/path/".length) || "index.html";
  if (rel.includes("..")) return res.writeHead(403).end();
  try {
    const body = await readFile(join(here, rel));
    res.writeHead(200, { "content-type": types[extname(rel)] || "application/octet-stream" }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}/some/sub/path/`;

async function fund(kp) {
  const r = await fetch(`https://friendbot.stellar.org/?addr=${kp.publicKey()}`);
  if (!r.ok) throw new Error("friendbot: " + r.status);
}
async function submit(kp, op, soroban) {
  const acc = await rpc.getAccount(kp.publicKey());
  let tx = new sdk.TransactionBuilder(acc, { fee: "1000000", networkPassphrase: net.passphrase }).addOperation(op).setTimeout(120).build();
  if (soroban) tx = await tb.retry(() => rpc.prepareTransaction(tx));
  tx.sign(kp);
  const sent = await rpc.sendTransaction(tx);
  for (let i = 0; i < 60; i++) {
    const got = await tb.retry(() => rpc.getTransaction(sent.hash));
    if (got.status === "SUCCESS") return got;
    if (got.status === "FAILED") throw new Error("failed: " + sent.hash);
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error("timeout " + sent.hash);
}
const ledger = async () => (await tb.retry(() => rpc.getLatestLedger())).sequence;
async function waitPast(target) {
  while ((await ledger()) <= target) await new Promise((r) => setTimeout(r, 4000));
}

// Setup in Node: a seller with a test asset and a short auction.
const seller = sdk.Keypair.random();
const buyer = sdk.Keypair.random();
await fund(seller);
await fund(buyer);
const asset = new sdk.Asset("PAGE", seller.publicKey());
await submit(buyer, sdk.Operation.changeTrust({ asset }), false);
await submit(seller, sdk.Operation.createStellarAssetContract({ asset }), true);
const client = await sdk.contract.Client.from({
  contractId: contract, rpcUrl: net.rpcUrl, networkPassphrase: net.passphrase, publicKey: seller.publicKey(),
  ...sdk.contract.basicNodeSigner(seller, net.passphrase),
});
const created = await (await tb.retry(() => client.create({
  seller: seller.publicKey(),
  terms: {
    lot_token: asset.contractId(net.passphrase), pay_token: sdk.Asset.native().contractId(net.passphrase),
    supply: 10n * UNIT, lot_unit: UNIT, reserve: 9_700_000n, min_quantity: UNIT, min_deposit: UNIT,
    forfeit_bps: 100, allowlist: false, commit_ledgers: 18, reveal_ledgers: 14,
  },
}))).signAndSend();
const id = created.result.unwrap();
const auction = await tb.read(sdk, net, contract, "auction", { id });
console.log("auction", String(id), "buyer", buyer.publicKey());

const browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
const context = await browser.newContext({ acceptDownloads: true });
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
// The stand-in wallet: same method names and return shapes as the Varial SDK.
await page.exposeFunction("__signWithTestKey", async (xdr) => {
  const t = sdk.TransactionBuilder.fromXDR(xdr, net.passphrase);
  t.sign(buyer);
  return t.toXDR();
});
await page.addInitScript(({ address, passphrase }) => {
  window.freighterApi = {
    isConnected: async () => ({ isConnected: true }),
    requestAccess: async () => ({ address }),
    getNetwork: async () => ({ network: "TESTNET", networkPassphrase: passphrase }),
    signTransaction: async (xdr) => ({ signedTxXdr: await window.__signWithTestKey(xdr), signerAddress: address }),
  };
}, { address: buyer.publicKey(), passphrase: net.passphrase });
await page.route(/varial-sdk/, (route) => route.abort());

await page.goto(`${base}?contract=${contract}`);
await page.waitForFunction(() => window.StellarSdk !== undefined);
const lastLog = async () => (await page.locator("#log div").first().textContent()) || "";
// Waits until a log line written after `since` lines matches `re`, or an
// error line appears; returns that line.
async function waitLog(re, ms = 150000, since = 0) {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    const lines = await page.locator("#log div").evaluateAll((ds) => ds.map((d) => [d.textContent, d.className]));
    const fresh = lines.slice(0, Math.max(0, lines.length - since));
    const hit = fresh.find(([t]) => re.test(t)) || fresh.find(([, c]) => c === "bad");
    if (hit) return hit[0];
    await page.waitForTimeout(1000);
  }
  return await lastLog();
}
const logCount = () => page.locator("#log div").count();

// A named error.
await page.fill("#auctionId", "999999");
let n = await logCount();
await page.click("#load");
check("an unknown auction shows a named error", /NoAuction: There is no auction/.test(await waitLog(/NoAuction/, 30000, n)), await lastLog());

await page.fill("#auctionId", String(id));
await page.click("#connect");
await page.waitForFunction(() => /on Testnet/.test(document.getElementById("who").textContent));
check("connect shows the account on Testnet", true);
await page.click("#load");
await page.waitForFunction(() => document.querySelectorAll("#view tr").length > 10);
const viewText = await page.locator("#view").textContent();
check("load shows the reserve in XLM, read from the token", viewText.includes("0.97 XLM"), viewText.slice(0, 200));
check("load shows the lot token's symbol and decimals", viewText.includes("PAGE (7 decimals)"));
check("the price label names both tokens", (await page.locator("#priceLabel").textContent()) === "Price per 1 PAGE (XLM)");

await page.fill("#qty", "2");
await page.fill("#price", "0.985");
await page.fill("#deposit", "1");
n = await logCount();
await page.click("#seal");
check("a deposit below the cost is refused before sending", /at least 1\.97/.test(await waitLog(/at least/, 10000, n)), await lastLog());
await page.fill("#deposit", "10");
const [download] = await Promise.all([page.waitForEvent("download"), page.click("#seal")]);
const bidFile = join(await mkdtemp(join(tmpdir(), "tb-bid-")), "bid.json");
await download.saveAs(bidFile);
const bid = JSON.parse(await readFile(bidFile, "utf8"));
check("the bid file holds the commitment and salt", bid.commitment.length === 64 && bid.salt.length === 64 && bid.contract === contract);
n = await logCount();
await page.click("#commit");
check("commit is sent from the page", /commit: [0-9a-f]{64}/.test(await waitLog(/commit: [0-9a-f]{64}/, 150000, n)), await lastLog());

await waitPast(auction.commit_end);
await page.setInputFiles("#bidfile", bidFile);
n = await logCount();
await page.click("#reveal");
check("reveal is sent from the page with the bid file", /reveal: [0-9a-f]{64}/.test(await waitLog(/reveal: [0-9a-f]{64}/, 150000, n)), await lastLog());

await waitPast(auction.reveal_end);
n = await logCount();
await page.click("#settle");
check("settle is sent from the page", /settle: [0-9a-f]{64}/.test(await waitLog(/settle: [0-9a-f]{64}/, 150000, n)), await lastLog());
n = await logCount();
await page.click("#claimRefund");
let line = await waitLog(/claim refund returned/, 150000, n);
check("claim refund returns 8.06 XLM", line.includes('"80600000"'), line);
n = await logCount();
await page.click("#claimUnits");
line = await waitLog(/claim units returned/, 150000, n);
check("claim units returns 2 PAGE", line.includes('"20000000"'), line);
n = await logCount();
await page.click("#claimUnits");
line = await waitLog(/Claimed:/, 30000, n);
check("a second claim shows the Claimed error", /Claimed: This has already been claimed/.test(line), line);
const acct = await (await fetch(`https://horizon-testnet.stellar.org/accounts/${buyer.publicKey()}`)).json();
const held = acct.balances.find((x) => x.asset_code === "PAGE");
check("the buyer's account holds 2 PAGE", held && held.balance === "2.0000000", held && held.balance);

await page.setViewportSize({ width: 375, height: 740 });
const wide = await page.evaluate(() => document.documentElement.scrollWidth);
check("no horizontal scroll at 375 px", wide <= 375, String(wide));
check("no page errors", errors.length === 0, errors.join(" | "));

await browser.close();
server.close();
if (failed) {
  console.log(`${failed} check(s) failed`);
  process.exit(1);
}
console.log("all page checks passed");
