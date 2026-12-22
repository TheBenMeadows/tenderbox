# Tenderbox

Tenderbox is a Soroban contract and a small web page for selling a tokenized asset to a set of approved buyers in a sealed-bid, single-price auction, the way US Treasury bills are auctioned. The issuer escrows the units for sale and names the payment token. Approved buyers send a hidden bid (how many units, and the most they will pay per unit) with a deposit. Once bids are revealed, units go to the highest prices first, and every winner pays the same price per unit: the highest price that lost a unit, or the issuer's reserve if no unit above the reserve went unsold.

With one unit for sale this is the classic second-price (Vickrey) auction. With many units and one unit per buyer it is the (N+1)th-price auction. In both cases bidding what the units are really worth to you is the best strategy among honest bidders, because your own bid decides whether you win, not what you pay.

Author: Benjamin Meadows. License: MIT.

## Who it is for

The user it is built for is an issuer of a regulated tokenized asset on Stellar (a fund share, a bond, a bill) running a primary sale or a new tranche to its approved investors. That issuer usually sets AUTH_REQUIRED on the asset, so only accounts it has authorized can hold it, and needs the auction to admit only those investors. Tenderbox covers that case: the seller can turn on an allowlist, and the testnet demo runs on an AUTH_REQUIRED asset.

It also works as a plain auction primitive for any Stellar Asset Contract token, for example a fixed allocation of a new asset sold at one fair price instead of first come, first served.

## How it works

1. `create(seller, terms)`: the seller names the lot token, the payment token, the units for sale, a reserve price (at least 1), the smallest quantity a bid may ask for, the smallest deposit, the share of a deposit that is forfeited if the bid is never revealed, whether only approved addresses may bid, and the lengths of the commit and reveal windows in ledgers. The units move into the contract.
2. `approve(id, bidders)`: with the allowlist on, the seller approves buyers during the commit window.
3. `commit(id, bidder, commitment, deposit)`: during the commit window a bidder sends the SHA-256 commitment of (auction id, bidder address, quantity, price, salt) and a deposit in the payment token. Nobody, the seller included, can read the bid. The deposit must cover quantity times price, so a bidder who wants to hide the size of the bid deposits more than it costs.
4. `reveal(id, bidder, quantity, price, salt)`: during the reveal window the bidder discloses the bid. The contract checks it against the commitment and the deposit.
5. `settle(id)`: after the reveal window anyone can settle. Revealed bids at or above the reserve are ranked by price, the earlier commit first on a tie, and filled in that order until the units run out; the last bid filled may be filled in part. Every winner pays the clearing price.
6. `claim(id, bidder)` and `claim_seller(id)`: settlement pays nobody. Each bidder pulls its units and the rest of its deposit; the seller pulls the proceeds and any unsold units.

## What the contract enforces

- **No bid cap, bounded work.** Commits are stored one per bidder, so any number of buyers can bid. Revealed bids enter a book sorted by price, and a bid leaves the book as soon as the bids above it hold more units than are for sale, because it can then neither win a unit nor set the price. `create` requires `supply <= 99 * min_quantity`, which keeps the book at 100 bids or fewer. `settle` reads and writes only the auction and its book, and each claim reads only its own bid and the book. Measured in the test suite with 300 bidders on one auction (`many_bidders_keep_the_book_bounded`): the book peaked at 100 bids, the most expensive reveal used 3.4 million CPU instructions, and settlement used 3.4 million instructions and 2.1 MB of memory. Testnet's limits per transaction, read from its ledger configuration on 2026-12-22, are 400 million instructions and 40 MB, so a full book uses under 1 percent of each.
- **Dust bids do not block anyone.** Every deposit must be at least `max(min_deposit, reserve * min_quantity)`, the cost of the smallest valid bid, and since there is no cap, cheap bids cannot fill up an auction.
- **Not revealing costs something.** A bid that is never revealed cannot win and forfeits `forfeit_bps` of its deposit (the demo uses 50 percent). Forfeits are locked in the contract for good and shown by `locked(token)`. They go to nobody: if they went to the seller, a seller could shill-bid and recover the forfeits, and if they went to the other bidders, a seller could collect them through its own revealed shill bids.
- **Allowlist.** With `allowlist` on, only addresses the seller approved can commit.
- **Pull payments.** No call pays an address other than the caller. On Stellar a payment to an account that is not authorized for an asset, or has no trustline, fails, and if `settle` paid everyone, one such account would block the whole auction. A claim whose transfer fails changes nothing and can be retried once the account is authorized.
- **Per-auction accounting.** Each auction tracks what it still owes in each token (`owed_pay`, `owed_lot`), and no claim can take more than its own auction holds. For each token the contract's balance equals `owed(token) + locked(token)`; the tests check this after every step.
- **Storage stays live.** Every state-changing call extends the entries it touches, and the contract instance, to at least the end of the auction's windows plus a 7-day claim period (120,960 ledgers at 5 seconds). A claim made later still works because Soroban restores archived entries when a transaction uses them, for a fee.
- **Copied commitments are useless.** The commitment includes the bidder's address.

## What is not prevented

- A seller can still bid through other accounts it controls and reveal those bids. The forfeit only removes the free option of committing many bids and revealing only the useful ones. A revealed shill bid that loses raises the price for the winners; one that wins makes the seller buy back its own units. The allowlist does not help here, since the seller writes it.
- A bidder who wants several units can sometimes lower the clearing price by asking for fewer, as in any uniform-price auction. Truthful bidding is the best strategy only when each bidder wants one unit.
- The deposit is public, so it shows an upper bound on quantity times price. There is no zero-knowledge privacy.

## Token assumptions

Tenderbox is written for Stellar Asset Contracts (classic assets and native XLM) and for SEP-41 tokens that behave like them:

- A transfer moves exactly the amount asked. `create` and `commit` check the contract's balance before and after and refuse a token that delivers a different amount (`TokenMismatch`), so fee-on-transfer tokens cannot be used. Rebasing tokens, whose balances change without transfers, are not supported and are not detected.
- The issuer of an asset with clawback enabled can claw back from the contract, and the issuer of a revocable asset can deauthorize the contract. Either one leaves the contract short in that token, and the last claims in that token fail. Per-auction accounting stops one auction from paying out another auction's escrow, but the tokens sit in one balance per token, so a clawback by an issuer reduces what every auction in that token can pay. Auctions in other tokens are not affected. Before bidding, check the lot and payment assets' flags; the demo asset has AUTH_REQUIRED but not clawback.
- With AUTH_REQUIRED, the issuer must authorize the Tenderbox contract to hold the asset (`set_authorized` on the asset contract) and authorize each buyer's trustline. The demo does both.

## How this differs from other Soroban auctions

Sealed-bid auctions on Soroban are common, so to be precise about what this one adds: Tenderbox sells many units in one auction at one clearing price with partial fills, rather than a single item; it accepts any number of bidders while keeping settlement bounded; it has a seller allowlist and runs on an AUTH_REQUIRED asset for the regulated case; it makes not revealing cost a locked forfeit; and its rules are tested against an independent model and a mutation check, including authorization. This section compares against designs, not against named projects.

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

  On macOS (Apple silicon) use `stellar-cli-30.0.1-aarch64-apple-darwin.tar.gz` from the same release, or `brew install stellar-cli`. Building from source (`cargo install --locked stellar-cli --version 30.0.1`) also works but takes many minutes.
- `bash`, `curl`, `sed`, `od`, and `sha256sum` (Linux) or `shasum` (macOS)
- `python3`, only for the mutation check
- Node.js 22 or later, only for the web page's headless test

Test and build (the first `cargo test` compiles about 250 crates and took about 10 minutes on a busy 12-core Linux machine; later runs take a minute or two):

```
cargo test
stellar contract build
```

Run one full auction on testnet, the one command that starts the demo:

```
scripts/testnet-demo.sh
```

No environment variables are required. The script needs friendbot and `https://soroban-testnet.stellar.org`. It creates six throwaway identities funded by friendbot (deployer, seller, alice, bob, carol, dave) and stores their keys outside the repository in `~/.config/tenderbox-demo` (set `TENDERBOX_CONFIG_DIR` to change it; a second run reuses them). The seller issues TBILL with AUTH_REQUIRED and authorizes alice, bob and carol to hold it, deploys a fresh copy of the contract, authorizes it to hold TBILL, and opens an auction for 10 TBILL paid in testnet XLM, with an allowlist of alice, bob and carol and a 50 percent forfeit:

- dave, who is not approved, tries to commit and must be refused,
- alice bids 6 TBILL at 3 XLM each and reveals,
- bob bids 6 TBILL at 2 XLM each and reveals,
- carol bids 2 TBILL at 5 XLM each with a 10 XLM deposit and never reveals.

Expected result: alice gets 6 TBILL and 13 of her 25 XLM back, bob gets 4 TBILL and 4 of his 12 XLM back (both pay 2 XLM per TBILL, bob's price, the highest that lost a unit), carol gets 5 of her 10 XLM back, the seller gets 20 XLM, and 5 XLM stays locked. The script checks each of these amounts against the on-chain return values and balances, prints every transaction with a stellar.expert link, and prints `RESULT: OK` only if all of them match; otherwise it exits non-zero. It takes about five minutes, mostly waiting for the windows. Testnet resource fees are high at the moment: in our runs the Wasm upload cost about 7,700 testnet XLM and opening the auction about 1,150, against the 10,000 that friendbot gives each account, so a separate `deployer` identity pays for the upload. Optional: `COMMIT_LEDGERS` and `REVEAL_LEDGERS` set the window lengths (defaults 30 and 16).

To compute a commitment for your own bid without sending it to anyone:

```
scripts/commitment.sh <auction id> <your address> <quantity> <price> <64 hex characters of salt>
```

## Web page

`web/index.html` is a static page with no build step. It loads the Stellar JS SDK 17.4.0 and the Varial (formerly Freighter) wallet SDK 7.0.0 from pinned CDN URLs, and lets a buyer view an auction, commit, reveal, settle and claim on testnet. The commitment and the salt are made in the browser; the page saves them to a bid file the buyer must keep for the reveal.

Open it locally (a wallet extension does not talk to `file://` pages, so serve the folder):

```
python3 -m http.server 8000 --directory web
```

Then open http://localhost:8000/?contract=CONTRACT_ID with the Varial or Freighter extension installed and set to Testnet, and the account funded on testnet. Without `?contract=`, the page uses the contract from the run below.

Headless check of the page's code (the same `web/tenderbox.js` module the page uses):

```
cd web && npm ci && node test.mjs CONTRACT_ID
```

It checks the browser commitment function against the fixed vector, then runs read-only calls (`count`, `auction`, `book`, `phase`) against the testnet contract and compares the contract's own `commitment` view with the local function on random inputs, which also checks how the page encodes each argument type.

```
cd web && node test-write.mjs CONTRACT_ID
```

This runs the page's write path on testnet with a local key in place of the wallet: it funds two throwaway accounts, opens a small auction, and uses the page's own `commitment`, `send` and `read` functions to commit, reveal, settle and claim, checking the payouts. It takes about three minutes.

Not tested headlessly: the wallet extension itself (connecting, and Varial's `signTransaction` prompt), the page's buttons and forms in a real browser, and the bid-file download and upload.

## Tests

`cargo test` runs 21 tests:

- Unit tests (`src/test.rs`): single-unit second price; a multi-unit auction with a partial fill; an exact fill priced at the highest losing bid; an undersubscribed auction priced at the reserve with unsold units returned; a sealed bid that forfeits 25 percent while the seller gets none of it; ties, including a tie on a partially filled bid revealed in reverse order; every refusal (reserve 0, quantity 0, quantity below the minimum, low deposit, windows, claims before settlement and twice, and others); the overflow path in quantity times price; the allowlist; a copied commitment; a claim whose transfer fails because the bidder is deauthorized, which keeps the payout until the bidder is authorized again; a fee-taking token being refused; events; storage lifetimes through the windows and the claim period; 300 bidders on one auction with the bounded book compared with clearing over every bid; and `scripts/commitment.sh` run on four inputs and compared with the contract.
- Authorization tests (`src/auth_test.rs`): each entry point is called with recorded authorization and the test checks which address authorized which function; then it is called with only a different address's authorization mocked and must fail, and with no authorization at all. `settle` must need none.
- A model-based property test (`src/model_test.rs`, proptest, random sequences of up to 39 calls by five actors across several auctions). The model keeps every revealed bid and clears unit by unit, a different method from the contract's bounded book. After every step the test checks that both agree on every refusal, payout, wallet balance and result, that each token's balance equals what is owed plus what is locked, that the per-auction accounts add up to the per-token totals, and that no token is created or lost. It runs 32 sequences by default; set `TB_CASES` for more.
- A second property test: with one unit, the winner is the highest valid bid and pays the larger of the reserve and the highest other bid.

`python3 scripts/mutate.py` plants 28 deliberate bugs in the contract one at a time, including the removal of each of the six `require_auth` calls, and checks that the tests catch each one. It writes scratch copies to the system temporary directory (set `TMPDIR` to move them).

Results on 2026-12-22 (Linux x86-64, Rust 1.95, Stellar CLI 30.0.1, soroban-sdk 30.1): `cargo test` reports `test result: ok. 21 passed; 0 failed`, about 3.5 minutes of test time on a busy 12-core machine, most of it the 300-bidder test and the model test. `python3 scripts/mutate.py` reports `28 of 28 mutants killed`. The mutants: losing bids never set the price; bids below the reserve enter the book; a tie goes to the later commit; sealed bids forfeit nothing; forfeits go to the seller; a reveal may cost more than the deposit; the seller may bid; the commit window is one ledger longer; an auction can be settled twice; a bid can be claimed twice; the commitment leaves out the bidder; unsold units are not returned; the marginal bid gets its full quantity; the allowlist is ignored; the deposit floor is ignored; a reserve of 0 is accepted; the book drops a bid that can still set the price; the book never drops a bid; storage TTL is never extended; fee-taking tokens are accepted; a reveal does not release the bid's forfeit; a claim does not reduce the auction's account; and each of the six `require_auth` calls removed in turn (create, approve, commit, reveal, claim, claim_seller). The mutation run takes about 90 minutes on that machine. `node test.mjs` and `node test-write.mjs` against the contract below printed `all checks passed` and `all write-path checks passed`.

## On testnet

Run of `scripts/testnet-demo.sh` on 2026-12-22 (auction 1, the regulated-asset case described above). Every check in the script printed `ok`, ending with `RESULT: OK - every payout, the clearing price and the final balances match`. Dave's refused commit fails in simulation (`Error(Contract, #21)`, NotApproved), so it has no transaction.

- Tenderbox contract: `CDRUR7BXUNQXG6WCRDH7D7BF7CKCR63IY3BQUIXNLISCEMFJCOHBVVKN` (https://stellar.expert/explorer/testnet/contract/CDRUR7BXUNQXG6WCRDH7D7BF7CKCR63IY3BQUIXNLISCEMFJCOHBVVKN)
- TBILL asset contract (AUTH_REQUIRED issuer `GAKJT6I4JLLBIVLEKYQ7RCGKT7XYT5WA7B2HO3TYX6AUTCOCTQYWVV5U`): `CDYVZCXX3CEV5RHRZWI4RVKAEYU5NPVJTAPMSC7EJSIEEWXWV73FPGCR`
- Native XLM asset contract: `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- Wasm hash: `81ddce06a9bffa846cda692cef04b0ddb2e0c438a84c69648151c2662f269e3c`

| Step | Transaction |
|---|---|
| seller sets AUTH_REQUIRED on its account | https://stellar.expert/explorer/testnet/tx/3206a022595e83d1ae132107104e1e0ecad94441295f2aeab0d08e9b5f31674d |
| alice opens a TBILL trustline | https://stellar.expert/explorer/testnet/tx/0d44bfcd7aeced597c0df267993515c54a8918f777b4c4d4b946849b2ee31964 |
| issuer authorizes alice to hold TBILL | https://stellar.expert/explorer/testnet/tx/114bc2533038518a9665465c97ab4697e213f42689a92125a651097717b3adb0 |
| deploy the TBILL asset contract | https://stellar.expert/explorer/testnet/tx/3695f883ccb6a67611822608407a32f8a4d0a4bb8a7a82e42a65a20626fba044 |
| deploy Tenderbox | https://stellar.expert/explorer/testnet/tx/d1401cf95dd6a5062411c185ecca2fc2d529ddeb1e9af9ff84714835aaa2c9c3 |
| issuer authorizes the contract to hold TBILL | https://stellar.expert/explorer/testnet/tx/fec3c76daf1db2de8165412e8ac64faa15fdea1bd01d323c1f11dc44b04a0c14 |
| create (10 TBILL escrowed, allowlist on, 50% forfeit) | https://stellar.expert/explorer/testnet/tx/f4d53d8cac1ec92c8fe89a94be752729d62870cac78332f88b77cfc46cc19a50 |
| approve alice, bob and carol | https://stellar.expert/explorer/testnet/tx/441465dac887c552f6d6cd7d53e9a486805d06b9e6a00a29c128c55bcb4898cf |
| alice commits (25 XLM deposit) | https://stellar.expert/explorer/testnet/tx/a1be727cb20776f7041e22243489b1f3300504121bf250956bf38d0271202f16 |
| bob commits (12 XLM deposit) | https://stellar.expert/explorer/testnet/tx/c5572218b6c36032998a4316279adbf6d0a9165b0d121074dbb40377d41c3bd1 |
| carol commits (10 XLM deposit) | https://stellar.expert/explorer/testnet/tx/675873a850773a7ac081e39fa5740e722e48dfb916cf975f354841af84184f14 |
| alice reveals 6 at 3 | https://stellar.expert/explorer/testnet/tx/bd5094e2d1b7c4bc072c72ed14d9cb17f7105ab981c52692b1a260c9661ea6aa |
| bob reveals 6 at 2 | https://stellar.expert/explorer/testnet/tx/525a7db6c31fd278fcdb00f06f99150c39b5e457cee912cf62a648afd611326e |
| settle by dave: sold 10 at 2 | https://stellar.expert/explorer/testnet/tx/e16ddd5d6d53236e0096108e9b2e8bf0f435aa4225e111d1ec859c37ffd9bcf8 |
| alice claims 6 TBILL and 13 XLM | https://stellar.expert/explorer/testnet/tx/653f702c4be51374e02df35ca106e431faa5d796e616c2a032f0fab8c1d2a673 |
| bob claims 4 TBILL and 4 XLM | https://stellar.expert/explorer/testnet/tx/899db273209e6388359e697711dabcac678fc64df7cbc855305d9ed1888bf3bf |
| carol claims 5 XLM (5 XLM locked) | https://stellar.expert/explorer/testnet/tx/41b778a5d3f502528ecabc6a5caa912f471a48591b6737883eb47296ac7cc18e |
| seller claims 20 XLM | https://stellar.expert/explorer/testnet/tx/292cdac48a8979bb180f89328338c9fdf3f1a3ab1767b52485624b893ed5f891 |

After the claims the contract owes 0 TBILL and 0 XLM and holds exactly carol's 5 locked XLM. The same contract also holds auctions 2 and 3, opened by `web/test-write.mjs` runs. A second run, from a clean clone of this repository with fresh friendbot identities, deployed contract `CA65QFOEQ4BWSKR5TOZPG3VGHOAB3SKZWL23XWZKAQINQF6LHJP43NMH` from the same Wasm hash and passed every check (settle: https://stellar.expert/explorer/testnet/tx/1f688977902311f68c8d4f5869e7ca06695b3c36a6e7aa8d34cbf8c2cbc733ba); both web tests passed against it. Each run of the demo deploys a new contract, so your run prints different ids.

## Limits

- Not audited. Testnet only.
- The seller can bid through accounts it controls (see "What is not prevented").
- Bids are visible after reveal, as in any commit-reveal auction.
- A tie at the margin goes to the earlier commit; there is no pro-rata split.
- Prices are whole payment-token base units per lot-token base unit. With two 7-decimal tokens that means whole payment tokens per lot token; a finer price cannot be expressed.
- `supply` may be at most 99 times `min_quantity`, which is what bounds the book.
- `scripts/commitment.sh` handles values up to 18 digits.
- The web page has been tested only as far as the headless checks above go.
- Testnet is reset from time to time. If the ids below are gone, `scripts/testnet-demo.sh` re-creates the whole run.
