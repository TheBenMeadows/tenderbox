// Drives web/index.html in headless Chromium through a whole sale on
// testnet, both sides from the page: the seller opens an auction (with the
// form's checks), approves and revokes bidders, settles and claims; the
// buyer seals (bid file download), commits, reveals (bid file upload) and
// claims; plus named errors and a phone-width layout check.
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
const ledger = async () => (await tb.retry(() => rpc.getLatestLedger())).sequence;
async function waitPast(target) {
  while ((await ledger()) <= target) await new Promise((r) => setTimeout(r, 4000));
}

// Setup in Node: only two friendbot-funded accounts. The token, the
// trustline and the auction are all made from the page.
const seller = sdk.Keypair.random();
const buyer = sdk.Keypair.random();
await fund(seller);
await fund(buyer);
const stranger = sdk.Keypair.random().publicKey();
console.log("seller", seller.publicKey(), "buyer", buyer.publicKey());

const browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
const context = await browser.newContext({ acceptDownloads: true });
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
// The stand-in wallet: same method names and return shapes as the Varial SDK.
// It holds two accounts; the test switches between them as a person would in
// the wallet, and it signs with the key of the account the page asks for.
const keys = { [seller.publicKey()]: seller, [buyer.publicKey()]: buyer };
await page.exposeFunction("__signWithTestKey", async (xdr, address) => {
  const t = sdk.TransactionBuilder.fromXDR(xdr, net.passphrase);
  t.sign(keys[address]);
  return t.toXDR();
});
await page.addInitScript(({ first, passphrase }) => {
  window.__account = first;
  window.freighterApi = {
    isConnected: async () => ({ isConnected: true }),
    requestAccess: async () => ({ address: window.__account }),
    getNetwork: async () => ({ network: "TESTNET", networkPassphrase: passphrase }),
    signTransaction: async (xdr, opts) => ({
      signedTxXdr: await window.__signWithTestKey(xdr, (opts && opts.address) || window.__account),
      signerAddress: window.__account,
    }),
  };
}, { first: seller.publicKey(), passphrase: net.passphrase });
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
async function act(button, re, label) {
  const n = await logCount();
  await page.click(button);
  const line = await waitLog(re, 150000, n);
  check(label, re.test(line), line);
  return line;
}
async function become(kp) {
  await page.evaluate((a) => { window.__account = a; }, kp.publicKey());
  await page.click("#connect");
  await page.waitForFunction((a) => document.getElementById("who").textContent.includes(a), kp.publicKey());
}
async function termsMsg(re) {
  await page.waitForFunction((src) => new RegExp(src).test(document.getElementById("termsMsg").textContent), re.source, { timeout: 30000 });
  return page.locator("#termsMsg").textContent();
}

// A named error.
await page.fill("#auctionId", "999999");
await act("#load", /NoAuction: There is no auction/, "an unknown auction shows a named error");

// The seller opens an auction from the page.
await become(seller);
check("connect shows the account on Testnet", /on Testnet/.test(await page.locator("#who").textContent()));
await page.fill("#tCode", "PAGE");
await act("#deployToken", /set up token: [0-9a-f]{64}/, "the seller sets up its token from the page");
check("the token is put into the sell form", (await page.inputValue("#sLot")) === `PAGE:${seller.publicKey()}`);
await act("#deployToken", /already has an asset contract/, "setting it up again says it already exists");
await page.fill("#sPay", "native");
await page.fill("#sSupply", "10");
await page.fill("#sUnit", "1");
await page.fill("#sMinQty", "1");
await page.fill("#sMinDeposit", "1");
await page.fill("#sForfeit", "1");
await page.fill("#sCommit", "40");
await page.fill("#sReveal", "16");
await page.fill("#sReserve", "0");
check("the form refuses a reserve of 0 in plain words", /reserve must be more than zero/.test(await termsMsg(/reserve must/)));
await page.fill("#sReserve", "0.97");
await page.fill("#sMinQty", "0.05");
check("the form refuses a smallest quantity below 1/99 of the supply", /at least 1\/99 of the supply, 0\.1010102/.test(await termsMsg(/1\/99/)));
await page.fill("#sMinQty", "1");
await page.fill("#sForfeit", "0");
check("the form refuses a forfeit of 0", /forfeit must be between/.test(await termsMsg(/forfeit must/)));
await page.fill("#sForfeit", "1");
await page.check("#sAllow");
check("the form accepts the corrected terms and states the deposit floor", /Looks good: 10 PAGE for XLM; every deposit must be at least 1 XLM/.test(await termsMsg(/Looks good/)));
const opened = await act("#create", /opened auction \d+/, "the seller opens the auction from the page");
const id = BigInt(/opened auction (\d+)/.exec(opened)[1]);
check("the auction id field now holds the new auction", (await page.inputValue("#auctionId")) === String(id));
const auction = await tb.read(sdk, net, contract, "auction", { id });
check("the auction on chain has the page's terms", auction.terms.reserve === 9_700_000n && auction.terms.supply === 10n * UNIT && auction.terms.allowlist === true && auction.terms.forfeit_bps === 100);

await page.fill("#sBidders", `${buyer.publicKey()}\n${stranger}`);
await act("#approve", /approve: [0-9a-f]{64}/, "the seller approves two bidders from the page");
await page.fill("#sBidders", stranger);
await act("#revoke", /revoke: [0-9a-f]{64}/, "the seller revokes one of them");
const approved = await Promise.all([buyer.publicKey(), stranger].map((x) => tb.read(sdk, net, contract, "approved", { id, bidder: x })));
check("after approve and revoke only the buyer is approved", approved[0] === true && approved[1] === false);
await page.fill("#sBidders", "not-an-address");
await act("#approve", /not an address/, "a malformed address is refused before sending");

// The buyer bids.
await become(buyer);
await act("#trustLot", /trust lot token: [0-9a-f]{64}/, "the buyer adds a trustline for the lot token from the page");
await act("#load", /loaded auction/, "the buyer loads the auction");
const viewText = await page.locator("#view").textContent();
check("the buyer sees that it is approved", viewText.includes("You are approvedyes"), viewText.slice(-200));
check("load shows the reserve in XLM, read from the token", viewText.includes("0.97 XLM"));
check("load shows the lot token's symbol and decimals", viewText.includes("PAGE (7 decimals)"));
check("the price label names both tokens", (await page.locator("#priceLabel").textContent()) === "Price per 1 PAGE (XLM)");

await page.fill("#qty", "2");
await page.fill("#price", "0.985");
await page.fill("#deposit", "1");
await act("#seal", /at least 1\.97/, "a deposit below the cost is refused before sending");
await page.fill("#deposit", "10");
const [download] = await Promise.all([page.waitForEvent("download"), page.click("#seal")]);
const bidFile = join(await mkdtemp(join(tmpdir(), "tb-bid-")), "bid.json");
await download.saveAs(bidFile);
const bid = JSON.parse(await readFile(bidFile, "utf8"));
check("the bid file holds the commitment and salt", bid.commitment.length === 64 && bid.salt.length === 64 && bid.contract === contract);
await act("#commit", /commit: [0-9a-f]{64}/, "commit is sent from the page");

// The seller cannot revoke a bidder who has committed.
await become(seller);
await page.fill("#sBidders", buyer.publicKey());
await act("#revoke", /AlreadyBid:/, "revoking a bidder who committed shows AlreadyBid");

await waitPast(auction.commit_end);
await become(buyer);
await page.setInputFiles("#bidfile", bidFile);
await act("#reveal", /reveal: [0-9a-f]{64}/, "reveal is sent from the page with the bid file");

await waitPast(auction.reveal_end);
await become(seller);
await act("#settle", /settle: [0-9a-f]{64}/, "the seller settles from the page");
await page.waitForFunction(() => /settled/.test(document.getElementById("view").textContent));
const sv = (await page.locator("#view").textContent()).replace(/\s+/g, " ");
check("the seller's view shows one bid committed and revealed", sv.includes("Bids committed1") && sv.includes("Bids revealed1"), sv.slice(0, 300));
check("the seller's view shows what the auction still owes", sv.includes("This auction still owes10 XLM and 10 PAGE"), sv);
const bookText = await page.locator("#book").textContent();
check("the book table lists the buyer's 2 PAGE won", bookText.includes(buyer.publicKey()) && /Won/.test(bookText), bookText);
let line = await act("#claimSeller", /claim as seller returned/, "the seller claims from the page");
check("the seller gets 8 unsold PAGE and 1.94 XLM", line.includes('["80000000","19400000"]'), line);

await become(buyer);
line = await act("#claimRefund", /claim refund returned/, "the buyer claims the refund");
check("claim refund returns 8.06 XLM", line.includes('"80600000"'), line);
line = await act("#claimUnits", /claim units returned/, "the buyer claims the units");
check("claim units returns 2 PAGE", line.includes('"20000000"'), line);
await act("#claimUnits", /Claimed: This has already been claimed/, "a second claim shows the Claimed error");
const acct = await (await fetch(`https://horizon-testnet.stellar.org/accounts/${buyer.publicKey()}`)).json();
const held = acct.balances.find((x) => x.asset_code === "PAGE");
check("the buyer's account holds 2 PAGE", held && held.balance === "2.0000000", held && held.balance);
const end = await tb.read(sdk, net, contract, "auction", { id });
check("the auction owes nothing at the end", end.owed_pay === 0n && end.owed_lot === 0n);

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
