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
cargo install --locked stellar-cli    # or a release binary from https://github.com/stellar/stellar-cli/releases/tag/v30.0.1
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
- A model-based property test (`src/model_test.rs`, proptest, 200 random sequences of up to 44 calls by four actors across several auctions). It runs every call against the contract and against an independent model that clears auctions unit by unit, a different method from the contract's. After every step it checks that both agree on every refusal, every credit, every wallet balance and every result, that each token's escrow balance equals what the contract owes, and that no token is created or lost.
- A second property test: with one unit, the winner is the highest valid bid and pays the larger of the reserve and the highest other bid.

`python3 scripts/mutate.py` plants 13 deliberate bugs in the contract, one at a time, and checks that the tests catch each one.

RESULTS_PLACEHOLDER

## On testnet

TESTNET_PLACEHOLDER

## Limits

- Not audited. Use it on testnet only.
- The deposit is public, so it shows an upper bound on quantity times price. Over-depositing hides the bid's size; there is no zero-knowledge privacy.
- Bids are visible after reveal, as in any commit-reveal auction. A bidder who sees the others' reveals can choose not to reveal; that bid then cannot win and is only refunded.
- A tie at the margin goes to the earlier bid; there is no pro-rata split.
- Prices are whole payment-token base units per lot-token base unit, so a price below 1 base unit per base unit cannot be expressed.
- `scripts/commitment.sh` handles values up to 18 digits.
- At most 32 bids per auction.
- No front end. The contract is driven with the Stellar CLI.
- Storage entries are extended on every write; an auction left untouched for about a month on testnet could expire from live state and would need a restore.
