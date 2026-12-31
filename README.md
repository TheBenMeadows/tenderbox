# Tenderbox

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/TheBenMeadows/tenderbox/badge)](https://scorecard.dev/viewer/?uri=github.com/TheBenMeadows/tenderbox)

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
- **Overflow.** All amounts are `i128`. `cost` forms the product `q * p` in 256 bits and divides by `lot_unit` exactly, so it never overflows when the rounded-up cost itself fits in an `i128`; with 18-decimal tokens priced per whole token, for example, a bid of 1,000 tokens at 1.0 (a product of 10^39) costs exactly 10^21. A cost too large for an `i128` cannot be paid by any deposit, so such a reveal is refused as `OverDeposit`, and a smallest bid whose cost does not fit is refused at `create` as `BadReserve`. The book adds quantities with checked arithmetic, and a sum too large for an `i128` counts as more than the supply, so the bid below it drops out of the book as it should. At settlement every payment is bounded by a cost already checked at reveal (`f <= q`, `P <= p`), and every sum is bounded by deposits the contract actually holds. Release builds also keep Rust's overflow checks on. A property test compares `cost` with the Soroban host's own 256-bit integers on 2,000 inputs drawn from the whole `i128` range.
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

Supported and tested: Stellar Asset Contracts (classic assets and native XLM, 7 decimals), on testnet in the demo and in most unit tests; and SEP-41 tokens of any decimals whose transfers move exactly the amount asked, tested in unit tests with an 18-decimal token that has `i128` balances (`eighteen_decimal_tokens`, `huge_supply_third_reveal`). Prices and quantities are in base units, so decimals only change how amounts are written. Limits and risks:

- Tokens whose transfers move a different amount than asked are refused: `create` and `commit` check the contract's balance before and after and refuse such a token (`TokenMismatch`), so fee-on-transfer tokens cannot be used. Rebasing tokens, whose balances change without transfers, are not supported and are not detected.
- The issuer of an asset with clawback enabled can claw back from the contract, and the issuer of a revocable asset can deauthorize the contract. Either one leaves the contract short in that token, and the last claims in that token fail. Per-auction accounting stops one auction from paying out another auction's escrow, but the tokens sit in one balance per token, so a clawback by an issuer reduces what every auction in that token can pay. Auctions in other tokens are not affected. Before bidding, check the lot and payment assets' flags; the demo's TBILL has AUTH_REQUIRED but not clawback.
- With AUTH_REQUIRED, the issuer must authorize the Tenderbox contract to hold the asset (`set_authorized` on the asset contract) and authorize each buyer's trustline. The demo does both.

## How this differs from other Soroban auctions

Sealed-bid auctions on Soroban are common, so to be precise about what this one adds: Tenderbox sells many units in one auction at one clearing price with partial fills and fixed-point prices, rather than a single item; it accepts any number of bidders while keeping settlement bounded; it has a per-auction seller allowlist with revoke and runs on an AUTH_REQUIRED asset for the regulated case, with refunds that the issuer cannot hold; it makes not revealing cost a locked forfeit; and its rules are tested against an independent model and a mutation check, including authorization. This section compares against designs, not against named projects.

## How to run

```
git clone https://github.com/TheBenMeadows/tenderbox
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

Testnet fees vary. The Wasm upload listed below charged 2.24 testnet XLM (an earlier upload of the previous version charged 2.06), and opening an auction in the latest runs cost well under 1 XLM; an earlier run on 2026-12-22, whose transactions are not listed here, paid far more (about 1,150 XLM to open an auction, 11,543,456,371 stroops in fee). A separate `deployer` identity pays for the upload so the seller keeps its XLM either way.

To compute a commitment for your own bid without sending it to anyone:

```
scripts/commitment.sh <auction id> <your address> <quantity> <price> <64 hex characters of salt>
```

## Run a sale from the browser

With the Freighter (Varial) extension set to Testnet, everything below happens in the page; nothing needs the CLI. Use two accounts in the wallet, one as the seller and one as the buyer, each funded with testnet XLM by opening https://friendbot.stellar.org/?addr=YOUR_ADDRESS.

1. Open https://thebenmeadows.github.io/tenderbox/web/ (or serve `web/` locally, below). You can open your auction on the contract it shows (each new auction gets its own id and does not touch auctions 1 and 2 described under "On testnet"), or put a contract of your own in the "Contract id" field.
2. As the seller, press "Connect". Under "Testnet tokens", enter a code such as LOT and press "Set up my token". The sell form now has `LOT:<your address>` as the lot token; the payment token defaults to native XLM.
3. Fill in the sell form. The line under it says what the contract would refuse (for example "The reserve must be more than zero") or, when the terms are fine, the deposit floor and how long each window lasts. Press "Open auction"; the new auction id appears in the "Auction id" field. With "Approved bidders only", enter the buyer's address under "Sell: approve bidders" and press "Approve".
4. Switch the wallet to the buyer and press "Connect". Press "Trust this auction's lot token", then "Load auction". Enter a quantity, a price and a deposit, press "Seal bid and save bid file", keep the downloaded file, and press "Send commit".
5. When the commit window has passed (the auction view shows the ledgers), choose the bid file under "2. Reveal" and press "Send reveal".
6. When the reveal window has passed, anyone can press "Settle". The seller presses "Claim as seller"; the buyer presses "Claim my refund" and "Claim my units".

The page runs one action at a time: while a transaction is pending, every action button is disabled and the pressed one reads "Working…", and the outcome (amounts in tokens, or a plain-words error naming the field or the contract error) appears on the line under the buttons as well as in the Activity list, which also has a stellar.expert link for every transaction. "Check these addresses" shows, for each address in the approve box, whether the contract has it approved (the contract keeps no list to read). Next to every token symbol the page says what the token is (native XLM, a classic asset with its issuer, or another contract with its id), because any contract can call itself "XLM". If the wallet's active account changes in the middle of an action, the page stops with a message instead of signing for the other account. Connect works only with the wallet on Test Net; on any other network the page stays disconnected and says how to switch, and before every signature it checks again that the wallet is on Test Net and unlocked. The default windows (120 and 60 ledgers) take about 10 and 5 minutes.

## Web page

`web/index.html` is a static page with no build step. It loads the Stellar JS SDK 17.4.0 and the Varial (formerly Freighter) wallet SDK 7.0.0 from pinned CDN URLs with Subresource Integrity hashes, and everything else by relative URL, so it works from any folder of any static host. It reads each token's decimals and symbol from the token contract and shows every amount with them, so 7-decimal and 18-decimal tokens both display correctly. It covers both sides of a sale on testnet. A seller can set up a token of its own (the page deploys its asset contract), open an auction from a form that checks the terms the way the contract will and says what is wrong in plain words, approve and revoke bidders, settle, and claim the proceeds and unsold units; the auction view shows what a seller needs (bids committed and revealed, the book, the forfeit of sealed bids, what the auction still owes, whether the seller has claimed). A buyer can add a trustline for the lot token, seal a bid (quantity in lot tokens, price as a decimal such as 0.985, deposit), commit, reveal, and claim the refund and the units separately. The commitment and the salt are made in the browser and saved to a bid file the buyer must keep for the reveal; the reveal checks that the file is for this contract, auction and account. Contract errors are shown by name (for example `NotApproved: The seller has not approved this address for this auction.`). On connect, the page checks that the wallet is on Testnet.

Open it locally (a wallet extension does not talk to `file://` pages, so serve the folder):

```
python3 -m http.server 8000 --directory web
```

Then open http://localhost:8000/?contract=CONTRACT_ID with the Varial or Freighter extension installed and set to Testnet, and the account funded on testnet. Without `?contract=`, the page uses the contract from the run below; set the auction id to 2 to see the open auction.

Hosted copy: https://thebenmeadows.github.io/tenderbox/web/ (GitHub Pages, served from this repository's `main` branch as it is; the empty `.nojekyll` keeps the files unprocessed). It opens on the testnet contract listed below.

Headless checks of the page's code (the same `web/tenderbox.js` module the page uses):

```
cd web && npm ci && node test.mjs CONTRACT_ID
```

`test.mjs` checks the browser commitment function against the fixed vector, that the page's own script parses, that every contract error has a name, the page's rounding, that the integrity hashes match what the CDNs serve and that every other URL in the page is relative; then it runs read-only calls (`count`, `auction`, `book`, `phase`) against the testnet contract and compares the contract's own `commitment` view with the local function on random inputs, which also checks how the page encodes each argument type. Finally it simulates `create` with 12 kinds of bad terms (nothing is sent) and checks that the sell form's check refuses each one with the same error code as the contract.

```
cd web && node test-write.mjs YOUR_OWN_CONTRACT_ID
```

`test-write.mjs` runs the page's write path on testnet for both sides of a sale, with local keys in place of the wallet: it funds a seller and two bidders, and uses the page's own `checkTerms`, `send`, `read`, `commitment`, `cost` and `explain` functions to open an auction with an allowlist, approve three addresses and revoke one, show that revoking a bidder who committed is refused, commit, reveal, check the seller's view and the book, settle, and claim on both sides, checking every amount. It opens a new auction on the contract you give it, so point it at your own deployment (for example the one your demo run printed), not the one below. It takes about three minutes.

```
cd web && npx playwright-core install chromium-headless-shell && node test-page.mjs YOUR_OWN_CONTRACT_ID    # optional, see below
```

`test-page.mjs` drives the page itself in headless Chromium, served from a sub-path to prove the relative URLs work, through a whole sale on the contract you give it, both sides from the page: a named error for an unknown auction; as the seller, set up a token, see the sell form refuse a reserve of 0, a smallest quantity below 1/99 of the supply and a forfeit of 0, open the auction, approve two bidders and revoke one, and see a malformed address refused; as the buyer, add the trustline, see that it is approved, have a deposit below the bid's cost refused, seal with the bid file downloaded, and commit; as the seller, see revoking the committed bidder refused with `AlreadyBid`; reveal with the bid file uploaded; as the seller, settle, check the seller's view and the book, and claim (8 unsold tokens and 1.94 XLM); as the buyer, claim the refund (8.06 XLM) and the units (2 tokens, confirmed on Horizon) and see a second claim refused with `Claimed`; no horizontal scroll at 375 pixels, and no page errors. A wallet extension cannot run in headless Chromium, so the test blocks the Varial script and gives the page a stand-in `window.freighterApi` with the same method names and return shapes (`isConnected`, `requestAccess`, `getNetwork`, `signTransaction`) that holds two throwaway testnet keys and switches between them as a person would in the wallet. If you already have a Chromium, set `CHROMIUM` to its path instead of installing one. It takes about five minutes.

This test is optional and has one extra prerequisite: a Chromium that starts. The headless shell that `playwright-core` downloads needs system libraries that a stock Ubuntu (including WSL) lacks, starting with `libnspr4` and `libnss3`. On Debian or Ubuntu, `sudo npx playwright-core install-deps chromium-headless-shell` installs them (it needs root); on macOS nothing extra is needed. We ran it on macOS.

The real wallet: on 2026-12-23 the hosted page was run end to end on testnet with Varial Wallet 5.54.0 (the official `stellar/freighter` GitHub release build, checked against its published sha256), loaded in Chromium and driven by an automated browser. Covered: connect for two accounts, setting up a token, opening an auction with an allowlist, approving, the buyer's trustline, sealing, committing, revealing with the downloaded bid file, settling, the seller's and the buyer's claims, a rejected signature, a locked wallet, an account switch with a signing popup open, and the refusals the page should show (account changed, `AlreadyBid`, `NotEnded`, `Claimed`). The wallet itself refuses to sign a testnet transaction when it is set to Main Net. That run found three wrong messages around networks and connect status, which are fixed, and the stand-in wallet in `test-page.mjs` now behaves as the real one did. Not covered: the browser-store build, Firefox, the wallet's sidebar mode, hardware wallets, and an auction with a forfeited bid driven through the real wallet.

## Tests

`cargo test` runs 35 tests:

- Unit tests (`src/test.rs`): single-unit second price; a multi-unit auction with a partial fill; an exact fill priced at the highest losing bid; an undersubscribed auction priced at the reserve; a bill sale at 0.985 with fixed-point prices; rounding, where each winner's cost is rounded up and the seller's proceeds are the sum of those payments, and a deposit one base unit short of the rounded cost is refused; a sealed bid that forfeits 25 percent while the seller gets none of it; ties, including a tie on a partially filled bid revealed in reverse order; every refusal (reserve 0, forfeit 0, lot unit 0, quantity 0, quantity below the minimum, low deposit, windows, claims before settlement and twice, both overflow refusals at `create`, and others); the overflow path in a bid's cost; the allowlist; that an approval for one auction does not admit the bidder to another; that an approval made at the start of a 300,000-ledger commit window still works at the end of it; revoke, which works before a commit and fails, changing nothing, after one; that the windows must fit the maximum entry lifetime; a copied commitment; a winner the issuer will not authorize for the lot token, who still claims the refund and claims the units once authorized; a fee-taking token being refused; events; storage lifetimes of the auction, the book, a revealed bid and a sealed bid through the windows and the claim period; 300 bidders on one auction with the bounded book compared with clearing over every bid and its cost bounds asserted; `scripts/commitment.sh` run on four inputs and compared with the contract; a sale of 1,000,000 tokens of an 18-decimal token priced per whole token, where every `quantity * price` is far above `i128` but every cost fits; the judge-reported overflow cases (`cost` of 1,000 tokens at 1.0 with `lot_unit` 10^18); a supply above half of `i128`, where the book's running sum overflows and the extra bid must drop out without breaking the reveal; and that no claim (`claim_refund`, `claim_units`, `claim`, `claim_seller`) works before settlement and a winner always pays exactly the cost of its units.
- Authorization tests (`src/auth_test.rs`): each entry point is called with recorded authorization and the test checks which address authorized which function; then it is called with only a different address's authorization mocked and must fail, and with no authorization at all. `settle` must need none.
- A model-based property test (`src/model_test.rs`, proptest, random sequences of up to 39 calls by five actors across several auctions with price units of 1, 2, 3 and 5 and forfeits from 0 to 100 percent). The model keeps every revealed bid and clears unit by unit, a different method from the contract's bounded book, and computes rounding and forfeits with its own plain arithmetic instead of the contract's functions. After every step the test checks that both agree on every refusal, payout, wallet balance, approval and result, that each token's balance equals what is owed plus what is locked, that the per-auction accounts add up to the per-token totals, and that no token is created or lost. It runs 32 sequences by default; set `TB_CASES` for more.
- A second property test: with one unit, the winner is the highest valid bid and pays the larger of the reserve and the highest other bid.
- A third property test compares the contract's 256-bit `cost` with the Soroban host's own `I256` arithmetic on 2,000 inputs from the whole `i128` range, and a fixed grid of 200 products far above 2^128 checks the same; a unit test checks the 256-by-128-bit division's own contract, including that it refuses a quotient wider than 128 bits (a refusal that `cost` alone never showed, because such a quotient is above `i128::MAX` anyway).

`python3 scripts/mutate.py` plants 47 deliberate bugs in the contract one at a time, including the removal of each of the nine `require_auth` calls, and checks that the tests catch each one. A mutant counts as killed only when at least one test fails, and the script prints which tests caught it; a build failure or a run that fails without a failing test is reported as an error. It writes scratch copies to the system temporary directory (set `TMPDIR` to move them) and runs the capacity test with 130 bidders (`TB_BIDDERS`) to save time.

Results on 2026-12-23 (Linux x86-64, Rust 1.95, Stellar CLI 30.0.1, soroban-sdk 30.1), from a clean clone: `cargo test` reports `test result: ok. 35 passed; 0 failed`, and `python3 scripts/mutate.py` reports `47 of 47 mutants killed` (about 3 hours on a heavily loaded 12-core machine). Besides each of the nine `require_auth` removals, the mutants include: losing bids never set the price; bids below the reserve enter the book; a tie goes to the later commit; sealed bids forfeit nothing; forfeits go to the seller; a reveal may cost more than the deposit; costs round down; the 256-bit multiply drops its middle carry; the wide division ignores the high half, or accepts a quotient that does not fit; a cost above `i128` is accepted; the book's sum wraps around; proceeds computed on the total rather than per winner; a refund or units can be claimed before settlement, or twice; an approval for auction 1 admits a bidder to every auction; approvals are not kept live; revoke removes a bidder who already committed; a forfeit, reserve or lot unit of 0 is accepted; the window bound ignores the maximum TTL; the book drops a bid that can still set the price, or never drops one; storage TTL is never extended; fee-taking tokens are accepted; and a refund does not reduce the auction's account. `node test.mjs` (against the contract below and against a fresh one), `node test-write.mjs` and `node test-page.mjs` (against a fresh one) printed `all checks passed`, `all write-path checks passed` and `all page checks passed`.

## On testnet

Run of `scripts/testnet-demo.sh` on 2026-12-23 (03:31 UTC). Every check printed `ok`, ending with `RESULT: OK - every payout, the clearing price and the final balances match`. Dave's refused commit fails in simulation (`Error(Contract, #21)`, NotApproved), so it has no transaction. The 20 trustline, payment and buyer-authorization transactions are in the run log and not repeated here.

- Tenderbox contract: `CBGZVCDLDZCRBVADPTENRPNG5E2EU7GJT7ILDFN7RRV2LATV22OI3UH5` (https://stellar.expert/explorer/testnet/contract/CBGZVCDLDZCRBVADPTENRPNG5E2EU7GJT7ILDFN7RRV2LATV22OI3UH5), uploaded and deployed by `deployer` `GCOD5NQJNZ6I4NZAQPPZH7SJ2WI33DHSP4HL6TOW3GUG7SWAZF6SJULD`
- Wasm hash: `c732dddde1f8abd8cd1159c69e5b10d308d213d14e5fff0511108442459bc4b0`
- TBILL asset contract (AUTH_REQUIRED, issuer and seller `GCPCMSYE66TOY3Q3PYGYUYKTQ4VZU6SZNBBWP5NBXMP5YMUJSHFXXA2K`): `CA2MNZYEC5H3Z5O3SPHC2Q2CP5FNBPCXHNOBGLCBNU6ZM6WL7IDVRZPE`
- TUSD asset contract (issuer `dollar` `GCUW3QU7HLV5IFS4JE35YGKCJAW6IYSN33WXK7IKGFGAYV26BWBKMFLO`): `CD5XPQFZ3FQUZ5Z6ZDVBGN62HORSN355PIZY3HKFHKII3EHSBT7X2MXR`
- TNOTE asset contract (issuer `dollar`): `CANHT76VBXO7LXX3PXSKF42KXADTFQNER4NA7BQAFMP4TNIP3O5YZSOR`

| Step | Transaction |
|---|---|
| deploy the TUSD asset contract | https://stellar.expert/explorer/testnet/tx/af7a451a4d352bfec63f0a22347bf5d24288b892a9f071deac6234977dbe9e7f |
| seller sets AUTH_REQUIRED on its account | https://stellar.expert/explorer/testnet/tx/72e615cdbd3b30e9abd783cc9d15e784439b51e34c189168155261ba82cffe1a |
| deploy the TBILL asset contract | https://stellar.expert/explorer/testnet/tx/3002fc374c7efdf936f884ddea4ec704f05a6267371b3ef6401421e9dea2c869 |
| deployer uploads the Wasm (2.24 XLM fee) | https://stellar.expert/explorer/testnet/tx/c1f9294a55bcd2ffeec400843839d8f2689b6c8e5c3f9c86b94196a629d3b1be |
| deployer deploys Tenderbox | https://stellar.expert/explorer/testnet/tx/26479e0540257bd67729a8a7982afea87619021cdc525d39dd935e05311e5fe2 |
| issuer authorizes the contract to hold TBILL | https://stellar.expert/explorer/testnet/tx/c77fc161a1d8da03dcda6c317dfa8e94ae1e06ed4a3fc174fefce89fb0352d32 |
| create auction 1 (100,000 TBILL escrowed) | https://stellar.expert/explorer/testnet/tx/e61cb6db2b71c07b3a18ab51f3220645f6dd40c3ba7999c5a4743ad922a55b39 |
| approve alice, bob, carol and erin | https://stellar.expert/explorer/testnet/tx/b8ba0ee29823db8a107191a12f2ee160490a70471d89b1f196b34326dc6fa6a0 |
| carol commits (30,000 TUSD) | https://stellar.expert/explorer/testnet/tx/fa6dcf09b4f47fee066489afa1a70f19ae589f91cf8fe4db44d0c8c08417418d |
| alice commits (60,000 TUSD) | https://stellar.expert/explorer/testnet/tx/af0b0f1dec6540e02885acf799c39c3a2f0aa1638b96d806bcb35f467f523bdb |
| bob commits (50,000 TUSD) | https://stellar.expert/explorer/testnet/tx/91f9886711fd13d181ad9578630dee92c2e71b342dfe4d4402816879ef6dcb9b |
| erin commits (25,000 TUSD) | https://stellar.expert/explorer/testnet/tx/0469d365ddd97abe96b21722067216b8165045f4bffd4e1fa86d0697e987d238 |
| carol reveals 30,000 at 0.9900 | https://stellar.expert/explorer/testnet/tx/fc7a57f0de2886c439ecd655a2d13f67e77d50feebf143bb925e6ecbbfa76bb3 |
| alice reveals 60,000 at 0.9875 | https://stellar.expert/explorer/testnet/tx/3a8634c011f195e58eb873d191dcdb8bf9212f06d389bf784570354ba7b8429a |
| bob reveals 50,000 at 0.9850 | https://stellar.expert/explorer/testnet/tx/0cb7593d943e17618e482b0a5ecaa9b112229ddede3a6a1a4c4cab934823c077 |
| settle by dave: 100,000 sold at 0.985 | https://stellar.expert/explorer/testnet/tx/f7d5f6681e868e3be43262493504d76cb5fa95bdf1c92c3236464a481eb96e1f |
| carol claims her 450 TUSD refund | https://stellar.expert/explorer/testnet/tx/c6a5c96bb8a094e43b97bd95ce07c4bcae822deb61cc732677de5fbe39b0ca5b |
| carol claims 30,000 TBILL | https://stellar.expert/explorer/testnet/tx/8f3e8c82b0a3ca42101ec849c338108a7bb113c6ead90d173318a793bddb62d1 |
| alice claims her 900 TUSD refund | https://stellar.expert/explorer/testnet/tx/aaa0d7df88ab203bd406bbbe7b6ef7d370b931351f5cede332ed3e698408896e |
| alice claims 60,000 TBILL | https://stellar.expert/explorer/testnet/tx/fd8d17e5253ff9ce7f6f524981ebdd6607838c0db1145718dc94eb25a422a886 |
| bob claims his 40,150 TUSD refund | https://stellar.expert/explorer/testnet/tx/d7f58f0e8c3f979bf894c51f54e2d865a45fda20496c018a818a07f60e82c38b |
| bob claims 10,000 TBILL | https://stellar.expert/explorer/testnet/tx/851abd55cd6b384ee34a6b2e98f87e21310771aaad84f4e3372af7cb9593dc00 |
| erin claims 20,000 TUSD (5,000 locked) | https://stellar.expert/explorer/testnet/tx/be37aeb7bad4c65823ab2b133f59e070280c48c1e50ceb455b75a972ce046439 |
| erin claims units (0) | https://stellar.expert/explorer/testnet/tx/1e3c7f30379aaaf1fe8fb68a176f42ed7897d591ca0d570575c07e76fd8fe125 |
| seller claims 98,500 TUSD | https://stellar.expert/explorer/testnet/tx/1c0abecd24e01a0e22c0e986bbc96b423e75e7199ef49f015f310b5ff01d7ef3 |
| deploy the TNOTE asset contract | https://stellar.expert/explorer/testnet/tx/88f5994e42d7a9edf05406e441c06e07369d81db31a7af2c2f44ca40a954d491 |
| dollar opens auction 2 (1,000 TNOTE, left open) | https://stellar.expert/explorer/testnet/tx/28fde4e430ea383389621af8701a9acc36acdbf78dfb333d5cdf5d86acd0e7ac |

State of the contract after the run: auction 1 is settled and fully claimed (it owes 0 TBILL and 0 TUSD; the contract holds exactly erin's 5,000 TUSD, locked). Auction 2 is open, taking commits through ledger 6,794,719 (about 23 days from the run), and the run left nothing else on the contract, which then owed exactly the 1,000 TNOTE escrow. Since the web page can open auctions, visitors may have added auctions 3 and up, each with its own escrow and accounts; they do not change auctions 1 and 2, though a bid on auction 2 changes what auction 2 holds. None of the headless tests write to this contract (only the read-only `test.mjs` runs against it).

A second run, from a clean clone of this repository with fresh friendbot identities, deployed contract `CBY4IUDBUIYKTD5LHLX67VUU7BVJJB6NFQBGOXHNE4KHMJQYCIIBPXXY` from the same Wasm hash and passed every check (settle: https://stellar.expert/explorer/testnet/tx/1a82ea9272a1cc61e5e9ab6ad4fef19072a305d6f34ce5b63492f4d64f6487b4). The headless write-path and page tests ran against that second contract, which therefore holds a few more small auctions; the contract above was left as described.

## Limits

- Not audited. Testnet only.
- The seller can bid through accounts it controls (see "What is not prevented").
- Bids are visible after reveal, as in any commit-reveal auction.
- A tie at the margin goes to the earlier commit; there is no pro-rata split.
- Forfeits are locked for good, which an issuer's investors have to accept before bidding.
- An auction cannot be cancelled once it is open, and a committed bid cannot be removed.
- `supply` may be at most 99 times `min_quantity`, which is what bounds the book.
- `scripts/commitment.sh` handles values up to 18 digits.
- The page has been run end to end with the real Varial Wallet 5.54.0 release build (Chromium, automated) and is tested on every change with a stand-in wallet; the browser-store build, Firefox and the sidebar mode were not tried.
- The page's sell form takes tokens by contract id, `native`, or `CODE:ISSUER`; "Set up my token" makes a token issued by the connected account, which suits testnet trials, not a real issuance. Approving or revoking many bidders is one transaction per list, so a very long list may need splitting.
- The headless tests' npm install pins `axios` 1.23.0 (an override in `web/package.json`), because the SDK's own pin, 1.20.0, has published advisories (GHSA-6746-99mh-37fc, high, and GHSA-26pv-57r2-4g6r, fixed in 1.22.0). The SDK's browser bundle that the page loads does not contain axios.
- Some Rust crates in `Cargo.lock` that only the native test build uses carry RustSec advisories; SECURITY.md lists them and why each is accepted.
- Testnet is reset from time to time. If the ids below are gone, `scripts/testnet-demo.sh` re-creates the whole run.
