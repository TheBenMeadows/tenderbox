// Headless checks for the web page's client code (tenderbox.js).
//
//   cd web && npm install && node test.mjs [contract id]
//
// 1. The browser commitment function matches the fixed vector that the
//    contract tests and scripts/commitment.sh also check.
// 2. With a contract id (argument or TENDERBOX_CONTRACT), read-only calls run
//    against that testnet contract, and the contract's own `commitment` view
//    must agree with the local function on random inputs, which also checks
//    how the page encodes u64, address, i128 and bytes arguments.
import * as sdk from "@stellar/stellar-sdk";
import * as tb from "./tenderbox.js";
import { readFileSync, writeFileSync, mkdtempSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "ok  " : "FAIL"}  ${name}${detail ? "  " + detail : ""}`);
  if (!ok) failed++;
}

const VECTOR = "c220572aa00fe37521a2cee86d5f2347cf13995364d5c87f523fd146c3958fef";
const addr = "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7";
const got = await tb.commitment(7n, addr, 3n, 1250000n, "ab".repeat(32));
check("commitment matches the fixed vector", got === VECTOR, got);
check("amount parsing", tb.parseAmount("2.5") === 25000000n && tb.fmt(25000000n) === "2.5");
check("18-decimal amounts", tb.parseAmount("0.985", 18) === 985000000000000000n && tb.fmt(1500000000000000000n, 18) === "1.5");
check("random salts are 32 bytes", /^[0-9a-f]{64}$/.test(tb.randomSalt()));

// The page's own script must at least parse.
const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const inline = /<script type="module">([\s\S]*?)<\/script>/.exec(html);
let parses = false;
if (inline) {
  const f = join(mkdtempSync(join(tmpdir(), "tb-page-")), "page.mjs");
  writeFileSync(f, inline[1]);
  try {
    execFileSync(process.execPath, ["--check", f], { stdio: "pipe" });
    parses = true;
  } catch (e) {
    console.log(String(e.stderr));
  }
}
check("index.html module script parses", parses);

// Error codes are shown by name.
check("contract errors are named", tb.explain(new Error("HostError: Error(Contract, #21)")).startsWith("NotApproved:"));
check("every contract error has a name", Array.from({ length: 27 }, (_, i) => tb.ERRORS[i + 1]).every(Boolean));
// The page rounds a bid's cost up, like the contract.
check("cost rounds up", tb.cost(4n, 2n, 3n) === 3n && tb.cost(3n, 2n, 3n) === 2n);

// Subresource Integrity: the hashes in index.html match what the CDNs serve,
// and the page loads nothing else from outside its own folder.
const scripts = [...html.matchAll(/<script src="([^"]+)" integrity="([^"]+)" crossorigin="anonymous"><\/script>/g)];
check("both CDN scripts carry an integrity hash", scripts.length === 2);
for (const [, url, integrity] of scripts) {
  try {
    const body = Buffer.from(await (await fetch(url)).arrayBuffer());
    const want = "sha384-" + createHash("sha384").update(body).digest("base64");
    check("integrity hash matches " + url.split("/").slice(-3).join("/"), want === integrity);
  } catch (e) {
    check("fetch " + url, false, String(e));
  }
}
const absolute = [...html.matchAll(/(?:src|href)="([^"]+)"/g)].map((m) => m[1]).filter((u) => !u.startsWith("./") && !u.startsWith("data:") && !scripts.some((x) => x[1] === u));
check("every other URL in the page is relative or inline", absolute.length === 0, absolute.join(" "));

const contract = process.argv[2] || process.env.TENDERBOX_CONTRACT;
if (contract) {
  const net = tb.TESTNET;
  const count = await tb.read(sdk, net, contract, "count");
  check("count", typeof count === "bigint" && count >= 1n, String(count));
  const a = await tb.read(sdk, net, contract, "auction", { id: 1n });
  check("auction 1 decodes", typeof a.terms.supply === "bigint" && a.seller.startsWith("G"), `seller ${a.seller}`);
  const lotInfo = await tb.tokenInfo(sdk, net, a.terms.lot_token);
  const payInfo = await tb.tokenInfo(sdk, net, a.terms.pay_token);
  check("token decimals and symbols read from the tokens", Number.isInteger(lotInfo.decimals) && Number.isInteger(payInfo.decimals), `${lotInfo.symbol} ${lotInfo.decimals}, ${payInfo.symbol} ${payInfo.decimals}`);
  const book = await tb.read(sdk, net, contract, "book", { id: 1n });
  check("book decodes", Array.isArray(book), `${book.length} entries`);
  const phase = await tb.read(sdk, net, contract, "phase", { id: 1n });
  check("phase decodes", Number(phase) >= 0 && Number(phase) <= 3, String(phase));
  for (let i = 0; i < 3; i++) {
    const v = {
      id: BigInt(1 + Math.floor(Math.random() * 1e9)),
      bidder: sdk.Keypair.random().publicKey(),
      quantity: BigInt(Math.floor(Math.random() * 1e15)),
      price: BigInt(1 + Math.floor(Math.random() * 1e6)),
      salt: tb.randomSalt(),
    };
    const onChain = tb.bytesToHex(await tb.read(sdk, net, contract, "commitment", v));
    const local = await tb.commitment(v.id, v.bidder, v.quantity, v.price, v.salt);
    check(`contract commitment view agrees (case ${i + 1})`, onChain === local, local);
  }

  // The page's terms check refuses exactly what the contract's create
  // refuses, with the same error. Each case is simulated against the
  // contract (nothing is sent).
  const base = {
    lot_token: a.terms.lot_token, pay_token: a.terms.pay_token, supply: 1000n * tb.UNIT, lot_unit: tb.UNIT,
    reserve: tb.parseAmount("0.5"), min_quantity: 100n * tb.UNIT, min_deposit: tb.UNIT, forfeit_bps: 2000,
    allowlist: false, commit_ledgers: 120, reveal_ledgers: 60,
  };
  check("the page accepts the default sell terms", tb.checkTerms(base) === null);
  const cases = {
    "supply 0": { supply: 0n },
    "lot unit 0": { lot_unit: 0n },
    "reserve 0": { reserve: 0n },
    "smallest quantity above the supply": { min_quantity: 1001n * tb.UNIT },
    "smallest quantity below 1/99 of the supply": { min_quantity: 10n * tb.UNIT },
    "smallest deposit 0": { min_deposit: 0n },
    "forfeit 0": { forfeit_bps: 0 },
    "forfeit above 100%": { forfeit_bps: 10_001 },
    "commit window 0": { commit_ledgers: 0 },
    "reveal window too long": { reveal_ledgers: 1_000_001 },
    "same token twice": { pay_token: a.terms.lot_token },
    "smallest bid's cost does not fit": { reserve: (1n << 126n), lot_unit: 1n, min_quantity: 100n * tb.UNIT },
  };
  const seller = sdk.Keypair.random().publicKey();
  for (const [name, change] of Object.entries(cases)) {
    const terms = { ...base, ...change };
    const page = tb.checkTerms(terms);
    let chain = "accepted";
    try {
      await tb.read(sdk, net, contract, "create", { seller, terms });
    } catch (e) {
      const m = /Error\(Contract, #(\d+)\)/.exec(String(e.message || e));
      chain = m ? Number(m[1]) : "other error";
    }
    check(`terms check matches the contract: ${name}`, page !== null && page.code === chain, `page ${page && page.code} (${page && page.text}), contract ${chain}`);
  }
} else {
  console.log("skip  read-only testnet calls (pass a contract id)");
}

if (failed) {
  console.log(`${failed} check(s) failed`);
  process.exit(1);
}
console.log("all checks passed");
