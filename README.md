# Tenderbox

Tenderbox is a Soroban contract for sealed-bid, uniform-price auctions of any Stellar token. A seller escrows a number of units of a token, for example shares of a tokenized fund, a bond token or a fixed allocation of a new asset, and names the token buyers pay in. Bidders send a hidden bid (how many units, and the most they will pay per unit) with a deposit. Once bids are revealed, units go to the highest prices first, and every winner pays the same price per unit: the highest price that lost a unit, or the seller's reserve if no unit above the reserve went unsold.

With one unit for sale this is the classic second-price (Vickrey) auction: the highest bidder wins and pays the second-highest bid. With many units and one unit per bidder it is the (N+1)th-price auction. In both cases bidding what the units are really worth to you is the best strategy, because your own bid decides whether you win, not what you pay.

Author: Benjamin Meadows. License: MIT.

## Who it is for

- Issuers of tokenized assets on Stellar who want price discovery for a primary sale or a new tranche, the way US Treasury bills are sold: sealed bids, one clearing price for everyone.
- Projects selling a fixed token allocation that want a fair price without a first-come race or a fixed price set by guesswork.
- Developers who need an auction primitive they can call from their own contracts or scripts: Tenderbox works with any SEP-41 token on either side, including Stellar Asset Contracts for classic assets and native XLM.

## How it works

1. `create`: the seller names the lot token, the payment token, the number of units, a reserve price per unit, and the length of the commit and reveal windows in ledgers. The units move into the contract.
2. `commit`: during the commit window a bidder sends the SHA-256 commitment of (auction id, bidder address, quantity, price, salt) and a deposit in the payment token. Nobody, the seller included, can read the bid. The deposit must cover quantity times price, so a bidder who wants to hide the size of the bid deposits more than it costs.
3. `reveal`: during the reveal window the bidder sends quantity, price and salt. The contract checks them against the commitment and the deposit. A bid that is never revealed cannot win, and its deposit is refunded in full.
4. `settle`: after the reveal window anyone can settle. Valid bids (revealed, at or above the reserve) are ranked by price, earlier bid first on a tie, and filled in that order until the units run out. The last bid filled may be filled in part. Every winner pays the clearing price.
5. `withdraw`: settlement only records credits. Each party pulls its own: the seller its proceeds and any unsold units, each winner its units and the rest of its deposit, each losing bidder its whole deposit.

Design choices:

- Pull payments. No call ever pays an address other than the caller. On Stellar a payment to an account without a trustline fails, so paying everyone inside `settle` would let one account block the whole auction.
- Conservation. For each token, the contract's balance always equals `owed(token)`: units and deposits in escrow on open auctions plus credits not yet withdrawn. The tests check this after every step.
- The commitment includes the bidder's address, so copying another bidder's commitment does not let you reveal it.
- At most 32 bids per auction, so settlement fits in one transaction.
- Windows are measured in ledger sequence numbers.

The contract is one file, `contracts/tenderbox/src/lib.rs`, with no dependencies beyond `soroban-sdk`.

## How to run

Requirements: Rust 1.91 or later with the `wasm32v1-none` target, Stellar CLI 30.0.1 (soroban-sdk 30 contracts must be built with `stellar contract build`), plus `bash`, `curl` and `xxd`. Install steps for the CLI are at https://developers.stellar.org/docs/build/smart-contracts/getting-started/setup

```
rustup target add wasm32v1-none
cargo install --locked stellar-cli --version 30.0.1    # or a release binary from https://github.com/stellar/stellar-cli/releases/tag/v30.0.1
```

Clone, test and build:

```
git clone <this repository> tenderbox
cd tenderbox
cargo test
stellar contract build
```

Run one full auction on testnet (the one command that starts the demo):

```
scripts/testnet-demo.sh
```

No environment variables are required. The script creates four throwaway identities funded by friendbot (seller, alice, bob, carol) and stores their keys outside the repository in `~/.config/tenderbox-demo` (set `TENDERBOX_CONFIG_DIR` to change it). It issues a test asset TBOND from the seller, deploys a fresh copy of the contract, and runs an auction for 10 TBOND paid in testnet XLM:

- alice bids 6 TBOND at 3 XLM each and reveals,
- bob bids 6 TBOND at 2 XLM each and reveals,
- carol bids 2 TBOND at 5 XLM each and never reveals.

Expected result: alice gets 6 TBOND, bob gets 4, both pay 2 XLM per TBOND (bob's price is the highest price that lost a unit), the seller receives 20 XLM, carol gets her whole deposit back, and the contract ends owing and holding nothing. The script waits for the windows to pass, which takes a few minutes, prints every transaction with a stellar.expert link, and ends with `RESULT: OK` only if the on-chain result matches. Optional: `COMMIT_LEDGERS` and `REVEAL_LEDGERS` set the window lengths (defaults 24 and 16).

To compute a commitment for your own bid without sending it to anyone:

```
scripts/commitment.sh <auction id> <your address> <quantity> <price> <64 hex characters of salt>
```

The contract also has a `commitment` view, but calling it through an RPC shows your bid to that RPC.

## Tests

`cargo test` runs:

- Unit tests (`src/test.rs`) for single-unit second price, a multi-unit auction with a partial fill, an exact fill priced at the highest losing bid, an undersubscribed auction priced at the reserve with unsold units returned, unrevealed bids, ties, a copied commitment, the 32-bid limit, every refusal, and a fixed commitment vector shared with `scripts/commitment.sh` so the shell helper and the contract agree.
- A model-based property test (`src/model_test.rs`, proptest, random sequences of up to 35 calls by four actors across several auctions). It runs every call against the contract and against an independent model that clears auctions unit by unit, a different method from the contract's. After every step it checks that both agree on every refusal, every credit, every wallet balance and every result, that each token's escrow balance equals what the contract owes, and that no token is created or lost.
- A second property test: with one unit, the winner is the highest valid bid and pays the larger of the reserve and the highest other bid.

`python3 scripts/mutate.py` plants 13 deliberate bugs in the contract, one at a time, and checks that the tests catch each one.

Results on 2026-12-22 (Linux x86-64, Rust 1.95, soroban-sdk 30.1): `cargo test` reports `test result: ok. 12 passed; 0 failed`, about 75 seconds of test time on a busy machine. With `TB_CASES=256 cargo test` (256 random sequences instead of the default 32) the same 12 tests pass. `python3 scripts/mutate.py` reports `13 of 13 mutants killed`. The mutants: losing bids never set the price, bids below the reserve can win, a tie goes to the later bid, unrevealed deposits are kept, a reveal may cost more than the deposit, the seller may bid, the commit window is one ledger longer, the settled check is removed, withdraw does not clear the credit, the commitment leaves out the bidder, unsold units are not returned to the seller, the marginal bid gets its full quantity, and withdraw does not reduce what is owed.

The model test runs 32 sequences by default so that `cargo test` stays quick; set `TB_CASES` for a longer run.

## On testnet

One full run of `scripts/testnet-demo.sh` on 2026-12-22 (auction 1, reserve 1 XLM per TBOND, 10 TBOND for sale):

- Tenderbox contract: `CCQDNIBKS4JXHMFQL5KVCGDQNMSG2FE7ZDWGPWQKXH4GVPFSYNNSIJYI` (https://stellar.expert/explorer/testnet/contract/CCQDNIBKS4JXHMFQL5KVCGDQNMSG2FE7ZDWGPWQKXH4GVPFSYNNSIJYI)
- TBOND asset contract: `CCDUGAB4UC2CGYKTPPAFI76WIYHW4CI7PARPRJGBC4BJUDEEGYD4OXV4`
- Native XLM asset contract: `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- Wasm hash: `db360775fb2c8abaa0f4069b3003e59faac32293caac1020278ae10d910dbd67`

| Step | Transaction |
|---|---|
| deploy | https://stellar.expert/explorer/testnet/tx/dff176e8cffa085d87531726dc60a071021aa11708d604a560e1a67088b33e2b |
| create (seller escrows 10 TBOND) | https://stellar.expert/explorer/testnet/tx/bf0cb3e5fd159aa9df8b38ea26b8af8a1bb8637ca239fc6bc836bb725abe9a47 |
| alice commit (25 XLM deposit) | https://stellar.expert/explorer/testnet/tx/03abf9e119e882829c3f7ae069df29d269ebf3f3cc4b46075a905cfa465d34cc |
| bob commit (12 XLM deposit) | https://stellar.expert/explorer/testnet/tx/9497732a667e0616ee78bf2ba3cc60b056fafcf5e0f4cf0f52c9bae5e407bc98 |
| carol commit (10 XLM deposit) | https://stellar.expert/explorer/testnet/tx/155e0c88b83fd71ededb513d5a1dc764b4874a0f659f5cb0c69230900107959e |
| alice reveal (6 at 3) | https://stellar.expert/explorer/testnet/tx/295ba96050f84db261833392c0a0dff22ec1d04510d09cfd6a7a5982f0d86a97 |
| bob reveal (6 at 2) | https://stellar.expert/explorer/testnet/tx/993d9cb5ee6d1ac5386c0a0084586a189d1c22fd28ce009baa597215d0cc3d96 |
| settle (sold 10 at 2) | https://stellar.expert/explorer/testnet/tx/0b717747ef88d8decab4534cab97354d9cf19449c26aadf75b6326a9e7c40e28 |
| seller withdraws 20 XLM | https://stellar.expert/explorer/testnet/tx/912b9520c7886dfe3bb12dd38d2591e72da20b5ca341fe1948970040953f45ba |
| alice withdraws 6 TBOND | https://stellar.expert/explorer/testnet/tx/6ca7a36b13c270c753c5ddc9ba53db354445ff818349cdff0ce1e792d229a6c9 |
| alice withdraws 13 XLM | https://stellar.expert/explorer/testnet/tx/ebcfb502220cd83536f61ee9ffa3ceebb494db3caccfa763dcb479581202c2d5 |
| bob withdraws 4 TBOND | https://stellar.expert/explorer/testnet/tx/779202fc9f66a7b3e8af358adc48a05e6918b0c11a72d7997b2e38e42adf807d |
| bob withdraws 4 XLM | https://stellar.expert/explorer/testnet/tx/a2f81bfb3d37a12ac630209656de7c02b480a82e1faf592358b67b55b0d268e0 |
| carol withdraws her 10 XLM deposit | https://stellar.expert/explorer/testnet/tx/48689dc7e119b0a2632ab9995f4b4d9ce13e10c7e32e74437abe9b70278bffe2 |

After the withdrawals the contract owed 0 and held 0 of both tokens. The `Cleared` event on the settle transaction shows `sold: 100000000, price: 2` (10 TBOND at 2 XLM each, in 7-decimal base units). A second run, from a clean clone of this repository with fresh friendbot identities, deployed contract `CDYDCXWM3K6OYNWPTNPXERD6L6M4F7ON6LF7LATQDTBQL6HCGEFEGICC` from the same Wasm hash, with the same result (settle: https://stellar.expert/explorer/testnet/tx/c01ead1d4ee32566e3a54f5bdafd8f2204025a825258f4f939d8c7026f846339). Each run of the demo deploys a new contract, so your run will print different ids.

## Limits

- Not audited. Use it on testnet only.
- The deposit is public, so it shows an upper bound on quantity times price. Over-depositing hides the bid's size; there is no zero-knowledge privacy.
- Bids are visible after reveal, as in any commit-reveal auction. A bidder who sees the others' reveals can choose not to reveal; that bid then cannot win and is only refunded.
- Bidding your true value is the best strategy only when each bidder wants one unit. A bidder who wants several units can sometimes lower the clearing price by asking for fewer, as in any uniform-price auction.
- A tie at the margin goes to the earlier bid; there is no pro-rata split.
- Prices are whole payment-token base units per lot-token base unit, so a price below 1 base unit per base unit cannot be expressed.
- `scripts/commitment.sh` handles values up to 18 digits.
- At most 32 bids per auction.
- No front end. The contract is driven with the Stellar CLI.
- Storage entries are extended on every write; an auction left untouched for about a month on testnet could expire from live state and would need a restore.
