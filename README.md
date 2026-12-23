# Tenderbox

Tenderbox is a Soroban contract and a small web page for selling a tokenized bill (or any Stellar token) to a set of approved buyers in a sealed-bid, single-price auction, the way US Treasury bills are auctioned. The issuer escrows the units for sale and names the payment token. Approved buyers send a hidden bid (how many units, and the most they will pay per unit, for example 0.985 dollars for a bill with a face value of 1) with a deposit. Once bids are revealed, units go to the highest prices first, and every winner pays the same price per unit: the highest price that lost a unit, or the issuer's reserve if no unit above the reserve went unsold.

With one unit for sale this is the classic second-price (Vickrey) auction. With many units and one unit per buyer it is the (N+1)th-price auction. In both cases bidding what the units are really worth to you is the best strategy among honest bidders, because your own bid decides whether you win, not what you pay.

Author: Benjamin Meadows. License: MIT.

## Who it is for

The user it is built for is an issuer of a regulated tokenized asset on Stellar (a bill, a fund share, a bond) running a primary sale or a new tranche to its approved investors. That issuer usually sets AUTH_REQUIRED on the asset, so only accounts it has authorized can hold it, and needs the auction to admit only those investors. Tenderbox covers that case: the seller can turn on an allowlist and revoke an approval before the investor commits, prices are fixed-point so a discount price like 0.985 can be bid, and the testnet demo is a bill sale on an AUTH_REQUIRED asset paid in a test dollar.

It also works as a plain auction primitive for any Stellar Asset Contract token, for example a fixed allocation of a new asset sold at one fair price instead of first come, first served.

## How it works

1. `create(seller, terms)`: the seller names the lot token, the payment token, the units for sale, the price unit, a reserve price, the smallest quantity a bid may ask for, the smallest deposit, the share of a deposit that is forfeited if the bid is never revealed (at least 1 basis point), whether only approved addresses may bid, and the lengths of the commit and reveal windows in ledgers. The units move into the contract.
2. `approve(id, bidders)` and `revoke(id, bidders)`: with the allowlist on, the seller approves buyers during the commit window, and can withdraw an approval until that buyer has committed. A committed bid cannot be removed; `revoke` of a list that contains a committed bidder fails and changes nothing.
3. `commit(id, bidder, commitment, deposit)`: during the commit window a bidder sends the SHA-256 commitment of (auction id, bidder address, quantity, price, salt) and a deposit in the payment token. Nobody, the seller included, can read the bid. The deposit must cover the bid's cost, so a bidder who wants to hide the size of the bid deposits more than it costs.
4. `reveal(id, bidder, quantity, price, salt)`: during the reveal window the bidder discloses the bid. The contract checks it against the commitment and the deposit.
5. `settle(id)`: after the reveal window anyone can settle. Revealed bids at or above the reserve are ranked by price, the earlier commit first on a tie, and filled in that order until the units run out; the last bid filled may be filled in part. Every winner pays the clearing price.
6. Claims: settlement pays nobody. Each bidder calls `claim_refund` for its payment-token refund and `claim_units` for the lot-token units it won (or `claim` for both); the seller calls `claim_seller` for the proceeds and any unsold units.

## Prices, rounding and bounds

- **Price scale.** `lot_unit` is the number of lot-token base units one quoted price buys; for a 7-decimal Stellar asset quoted per whole token it is 10,000,000. `reserve` and every bid price are in payment-token base units per `lot_unit`. With a 7-decimal payment token, a price of 9,850,000 is 0.985 payment tokens per lot token. Quantities are in lot-token base units.
- **Rounding.** A bid of `q` base units at price `p` costs `cost(q, p) = ceil(q * p / lot_unit)` payment base units. That is what the deposit must cover at reveal, and what a winner pays for the `f` units it won at the clearing price `P`: `ceil(f * P / lot_unit)`. Each winner therefore pays at most one payment base unit more than the exact amount, and that dust goes to the seller. The seller's proceeds are the sum of the winners' payments, computed at settlement, so the tokens add up exactly: every deposit is split into a refund, a payment to the seller and, for a sealed bid, a locked forfeit. Because the clearing price is at most each winner's own price and `f` is at most its quantity, a winner's payment never exceeds its deposit.
- **Overflow.** All amounts are `i128`. `q * p` is computed with a checked multiply; a reveal whose product overflows is refused as `OverDeposit` (a deposit could never cover it). At `create`, `min_quantity * reserve` and `min_quantity * 99` are checked the same way and refused as `BadReserve` and `BadMinQuantity`. Every later product is bounded by one already checked (`f <= q`, `P <= p`), and every sum is bounded by deposits the contract actually holds. Release builds also keep Rust's overflow checks on.
- **Bounded work, no bid cap.** Commits are stored one per bidder, so any number of buyers can bid. Revealed bids enter a book sorted by price, and a bid leaves the book as soon as the bids above it hold more units than are for sale, because it can then neither win a unit nor set the price. `create` requires `supply <= 99 * min_quantity`, which keeps the book at 100 bids or fewer. `settle` reads and writes only the auction and its book. Measured in the test suite with 300 bidders on one auction (`many_bidders_keep_the_book_bounded`, which asserts the bounds): the book peaked at 100 bids, the most expensive reveal used 3.4 million CPU instructions, and settlement used 3.5 million instructions and 2.1 MB of memory. Testnet allows 400 million instructions and 40 MB per transaction (read with `stellar network settings` on 2026-12-22).

## What the contract enforces

- **Dust bids do not block anyone.** Every deposit must be at least `max(min_deposit, cost(min_quantity, reserve))`, the cost of the smallest valid bid, and since there is no cap, cheap bids cannot fill up an auction.
- **Not revealing costs something.** A bid that is never revealed cannot win and forfeits `forfeit_bps` of its deposit; `create` refuses 0. Forfeits are locked in the contract for good and shown by `locked(token)`. They go to nobody: if they went to the seller, a seller could shill-bid and recover them, and if they went to the other bidders, a seller could collect them through its own revealed shill bids.
- **Allowlist per auction.** With `allowlist` on, only addresses the seller approved for that auction can commit; an approval for one auction does not admit anyone to another.
- **Refunds never wait for the lot token.** `claim_refund` pays only the payment token. On an AUTH_REQUIRED asset the issuer decides who can hold the lot token, so if the refund were tied to the units, an issuer could hold a winner's refund by not authorizing the winner. `claim_units` fails without changing anything while the bidder is not authorized, and can be retried later.
- **Pull payments.** No call pays an address other than the caller. If `settle` paid everyone, one unauthorized account would block the whole auction.
- **Per-auction accounting.** Each auction tracks what it still owes in each token (`owed_pay`, `owed_lot`), and no claim can take more than its own auction holds. For each token the contract's balance equals `owed(token) + locked(token)`; the tests check this after every step.
- **Storage stays live.** Every state-changing call extends the entries it touches (auction, book, bids, approvals) and the contract instance to at least the end of the auction's windows plus a 7-day claim period (120,960 ledgers at 5 seconds). `create` refuses windows that cannot fit the network's maximum entry lifetime (3,110,400 ledgers on testnet). A claim made later still works on the network, because Soroban restores an archived entry when a transaction uses it, for a fee. The Soroban test environment cannot simulate that restore, so it is not tested here.
- **Copied commitments are useless.** The commitment includes the bidder's address.

## What is not prevented

- **Shill bids by the seller.** A seller can bid through other accounts it controls. The attack the forfeit addresses is a ladder: commit several sealed bids at different prices and, near the end of the reveal window, reveal only the one just below the marginal winning bid, so every winner pays that price. Under the current rules each unused rung loses at least `floor(deposit_floor * forfeit_bps / 10000)`, locked for good, plus fees; the revealed rung costs nothing if it loses and makes the seller buy back its own units at the clearing price if it wins. The gain is at most `(shill price - honest price) * units sold / lot_unit`. In the demo's terms one unused rung costs at least 388 TUSD (20 percent of the 1,940 TUSD floor), while raising the price of 100,000 bills by 0.0001 earns 10 TUSD, so a ladder pays only if the seller can place a rung within a few hundredths of the true margin, and each extra rung costs another 388. I did not add a further rule: the deposit floor is already tied to the cost of the smallest valid bid and the forfeit is already a share of the deposit, and any stricter rule (for example a minimum quantity close to the supply) would also shut out small honest buyers. Buyers should look at `min_deposit` and `forfeit_bps` before bidding; after the reveal window, `bid_count - revealed_count` and `sealed_forfeit` show how many bids stayed sealed and what they forfeited.
- A bidder can likewise keep a second sealed bid as a walk-away option, at the same cost.
- A bidder who wants several units can sometimes lower the clearing price by asking for fewer, as in any uniform-price auction. Truthful bidding is the best strategy only when each bidder wants one unit.
- The deposit is public, so it shows an upper bound on the bid's cost. There is no zero-knowledge privacy.
- There is no way to cancel an auction once it is open.

## Token assumptions

Tenderbox is written for Stellar Asset Contracts (classic assets and native XLM) and for SEP-41 tokens that behave like them:

- A transfer moves exactly the amount asked. `create` and `commit` check the contract's balance before and after and refuse a token that delivers a different amount (`TokenMismatch`), so fee-on-transfer tokens cannot be used. Rebasing tokens, whose balances change without transfers, are not supported and are not detected.
- The issuer of an asset with clawback enabled can claw back from the contract, and the issuer of a revocable asset can deauthorize the contract. Either one leaves the contract short in that token, and the last claims in that token fail. Per-auction accounting stops one auction from paying out another auction's escrow, but the tokens sit in one balance per token, so a clawback by an issuer reduces what every auction in that token can pay. Auctions in other tokens are not affected. Before bidding, check the lot and payment assets' flags; the demo's TBILL has AUTH_REQUIRED but not clawback.
- With AUTH_REQUIRED, the issuer must authorize the Tenderbox contract to hold the asset (`set_authorized` on the asset contract) and authorize each buyer's trustline. The demo does both.

## How this differs from other Soroban auctions

Sealed-bid auctions on Soroban are common, so to be precise about what this one adds: Tenderbox sells many units in one auction at one clearing price with partial fills and fixed-point prices, rather than a single item; it accepts any number of bidders while keeping settlement bounded; it has a per-auction seller allowlist with revoke and runs on an AUTH_REQUIRED asset for the regulated case, with refunds that the issuer cannot hold; it makes not revealing cost a locked forfeit; and its rules are tested against an independent model and a mutation check, including authorization. This section compares against designs, not against named projects.

## How to run

The clone URL below is a placeholder until the repository is published:

```
git clone https://github.com/TheBenMeadows/tenderbox    # PLACEHOLDER: replace with the published URL
cd tenderbox
```

Prerequisites:

- Rust 1.91 or later with the `wasm32v1-none` target: `rustup target add wasm32v1-none`
- Stellar CLI 30.0.1. Contracts on soroban-sdk 30 must be built with `stellar contract build` from CLI 30 or later. Fastest is the release binary, for example on Linux x86-64:

  ```
  curl -fsSL -o /tmp/stellar-cli.tar.gz https://github.com/stellar/stellar-cli/releases/download/v30.0.1/stellar-cli-30.0.1-x86_64-unknown-linux-gnu.tar.gz
  mkdir -p ~/.local/bin && tar xzf /tmp/stellar-cli.tar.gz -C ~/.local/bin && export PATH=$HOME/.local/bin:$PATH
  ```

  The `export` lasts for the current shell; add it to your shell profile to keep it. On macOS (Apple silicon) use `stellar-cli-30.0.1-aarch64-apple-darwin.tar.gz` from the same release, or `brew install stellar-cli`. Building from source (`cargo install --locked stellar-cli --version 30.0.1`) also works but takes many minutes.
- `bash`, `curl`, `sed`, `od`, and `sha256sum` (Linux) or `shasum` (macOS)
- `python3`, for the mutation check and for serving the web page locally
- Node.js 22 or later, only for the web page's headless tests (and a headless Chromium for `test-page.mjs`)

Test and build (the first `cargo test` compiles about 250 crates and took about 10 minutes on a busy 12-core Linux machine; the tests then take about 7 minutes on that machine, most of it the 300-bidder test and the model test):

```
cargo test
stellar contract build
```

Run a full bill sale on testnet, the one command that starts the demo:

```
scripts/testnet-demo.sh
```

No environment variables are required. The script needs friendbot and `https://soroban-testnet.stellar.org`, and takes about 15 minutes, mostly waiting for the windows. It creates eight throwaway identities funded by friendbot (deployer, dollar, seller, alice, bob, carol, erin, dave) and stores their keys outside the repository in `~/.config/tenderbox-demo` (set `TENDERBOX_CONFIG_DIR` to change it; a second run reuses them). Then:

- dollar issues TUSD, a test dollar, and pays each buyer 100,000 TUSD;
- the seller issues TBILL, a bill with a face value of 1 TUSD, sets AUTH_REQUIRED, and authorizes alice, bob, carol and erin to hold it (not dave);
- deployer uploads and deploys the contract, and the seller authorizes the contract to hold TBILL;
- auction 1 sells 100,000 TBILL for TUSD to alice, bob, carol and erin only, with a reserve of 0.97, a minimum bid of 2,000 TBILL, a 1,000 TUSD minimum deposit and a 20 percent forfeit;
- dave tries to commit and must be refused (`NotApproved`);
- carol bids 30,000 at 0.9900, alice 60,000 at 0.9875 and bob 50,000 at 0.9850, all revealed; erin bids 20,000 at 0.9950 with a 25,000 TUSD deposit and never reveals.

Expected result: carol gets 30,000 TBILL, alice 60,000 and bob 10,000 of his 50,000, all at 0.985 TUSD (bob's price, the highest that lost a unit). Refunds: carol 450, alice 900, bob 40,150 and erin 20,000 TUSD, with erin's 5,000 locked. The seller receives 98,500 TUSD. Each refund and each unit claim is a separate call, and the script checks every amount against the on-chain return values and balances and prints `RESULT: OK` only if all of them match; otherwise it exits non-zero. It then opens auction 2 and leaves it open: dollar sells 1,000 TNOTE (a plain test asset it issues, with no authorization flags; the seller's account cannot issue one because AUTH_REQUIRED applies to every asset an account issues) for testnet XLM, reserve 0.5 XLM, no allowlist, commits open for 400,000 ledgers (about 23 days), so it can be viewed, and bid on, from the web page. Optional: `COMMIT_LEDGERS`, `REVEAL_LEDGERS` and `OPEN_COMMIT_LEDGERS` set the window lengths (defaults 36, 20 and 400,000).

Testnet fees vary: in one run on 2026-12-22 the Wasm upload cost about 7,700 testnet XLM and opening an auction about 1,150, against the 10,000 that friendbot gives each account, while later runs the same day paid well under 1 XLM for each. A separate `deployer` identity pays for the upload so the seller keeps its XLM either way.

To compute a commitment for your own bid without sending it to anyone:

```
scripts/commitment.sh <auction id> <your address> <quantity> <price> <64 hex characters of salt>
```

## Web page

`web/index.html` is a static page with no build step. It loads the Stellar JS SDK 17.4.0 and the Varial (formerly Freighter) wallet SDK 7.0.0 from pinned CDN URLs with Subresource Integrity hashes, and everything else by relative URL, so it works from any folder of any static host. It lets a buyer view an auction, seal a bid (quantity in lot tokens, price as a decimal such as 0.985, deposit), commit, reveal, settle and claim the refund and the units separately on testnet. The commitment and the salt are made in the browser and saved to a bid file the buyer must keep for the reveal; the reveal checks that the file is for this contract, auction and account. Contract errors are shown by name (for example `NotApproved: The seller has not approved this address for this auction.`). On connect, the page checks that the wallet is on Testnet.

Open it locally (a wallet extension does not talk to `file://` pages, so serve the folder):

```
python3 -m http.server 8000 --directory web
```

Then open http://localhost:8000/?contract=CONTRACT_ID with the Varial or Freighter extension installed and set to Testnet, and the account funded on testnet. Without `?contract=`, the page uses the contract from the run below; set the auction id to 2 to see the open auction.

GitHub Pages: the page can be served from the repository as it is. In the repository's Settings, Pages, choose "Deploy from a branch", branch `main`, folder `/ (root)`; the page is then at `https://<owner>.github.io/<repository>/web/`. The repository includes an empty `.nojekyll` so the files are served as they are. Nothing has been enabled.

Headless checks of the page's code (the same `web/tenderbox.js` module the page uses):

```
cd web && npm ci && node test.mjs CONTRACT_ID
```

`test.mjs` checks the browser commitment function against the fixed vector, that the page's own script parses, that every contract error has a name, the page's rounding, that the integrity hashes match what the CDNs serve and that every other URL in the page is relative; then it runs read-only calls (`count`, `auction`, `book`, `phase`) against the testnet contract and compares the contract's own `commitment` view with the local function on random inputs, which also checks how the page encodes each argument type.

```
cd web && node test-write.mjs YOUR_OWN_CONTRACT_ID
```

`test-write.mjs` runs the page's write path on testnet with a local key in place of the wallet: it funds two throwaway accounts, opens a small auction priced at 0.985 per token, and uses the page's own `commitment`, `cost`, `send`, `read` and `explain` functions to commit, reveal, settle and claim the refund and the units, checking every amount. It opens a new auction on the contract you give it, so point it at your own deployment (for example the one your demo run printed), not the one below. It takes about three minutes.

```
cd web && npx playwright-core install chromium-headless-shell && node test-page.mjs YOUR_OWN_CONTRACT_ID
```

`test-page.mjs` drives the page itself in headless Chromium, served from a sub-path to prove the relative URLs work, through a whole auction it opens on the contract you give it: a named error for an unknown auction, connect, load, a deposit below the bid's cost refused before sending, seal with the bid file downloaded, commit, reveal with the bid file uploaded, settle, claim the refund (8.06 XLM), claim the units (2 tokens, confirmed on Horizon), a second claim refused with `Claimed`, no horizontal scroll at 375 pixels, and no page errors. A wallet extension cannot run in headless Chromium, so the test blocks the Varial script and gives the page a stand-in `window.freighterApi` with the same method names and return shapes (`isConnected`, `requestAccess`, `getNetwork`, `signTransaction`) that signs with a throwaway testnet key. If you already have a Chromium, set `CHROMIUM` to its path instead of installing one. It takes about five minutes.

Not tested: the real Varial or Freighter extension (its connect and signing prompts, and its network setting), which no headless test can load.

## Tests

`cargo test` runs 28 tests:

- Unit tests (`src/test.rs`): single-unit second price; a multi-unit auction with a partial fill; an exact fill priced at the highest losing bid; an undersubscribed auction priced at the reserve; a bill sale at 0.985 with fixed-point prices; rounding, where each winner's cost is rounded up and the seller's proceeds are the sum of those payments, and a deposit one base unit short of the rounded cost is refused; a sealed bid that forfeits 25 percent while the seller gets none of it; ties, including a tie on a partially filled bid revealed in reverse order; every refusal (reserve 0, forfeit 0, lot unit 0, quantity 0, quantity below the minimum, low deposit, windows, claims before settlement and twice, both overflow refusals at `create`, and others); the overflow path in a bid's cost; the allowlist; that an approval for one auction does not admit the bidder to another; that an approval made at the start of a 300,000-ledger commit window still works at the end of it; revoke, which works before a commit and fails, changing nothing, after one; that the windows must fit the maximum entry lifetime; a copied commitment; a winner the issuer will not authorize for the lot token, who still claims the refund and claims the units once authorized; a fee-taking token being refused; events; storage lifetimes of the auction, the book, a revealed bid and a sealed bid through the windows and the claim period; 300 bidders on one auction with the bounded book compared with clearing over every bid and its cost bounds asserted; and `scripts/commitment.sh` run on four inputs and compared with the contract.
- Authorization tests (`src/auth_test.rs`): each entry point is called with recorded authorization and the test checks which address authorized which function; then it is called with only a different address's authorization mocked and must fail, and with no authorization at all. `settle` must need none.
- A model-based property test (`src/model_test.rs`, proptest, random sequences of up to 39 calls by five actors across several auctions with price units of 1, 2, 3 and 5 and forfeits from 0 to 100 percent). The model keeps every revealed bid and clears unit by unit, a different method from the contract's bounded book, and computes rounding and forfeits with its own plain arithmetic instead of the contract's functions. After every step the test checks that both agree on every refusal, payout, wallet balance, approval and result, that each token's balance equals what is owed plus what is locked, that the per-auction accounts add up to the per-token totals, and that no token is created or lost. It runs 32 sequences by default; set `TB_CASES` for more.
- A second property test: with one unit, the winner is the highest valid bid and pays the larger of the reserve and the highest other bid.

`python3 scripts/mutate.py` plants 40 deliberate bugs in the contract one at a time, including the removal of each of the nine `require_auth` calls, and checks that the tests catch each one. A mutant counts as killed only when at least one test fails, and the script prints which tests caught it; a build failure or a run that fails without a failing test is reported as an error. It writes scratch copies to the system temporary directory (set `TMPDIR` to move them) and runs the capacity test with 130 bidders (`TB_BIDDERS`) to save time.

Results on 2026-12-23 (Linux x86-64, Rust 1.95, Stellar CLI 30.0.1, soroban-sdk 30.1): `cargo test` reports `test result: ok. 28 passed; 0 failed`. `python3 scripts/mutate.py` reports `40 of 40 mutants killed`, in the work copy and again in a clean clone. Besides each of the nine `require_auth` removals, the mutants include: losing bids never set the price; bids below the reserve enter the book; a tie goes to the later commit; sealed bids forfeit nothing; forfeits go to the seller; a reveal may cost more than the deposit; costs round down; proceeds computed on the total rather than per winner; an approval for auction 1 admits a bidder to every auction; approvals are not kept live; revoke removes a bidder who already committed; a forfeit, reserve or lot unit of 0 is accepted; the window bound ignores the maximum TTL; the book drops a bid that can still set the price, or never drops one; storage TTL is never extended; fee-taking tokens are accepted; units or a refund can be claimed twice; and a refund does not reduce the auction's account. The work-copy run took 86 minutes on a loaded 12-core machine. `node test.mjs` (against the contract below and against a fresh one), `node test-write.mjs` and `node test-page.mjs` (against a fresh one) printed `all checks passed`, `all write-path checks passed` and `all page checks passed`.

## On testnet

Run of `scripts/testnet-demo.sh` on 2026-12-23 (00:07 UTC). Every check printed `ok`, ending with `RESULT: OK - every payout, the clearing price and the final balances match`. Dave's refused commit fails in simulation (`Error(Contract, #21)`, NotApproved), so it has no transaction. The network already had this Wasm hash from an earlier run that day, so this run skipped the upload (the CLI prints "Skipping install because wasm already installed"); the upload transaction is listed first below. The 20 trustline, payment and buyer-authorization transactions are in the run log and not repeated here.

- Tenderbox contract: `CBXQLWCGS4LEYX5KFUASXYCRRDINM32MAF6KTAQQ27KAIPR3SOOI5KF5` (https://stellar.expert/explorer/testnet/contract/CBXQLWCGS4LEYX5KFUASXYCRRDINM32MAF6KTAQQ27KAIPR3SOOI5KF5), deployed by `deployer` `GAGIPBLWFCWGXNWWHTYKXULZVYQ2JBVAIAQOH4ZCFAAOFVC3FRHHRI75`
- Wasm hash: `77865164aede92ddf48fce1ab1f2e664af49caa4f9bcdeb1d8b1031d8428be94`
- TBILL asset contract (AUTH_REQUIRED, issuer and seller `GAZQUOJCF3IMJD7DJU2VLCMKXXB7EMIGL7IB5U7TSB7QPF6TNBHPEX6D`): `CBMGWA5KI7MEZ7PRBTMRIJTSNTXFERERTT5NGWS6XN56WSFRFULE7PNR`
- TUSD asset contract (issuer `dollar` `GDJ7YBZJSZVWSSP2GLTYGQ6TPNXJKAXO4KWMZCCSTK6OHSN7FM2E6N2Z`): `CA55JETVHDWLMK6LHMOFL5TW4WPA3BA4R65TM5O3LSDIWKANRUBA6EZX`
- TNOTE asset contract (issuer `dollar`): `CDCP4JMSURJEYFSM2U4BWY2BKYQAOQX4GJWBKCRO4MSC2MAED222NFZI`

| Step | Transaction |
|---|---|
| upload the Wasm (an earlier run on 2026-12-22, deployer `GB32SIV4AQYES2OEIF7TI5YQRY4O3VCDYD4E46D2463DBDLI2KDTZKG3`) | https://stellar.expert/explorer/testnet/tx/972b4585c0f331a6e0fbe0b186f1668c07c949c238c5768530e73225e1296741 |
| deploy the TUSD asset contract | https://stellar.expert/explorer/testnet/tx/40f85fd2a50c97c9c040bd25557d30180e1c4c56e7e3ba44952a1537b18d1d16 |
| seller sets AUTH_REQUIRED on its account | https://stellar.expert/explorer/testnet/tx/c59118b3af3727cd31c4cb02514123879bc8534fb7fc520a6d95551f477457ac |
| deploy the TBILL asset contract | https://stellar.expert/explorer/testnet/tx/39f765f3ac1c0b28b8d6dc8bbef876eba65538637012183815b66059233d3db7 |
| deployer deploys Tenderbox | https://stellar.expert/explorer/testnet/tx/acfcf61cb2b73f4cf082a5257f4108c7f2c56b729d6dfa15d08939cc6d430bc2 |
| issuer authorizes the contract to hold TBILL | https://stellar.expert/explorer/testnet/tx/6b50d60d92ac43ac5d34ee62f4e65b87b25101fc3822aeaea8d6568cdbff6a2a |
| create auction 1 (100,000 TBILL escrowed) | https://stellar.expert/explorer/testnet/tx/6989254690b7e53e505a5bfe8d79fb2ef59d0bf4721c340358fab10cd27f72ac |
| approve alice, bob, carol and erin | https://stellar.expert/explorer/testnet/tx/51e7214f0a73b2a249e9b52486a8a0edfa313fcab8e5500343b80dc5f8b23e2f |
| carol commits (30,000 TUSD) | https://stellar.expert/explorer/testnet/tx/633197d6a48a572df6bf1604e71a8694c613b7f0380949beb0dd6a68bea9fb2a |
| alice commits (60,000 TUSD) | https://stellar.expert/explorer/testnet/tx/a4cd2c6321610cd32516628725cadbe787dd90fd034cf539668db9f2d6e09f65 |
| bob commits (50,000 TUSD) | https://stellar.expert/explorer/testnet/tx/35e47da6ae7b1eb31737aba2c9a9e982fe5a112c01e7006ee32c7477cdcb643f |
| erin commits (25,000 TUSD) | https://stellar.expert/explorer/testnet/tx/fc00ebcbc6c87401e8bdc0f0eea764f622edd1433289ebfae2c065de9557b9cd |
| carol reveals 30,000 at 0.9900 | https://stellar.expert/explorer/testnet/tx/60433b7851d24776ec418722e505b7360c67d658988ea1d3676b1218b3d37939 |
| alice reveals 60,000 at 0.9875 | https://stellar.expert/explorer/testnet/tx/43861dd46806372b3cc7053712c1b737cbb98e41ef55915a6780d40db224f157 |
| bob reveals 50,000 at 0.9850 | https://stellar.expert/explorer/testnet/tx/f7084c4dd82527b15dc8f8f62bbadf0688ed8f61fd6361aeb6218310029a1098 |
| settle by dave: 100,000 sold at 0.985 | https://stellar.expert/explorer/testnet/tx/1a6e40e2075b05778a6970032e1111717efd2ecbba40fa892d5f02a1e39feaf8 |
| carol claims her 450 TUSD refund | https://stellar.expert/explorer/testnet/tx/acde05386783ddae4f5c46ea3980bfc980fb573cf1203d273eae0aa10e23001c |
| carol claims 30,000 TBILL | https://stellar.expert/explorer/testnet/tx/c48c40dfc30a9400b1bd7ebb11e3e5626147b9ecdf1dd8bbf79180fba0d6168a |
| alice claims her 900 TUSD refund | https://stellar.expert/explorer/testnet/tx/d9aa57e938ae80d6e165bd863a8a99d9887c234e6e24be6ce283e6fd35b60fdc |
| alice claims 60,000 TBILL | https://stellar.expert/explorer/testnet/tx/cabf45bf5dd92f406faad3ded2f908e91386b9003f9b13b347682b2647ecf01d |
| bob claims his 40,150 TUSD refund | https://stellar.expert/explorer/testnet/tx/2a440bc15d5934d82c4d7a30e44d734df9f3d878fe829c0d0aedb55712608e45 |
| bob claims 10,000 TBILL | https://stellar.expert/explorer/testnet/tx/5b36dd700ea71f552ba8c8bc91d0008658934338a59b8154324d772a33632970 |
| erin claims 20,000 TUSD (5,000 locked) | https://stellar.expert/explorer/testnet/tx/79985792effa9b66ca795bf8ee048bba926742dbfd18dce0286eee5cc8e9aaf4 |
| erin claims units (0) | https://stellar.expert/explorer/testnet/tx/45d691e785eb402ce8769b389582ff405757b866a5baed0693454eb449d7e62b |
| seller claims 98,500 TUSD | https://stellar.expert/explorer/testnet/tx/873b080088d7f665706538282dcae3349d695cea511f2721ef9523d0e57381d8 |
| deploy the TNOTE asset contract | https://stellar.expert/explorer/testnet/tx/338df570f2d8cf26958553e871dcaf589462c54048c865a862d49a6e05297152 |
| dollar opens auction 2 (1,000 TNOTE, left open) | https://stellar.expert/explorer/testnet/tx/df7ebb532194120180d2f0087711450ca04484297a944cb76234dd6305d6700c |

State of the contract after the run: auction 1 is settled and fully claimed (it owes 0 TBILL and 0 TUSD; the contract holds exactly erin's 5,000 TUSD, locked). Auction 2 is open, taking commits through ledger 6,792,262 (about 23 days from the run), and is the only other auction on the contract, so the contract owes exactly its 1,000 TNOTE escrow and nothing else. Anyone who commits to auction 2 from the web page changes these numbers; the demo itself never opens a third auction here.

A second run, from a clean clone of this repository with fresh friendbot identities, deployed contract `CBCCZ2KWFRHDWMI3JAKFPUEM6WZBN3Y4DWGSIEVXLB3AWDHF45PJBIDO` from the same Wasm hash and passed every check (settle: https://stellar.expert/explorer/testnet/tx/113a21d38ac9464a4bc44118a503a90833e9251d5ae29f317065a5525e856f9e). The headless page and write-path tests ran against that second contract, which therefore holds a few more small auctions; the contract above was left as described.

## Limits

- Not audited. Testnet only.
- The seller can bid through accounts it controls (see "What is not prevented").
- Bids are visible after reveal, as in any commit-reveal auction.
- A tie at the margin goes to the earlier commit; there is no pro-rata split.
- Forfeits are locked for good, which an issuer's investors have to accept before bidding.
- An auction cannot be cancelled once it is open, and a committed bid cannot be removed.
- `supply` may be at most 99 times `min_quantity`, which is what bounds the book.
- `scripts/commitment.sh` handles values up to 18 digits.
- The web page has been tested with a stand-in wallet, not with the real Varial extension.
- The headless tests' npm install pins `axios` 1.21.1 (an override in `web/package.json`), because the SDK's own pin, 1.20.0, has a published high-severity advisory (GHSA-6746-99mh-37fc). The SDK's browser bundle that the page loads does not contain axios.
- Testnet is reset from time to time. If the ids below are gone, `scripts/testnet-demo.sh` re-creates the whole run.
