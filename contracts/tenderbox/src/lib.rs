//! Tenderbox: sealed-bid uniform-price auctions for Stellar tokens.
//!
//! A seller escrows `supply` lot-token base units and names a payment token.
//! Prices are quoted per whole unit of the lot token, `lot_unit` base units
//! (10^7 for a 7-decimal Stellar asset), in payment-token base units. A price
//! of 9_850_000 with 7-decimal tokens is 0.985 payment tokens per lot token.
//!
//! During the commit window each bidder sends a deposit in the payment token
//! together with the SHA-256 commitment of a (quantity, price, salt) triple.
//! During the reveal window bidders disclose the triple. After the reveal
//! window anyone can settle: units go to the highest prices first (the earlier
//! commit wins a tie), and every winner pays the same price per unit, the
//! highest price that lost a unit, or the reserve if no unit above the reserve
//! went unsold. With one unit this is the second-price (Vickrey) auction.
//!
//! Rounding. A winner of `q` base units at price `p` pays
//! `ceil(q * p / lot_unit)` payment base units, so a winner pays at most one
//! base unit more than the exact amount, and that dust goes to the seller. The
//! same `cost` function sets the deposit a bid needs and the floor for every
//! deposit, so a winner's payment never exceeds its deposit. The seller's
//! proceeds are the sum of the winners' payments, so nothing is created or
//! lost to rounding.
//!
//! Bounded work. Commits are stored one per bidder, so any number of bidders
//! can commit. Revealed bids at or above the reserve enter a book sorted by
//! price. A bid is dropped from the book as soon as the bids above it hold
//! more units than the supply, because it can then neither win a unit nor set
//! the price. `create` requires `supply <= (BOOK_MAX - 1) * min_quantity`, so
//! the book never holds more than `BOOK_MAX` bids and `settle` only reads and
//! writes the book.
//!
//! Sealed bids. A bid that is never revealed cannot win, and it forfeits
//! `forfeit_bps` (at least 1) of its deposit. Forfeits are locked in the
//! contract for good: nobody, the seller included, can withdraw them.
//!
//! Payouts are pulled. After settlement each bidder calls `claim_refund` (the
//! payment token) and `claim_units` (the lot token), or `claim` for both, and
//! the seller calls `claim_seller`. The refund never depends on the lot token,
//! so an issuer that refuses to authorize a winner for the lot token cannot
//! hold the winner's refund. Each auction keeps its own account of what it
//! owes in each token, and for each token the contract's balance equals
//! `owed(token) + locked(token)`.
#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Bytes,
    BytesN, Env, Vec,
};

/// Most revealed bids the book holds at once.
pub const BOOK_MAX: u32 = 100;
/// Longest commit or reveal window, in ledgers.
pub const MAX_WINDOW: u32 = 1_000_000;
/// Ledgers after the reveal window during which every entry an auction needs
/// for claims stays live (7 days at 5 seconds a ledger). A claim made later
/// still works on the network: Soroban restores an archived entry when a
/// transaction uses it, for a fee.
pub const CLAIM_GRACE: u32 = 120_960;
/// Basis points in 100 percent.
pub const BPS: u32 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NoAuction = 1,
    BadSupply = 2,
    BadReserve = 3,
    BadWindows = 4,
    SameToken = 5,
    NotCommitPhase = 6,
    NotRevealPhase = 7,
    NotEnded = 8,
    Settled = 9,
    SellerBid = 10,
    AlreadyBid = 11,
    LowDeposit = 12,
    BadMinQuantity = 13,
    NoBid = 14,
    Revealed = 15,
    BadQuantity = 16,
    BadPrice = 17,
    HashMismatch = 18,
    OverDeposit = 19,
    BadForfeit = 20,
    NotApproved = 21,
    NoAllowlist = 22,
    NotSettled = 23,
    Claimed = 24,
    TokenMismatch = 25,
    BadMinDeposit = 26,
    BadLotUnit = 27,
}

/// Where an auction stands at the current ledger.
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Phase {
    Commit = 0,
    Reveal = 1,
    Ended = 2,
    Settled = 3,
}

/// What the seller chooses when opening an auction.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Terms {
    pub lot_token: Address,
    pub pay_token: Address,
    /// Units for sale, in lot-token base units.
    pub supply: i128,
    /// Lot-token base units that one quoted price buys (10^7 for a whole
    /// 7-decimal token; 1 to price each base unit).
    pub lot_unit: i128,
    /// Lowest price per `lot_unit` that can win, in payment base units, at
    /// least 1.
    pub reserve: i128,
    /// Smallest quantity a bid may ask for, in lot-token base units.
    pub min_quantity: i128,
    /// Smallest deposit a commit may send. The contract also requires at
    /// least `cost(min_quantity, reserve)`, the cost of the smallest valid
    /// bid.
    pub min_deposit: i128,
    /// Share of a deposit forfeited when the bid is never revealed, in basis
    /// points (1 to 10000).
    pub forfeit_bps: u32,
    /// When true only addresses the seller approves may commit.
    pub allowlist: bool,
    pub commit_ledgers: u32,
    pub reveal_ledgers: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Auction {
    pub seller: Address,
    pub terms: Terms,
    /// Effective deposit floor: max(min_deposit, cost(min_quantity, reserve)).
    pub deposit_floor: i128,
    /// Last ledger that accepts a commit.
    pub commit_end: u32,
    /// Last ledger that accepts a reveal.
    pub reveal_end: u32,
    pub bid_count: u32,
    pub revealed_count: u32,
    /// Forfeits of the bids not yet revealed; final at settlement.
    pub sealed_forfeit: i128,
    pub settled: bool,
    /// Lot-token base units sold at settlement.
    pub sold: i128,
    /// Uniform price per `lot_unit` paid by every winner.
    pub price: i128,
    /// Sum of the winners' payments, owed to the seller.
    pub proceeds: i128,
    pub seller_claimed: bool,
    /// What this auction still owes in the payment token and the lot token.
    pub owed_pay: i128,
    pub owed_lot: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bid {
    pub commitment: BytesN<32>,
    pub deposit: i128,
    /// Commit order, 0 first. The earlier commit wins a tie.
    pub seq: u32,
    pub revealed: bool,
    /// Valid only when `revealed`.
    pub quantity: i128,
    /// Valid only when `revealed`.
    pub price: i128,
    pub refund_claimed: bool,
    pub units_claimed: bool,
}

/// A revealed bid in the book.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub bidder: Address,
    pub seq: u32,
    pub quantity: i128,
    pub price: i128,
    /// Units won, set at settlement.
    pub filled: i128,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Count,
    Auction(u64),
    Bid(u64, Address),
    Book(u64),
    Approved(u64, Address),
    /// Everything the contract owes in one token, across auctions.
    Owed(Address),
    /// Forfeits locked in the contract for good, per token.
    Locked(Address),
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Created {
    #[topic]
    pub id: u64,
    pub seller: Address,
    pub supply: i128,
    pub reserve: i128,
    pub commit_end: u32,
    pub reveal_end: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Approved {
    #[topic]
    pub id: u64,
    pub bidder: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revoked {
    #[topic]
    pub id: u64,
    pub bidder: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Committed {
    #[topic]
    pub id: u64,
    pub bidder: Address,
    pub deposit: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revealed {
    #[topic]
    pub id: u64,
    pub bidder: Address,
    pub quantity: i128,
    pub price: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cleared {
    #[topic]
    pub id: u64,
    pub sold: i128,
    pub price: i128,
    pub proceeds: i128,
    pub forfeited: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claimed {
    #[topic]
    pub id: u64,
    pub owner: Address,
    pub lot: i128,
    pub pay: i128,
}

#[contract]
pub struct Tenderbox;

/// Ledgers an auction's entries must stay live from now: its remaining
/// windows plus the claim grace period, capped at the network maximum.
fn ttl_target(env: &Env, a: &Auction) -> u32 {
    let now = env.ledger().sequence();
    let want = a.reveal_end.saturating_sub(now).saturating_add(CLAIM_GRACE);
    let max = env.storage().max_ttl();
    if want > max {
        max
    } else {
        want
    }
}

/// Extra ledgers added whenever an entry is extended (one day at 5 seconds a
/// ledger), so an entry is extended at most about once a day. This also keeps
/// a transaction's rent the same between simulation and execution: for an
/// open auction the target is a fixed ledger, and after it the entries
/// usually sit above the threshold and are not extended at all.
const TTL_SLACK: u32 = 17_280;

fn slack(env: &Env, ttl: u32) -> u32 {
    let max = env.storage().max_ttl();
    let to = ttl.saturating_add(TTL_SLACK);
    if to > max {
        max
    } else {
        to
    }
}

/// Makes sure `key` lives at least `ttl` more ledgers.
fn keep(env: &Env, key: &Key, ttl: u32) {
    env.storage().persistent().extend_ttl(key, ttl, slack(env, ttl));
}

fn keep_instance(env: &Env, ttl: u32) {
    env.storage().instance().extend_ttl(ttl, slack(env, ttl));
}

fn load_auction(env: &Env, id: u64) -> Result<Auction, Error> {
    env.storage()
        .persistent()
        .get(&Key::Auction(id))
        .ok_or(Error::NoAuction)
}

/// Saves the auction and extends it, the instance and the book.
fn save_auction(env: &Env, id: u64, a: &Auction) {
    let ttl = ttl_target(env, a);
    let key = Key::Auction(id);
    env.storage().persistent().set(&key, a);
    keep(env, &key, ttl);
    let book = Key::Book(id);
    if env.storage().persistent().has(&book) {
        keep(env, &book, ttl);
    }
    keep_instance(env, ttl);
}

fn load_book(env: &Env, id: u64) -> Vec<Entry> {
    env.storage()
        .persistent()
        .get(&Key::Book(id))
        .unwrap_or(Vec::new(env))
}

fn save_book(env: &Env, id: u64, book: &Vec<Entry>, ttl: u32) {
    let key = Key::Book(id);
    env.storage().persistent().set(&key, book);
    keep(env, &key, ttl);
}

fn load_bid(env: &Env, id: u64, bidder: &Address) -> Result<Bid, Error> {
    env.storage()
        .persistent()
        .get(&Key::Bid(id, bidder.clone()))
        .ok_or(Error::NoBid)
}

fn save_bid(env: &Env, id: u64, bidder: &Address, b: &Bid, ttl: u32) {
    let key = Key::Bid(id, bidder.clone());
    env.storage().persistent().set(&key, b);
    keep(env, &key, ttl);
}

fn get_i128(env: &Env, key: &Key) -> i128 {
    env.storage().persistent().get(key).unwrap_or(0)
}

/// Adds `delta` to a per-token total and keeps it live for at least `ttl`
/// ledgers.
fn add_i128(env: &Env, key: &Key, delta: i128, ttl: u32) {
    let v = get_i128(env, key) + delta;
    if v == 0 {
        env.storage().persistent().remove(key);
    } else {
        env.storage().persistent().set(key, &v);
        keep(env, key, ttl);
    }
}

fn phase_of(env: &Env, a: &Auction) -> Phase {
    let now = env.ledger().sequence();
    if a.settled {
        Phase::Settled
    } else if now <= a.commit_end {
        Phase::Commit
    } else if now <= a.reveal_end {
        Phase::Reveal
    } else {
        Phase::Ended
    }
}

/// Floor of `amount * bps / 10000` without overflow.
pub fn forfeit_of(amount: i128, bps: u32) -> i128 {
    let b = bps as i128;
    let n = BPS as i128;
    amount / n * b + amount % n * b / n
}

/// Payment base units for `quantity` lot base units at `price` per
/// `lot_unit`: the exact value of `quantity * price / lot_unit` rounded up.
/// The product is formed in 256 bits, so this is `None` only when the
/// rounded-up result itself does not fit in an `i128` (or an input is
/// negative or `lot_unit` is not positive).
pub fn cost(quantity: i128, price: i128, lot_unit: i128) -> Option<i128> {
    if quantity < 0 || price < 0 || lot_unit < 1 {
        return None;
    }
    let (hi, lo) = mul_wide(quantity as u128, price as u128);
    let (q, r) = div_wide(hi, lo, lot_unit as u128)?;
    let c = if r != 0 { q.checked_add(1)? } else { q };
    if c > i128::MAX as u128 {
        return None;
    }
    Some(c as i128)
}

/// Full 256-bit product of two `u128`s, as (high, low) halves.
fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const M: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & M);
    let (b1, b0) = (b >> 64, b & M);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & M) + (p10 & M);
    let lo = (p00 & M) | (mid << 64);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    (hi, lo)
}

/// Divides the 256-bit number (hi, lo) by `d`, returning (quotient,
/// remainder), or `None` if the quotient does not fit in a `u128`.
fn div_wide(hi: u128, lo: u128, d: u128) -> Option<(u128, u128)> {
    if hi >= d {
        return None;
    }
    let mut r = hi;
    let mut q: u128 = 0;
    for i in (0..128).rev() {
        let carry = r >> 127;
        r = (r << 1) | ((lo >> i) & 1);
        q <<= 1;
        if carry == 1 || r >= d {
            r = r.wrapping_sub(d);
            q |= 1;
        }
    }
    Some((q, r))
}

/// Moves `amount` of `token` from `from` into the contract and checks that
/// the contract's balance grew by exactly `amount`, which rules out tokens
/// that take a fee or otherwise move a different amount.
fn pull(env: &Env, token: &Address, from: &Address, amount: i128) -> Result<(), Error> {
    let t = token::Client::new(env, token);
    let me = env.current_contract_address();
    let before = t.balance(&me);
    t.transfer(from, &me, &amount);
    if t.balance(&me) - before != amount {
        return Err(Error::TokenMismatch);
    }
    Ok(())
}

fn push(env: &Env, token: &Address, to: &Address, amount: i128, ttl: u32) {
    if amount > 0 {
        token::Client::new(env, token).transfer(&env.current_contract_address(), to, &amount);
        add_i128(env, &Key::Owed(token.clone()), -amount, ttl);
    }
}

/// SHA-256 of: auction id (8 bytes, big-endian) || bidder strkey (ASCII) ||
/// quantity (16 bytes, big-endian) || price (16 bytes, big-endian) || salt.
pub fn commitment_of(
    env: &Env,
    id: u64,
    bidder: &Address,
    quantity: i128,
    price: i128,
    salt: &BytesN<32>,
) -> BytesN<32> {
    let mut pre = Bytes::from_array(env, &id.to_be_bytes());
    let s = bidder.to_string();
    let n = s.len() as usize;
    let mut buf = [0u8; 128];
    s.copy_into_slice(&mut buf[..n]);
    pre.extend_from_slice(&buf[..n]);
    pre.extend_from_array(&quantity.to_be_bytes());
    pre.extend_from_array(&price.to_be_bytes());
    pre.append(&Bytes::from(salt.clone()));
    env.crypto().sha256(&pre).to_bytes()
}

/// Inserts a revealed bid into the book, highest price first and the earlier
/// commit first on a tie, then drops bids from the bottom while the bids
/// above the bottom one hold more than `supply` units.
fn insert(book: &mut Vec<Entry>, e: Entry, supply: i128) {
    let mut pos = book.len();
    while pos > 0 {
        let above = book.get_unchecked(pos - 1);
        if above.price > e.price || (above.price == e.price && above.seq < e.seq) {
            break;
        }
        pos -= 1;
    }
    book.insert(pos, e);
    loop {
        let n = book.len();
        if n < 2 {
            break;
        }
        // A sum that does not fit in an i128 is certainly above `supply`.
        let mut units: Option<i128> = Some(0);
        for i in 0..n - 1 {
            units = units.and_then(|u| u.checked_add(book.get_unchecked(i).quantity));
        }
        if units.map_or(true, |u| u > supply) {
            book.pop_back();
        } else {
            break;
        }
    }
}

/// Fills the book in order and returns (sold, price).
fn clear(book: &mut Vec<Entry>, supply: i128, reserve: i128) -> (i128, i128) {
    let mut remaining = supply;
    let mut price = reserve;
    let mut priced = false;
    for i in 0..book.len() {
        let mut e = book.get_unchecked(i);
        let take = if e.quantity < remaining { e.quantity } else { remaining };
        e.filled = take;
        remaining -= take;
        if take < e.quantity && !priced {
            price = e.price;
            priced = true;
        }
        book.set(i, e);
    }
    (supply - remaining, price)
}

fn check_terms(env: &Env, t: &Terms) -> Result<i128, Error> {
    if t.supply < 1 {
        return Err(Error::BadSupply);
    }
    if t.lot_unit < 1 {
        return Err(Error::BadLotUnit);
    }
    if t.reserve < 1 {
        return Err(Error::BadReserve);
    }
    if t.min_quantity < 1 || t.min_quantity > t.supply {
        return Err(Error::BadMinQuantity);
    }
    // A book that keeps a bid only while the bids above it hold at most
    // `supply` units has at most supply / min_quantity + 1 bids. A product
    // too large for an i128 is certainly at least `supply`.
    match t.min_quantity.checked_mul((BOOK_MAX - 1) as i128) {
        Some(u) if u < t.supply => return Err(Error::BadMinQuantity),
        _ => {}
    }
    if t.min_deposit < 1 {
        return Err(Error::BadMinDeposit);
    }
    if t.forfeit_bps < 1 || t.forfeit_bps > BPS {
        return Err(Error::BadForfeit);
    }
    let windows = t.commit_ledgers as u64 + t.reveal_ledgers as u64 + CLAIM_GRACE as u64;
    if t.commit_ledgers < 1
        || t.reveal_ledgers < 1
        || t.commit_ledgers > MAX_WINDOW
        || t.reveal_ledgers > MAX_WINDOW
        || windows > env.storage().max_ttl() as u64
    {
        return Err(Error::BadWindows);
    }
    if t.lot_token == t.pay_token {
        return Err(Error::SameToken);
    }
    let cheapest = cost(t.min_quantity, t.reserve, t.lot_unit).ok_or(Error::BadReserve)?;
    Ok(if t.min_deposit > cheapest { t.min_deposit } else { cheapest })
}

/// The units a revealed bidder won, read from the settled book.
fn filled_of(env: &Env, id: u64, bidder: &Address) -> i128 {
    for e in load_book(env, id).iter() {
        if &e.bidder == bidder {
            return e.filled;
        }
    }
    0
}

fn pay_refund(env: &Env, id: u64, bidder: &Address) -> Result<i128, Error> {
    let mut a = load_auction(env, id)?;
    if !a.settled {
        return Err(Error::NotSettled);
    }
    let mut b = load_bid(env, id, bidder)?;
    if b.refund_claimed {
        return Err(Error::Claimed);
    }
    let mut refund = b.deposit;
    if b.revealed {
        refund -= cost(filled_of(env, id, bidder), a.price, a.terms.lot_unit).unwrap();
    } else {
        refund -= forfeit_of(b.deposit, a.terms.forfeit_bps);
    }
    if refund > a.owed_pay {
        panic!("auction account short");
    }
    a.owed_pay -= refund;
    b.refund_claimed = true;
    let ttl = ttl_target(env, &a);
    save_bid(env, id, bidder, &b, ttl);
    save_auction(env, id, &a);
    push(env, &a.terms.pay_token, bidder, refund, ttl);
    Claimed { id, owner: bidder.clone(), lot: 0, pay: refund }.publish(env);
    Ok(refund)
}

fn pay_units(env: &Env, id: u64, bidder: &Address) -> Result<i128, Error> {
    let mut a = load_auction(env, id)?;
    if !a.settled {
        return Err(Error::NotSettled);
    }
    let mut b = load_bid(env, id, bidder)?;
    if b.units_claimed {
        return Err(Error::Claimed);
    }
    let units = if b.revealed { filled_of(env, id, bidder) } else { 0 };
    if units > a.owed_lot {
        panic!("auction account short");
    }
    a.owed_lot -= units;
    b.units_claimed = true;
    let ttl = ttl_target(env, &a);
    save_bid(env, id, bidder, &b, ttl);
    save_auction(env, id, &a);
    push(env, &a.terms.lot_token, bidder, units, ttl);
    Claimed { id, owner: bidder.clone(), lot: units, pay: 0 }.publish(env);
    Ok(units)
}

#[contractimpl]
impl Tenderbox {
    /// Opens an auction and moves `terms.supply` lot tokens from the seller
    /// into escrow. Commits are taken for `commit_ledgers` ledgers after this
    /// one, then reveals for `reveal_ledgers` ledgers.
    pub fn create(env: Env, seller: Address, terms: Terms) -> Result<u64, Error> {
        seller.require_auth();
        let floor = check_terms(&env, &terms)?;
        let id: u64 = env.storage().instance().get(&Key::Count).unwrap_or(0) + 1;
        env.storage().instance().set(&Key::Count, &id);

        let now = env.ledger().sequence();
        let a = Auction {
            seller: seller.clone(),
            deposit_floor: floor,
            commit_end: now + terms.commit_ledgers,
            reveal_end: now + terms.commit_ledgers + terms.reveal_ledgers,
            bid_count: 0,
            revealed_count: 0,
            sealed_forfeit: 0,
            settled: false,
            sold: 0,
            price: 0,
            proceeds: 0,
            seller_claimed: false,
            owed_pay: 0,
            owed_lot: terms.supply,
            terms: terms.clone(),
        };
        pull(&env, &terms.lot_token, &seller, terms.supply)?;
        add_i128(&env, &Key::Owed(terms.lot_token.clone()), terms.supply, ttl_target(&env, &a));
        save_auction(&env, id, &a);
        Created {
            id,
            seller,
            supply: terms.supply,
            reserve: terms.reserve,
            commit_end: a.commit_end,
            reveal_end: a.reveal_end,
        }
        .publish(&env);
        Ok(id)
    }

    /// Lets the listed addresses commit to an auction opened with
    /// `allowlist`. Seller only, before the commit window ends.
    pub fn approve(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {
        let a = load_auction(&env, id)?;
        a.seller.require_auth();
        if !a.terms.allowlist {
            return Err(Error::NoAllowlist);
        }
        if phase_of(&env, &a) != Phase::Commit {
            return Err(Error::NotCommitPhase);
        }
        let ttl = ttl_target(&env, &a);
        for b in bidders.iter() {
            let key = Key::Approved(id, b.clone());
            env.storage().persistent().set(&key, &true);
            keep(&env, &key, ttl);
            Approved { id, bidder: b }.publish(&env);
        }
        save_auction(&env, id, &a);
        Ok(())
    }

    /// Withdraws approvals, for example from an investor who failed a check.
    /// Seller only, during the commit window, and only for addresses that
    /// have not committed yet: a committed bid cannot be removed. If any
    /// listed address has committed, nothing changes and the call fails with
    /// `AlreadyBid`.
    pub fn revoke(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {
        let a = load_auction(&env, id)?;
        a.seller.require_auth();
        if !a.terms.allowlist {
            return Err(Error::NoAllowlist);
        }
        if phase_of(&env, &a) != Phase::Commit {
            return Err(Error::NotCommitPhase);
        }
        for b in bidders.iter() {
            if env.storage().persistent().has(&Key::Bid(id, b.clone())) {
                return Err(Error::AlreadyBid);
            }
        }
        for b in bidders.iter() {
            env.storage().persistent().remove(&Key::Approved(id, b.clone()));
            Revoked { id, bidder: b }.publish(&env);
        }
        Ok(())
    }

    /// Records a sealed bid and moves its deposit into escrow. The revealed
    /// bid's cost may not exceed the deposit, so a bidder who wants to hide
    /// the size of a bid deposits more than it.
    pub fn commit(
        env: Env,
        id: u64,
        bidder: Address,
        commitment: BytesN<32>,
        deposit: i128,
    ) -> Result<(), Error> {
        bidder.require_auth();
        let mut a = load_auction(&env, id)?;
        if phase_of(&env, &a) != Phase::Commit {
            return Err(Error::NotCommitPhase);
        }
        if bidder == a.seller {
            return Err(Error::SellerBid);
        }
        if a.terms.allowlist
            && !env
                .storage()
                .persistent()
                .has(&Key::Approved(id, bidder.clone()))
        {
            return Err(Error::NotApproved);
        }
        if env
            .storage()
            .persistent()
            .has(&Key::Bid(id, bidder.clone()))
        {
            return Err(Error::AlreadyBid);
        }
        if deposit < a.deposit_floor {
            return Err(Error::LowDeposit);
        }
        pull(&env, &a.terms.pay_token, &bidder, deposit)?;
        let ttl = ttl_target(&env, &a);
        add_i128(&env, &Key::Owed(a.terms.pay_token.clone()), deposit, ttl);
        let b = Bid {
            commitment,
            deposit,
            seq: a.bid_count,
            revealed: false,
            quantity: 0,
            price: 0,
            refund_claimed: false,
            units_claimed: false,
        };
        a.bid_count += 1;
        a.sealed_forfeit += forfeit_of(deposit, a.terms.forfeit_bps);
        a.owed_pay += deposit;
        save_bid(&env, id, &bidder, &b, ttl);
        save_auction(&env, id, &a);
        Committed {
            id,
            bidder,
            deposit,
        }
        .publish(&env);
        Ok(())
    }

    /// Discloses a sealed bid. A reveal that does not match the commitment,
    /// or whose cost exceeds the deposit, is refused and the bid stays
    /// sealed. A revealed bid below the reserve is recorded but cannot win.
    pub fn reveal(
        env: Env,
        id: u64,
        bidder: Address,
        quantity: i128,
        price: i128,
        salt: BytesN<32>,
    ) -> Result<(), Error> {
        bidder.require_auth();
        let mut a = load_auction(&env, id)?;
        if phase_of(&env, &a) != Phase::Reveal {
            return Err(Error::NotRevealPhase);
        }
        let mut b = load_bid(&env, id, &bidder)?;
        if b.revealed {
            return Err(Error::Revealed);
        }
        if quantity < a.terms.min_quantity || quantity > a.terms.supply {
            return Err(Error::BadQuantity);
        }
        if price < 1 {
            return Err(Error::BadPrice);
        }
        if commitment_of(&env, id, &bidder, quantity, price, &salt) != b.commitment {
            return Err(Error::HashMismatch);
        }
        match cost(quantity, price, a.terms.lot_unit) {
            Some(c) if c <= b.deposit => {}
            _ => return Err(Error::OverDeposit),
        }
        b.revealed = true;
        b.quantity = quantity;
        b.price = price;
        a.revealed_count += 1;
        a.sealed_forfeit -= forfeit_of(b.deposit, a.terms.forfeit_bps);
        let ttl = ttl_target(&env, &a);
        if price >= a.terms.reserve {
            let mut book = load_book(&env, id);
            insert(
                &mut book,
                Entry {
                    bidder: bidder.clone(),
                    seq: b.seq,
                    quantity,
                    price,
                    filled: 0,
                },
                a.terms.supply,
            );
            save_book(&env, id, &book, ttl);
        }
        save_bid(&env, id, &bidder, &b, ttl);
        save_auction(&env, id, &a);
        Revealed {
            id,
            bidder,
            quantity,
            price,
        }
        .publish(&env);
        Ok(())
    }

    /// Closes an auction after its reveal window. Anyone may call it. It
    /// reads and writes only the auction and its book. Forfeits of sealed
    /// bids are locked for good.
    pub fn settle(env: Env, id: u64) -> Result<(), Error> {
        let mut a = load_auction(&env, id)?;
        if a.settled {
            return Err(Error::Settled);
        }
        if phase_of(&env, &a) != Phase::Ended {
            return Err(Error::NotEnded);
        }
        let mut book = load_book(&env, id);
        let (sold, price) = clear(&mut book, a.terms.supply, a.terms.reserve);
        let mut proceeds: i128 = 0;
        for e in book.iter() {
            // Cannot overflow: filled <= quantity and price <= e.price, and
            // cost(quantity, e.price) was checked at reveal.
            proceeds += cost(e.filled, price, a.terms.lot_unit).unwrap();
        }
        a.settled = true;
        a.sold = sold;
        a.price = price;
        a.proceeds = proceeds;
        a.owed_pay -= a.sealed_forfeit;
        let pay = a.terms.pay_token.clone();
        let ttl = ttl_target(&env, &a);
        add_i128(&env, &Key::Owed(pay.clone()), -a.sealed_forfeit, ttl);
        add_i128(&env, &Key::Locked(pay), a.sealed_forfeit, ttl);
        if !book.is_empty() {
            save_book(&env, id, &book, ttl);
        }
        save_auction(&env, id, &a);
        Cleared {
            id,
            sold,
            price,
            proceeds,
            forfeited: a.sealed_forfeit,
        }
        .publish(&env);
        Ok(())
    }

    /// Pays a bidder's payment-token refund after settlement: its deposit,
    /// minus what it pays for the units it won, minus the forfeit if it never
    /// revealed. Works whether or not the bidder can hold the lot token.
    pub fn claim_refund(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {
        bidder.require_auth();
        pay_refund(&env, id, &bidder)
    }

    /// Pays a bidder the lot-token units it won after settlement. If the
    /// transfer fails, for example because the issuer has not authorized the
    /// bidder to hold the lot token, nothing changes and the bidder can claim
    /// again later.
    pub fn claim_units(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {
        bidder.require_auth();
        pay_units(&env, id, &bidder)
    }

    /// Does whichever of `claim_units` and `claim_refund` is still open and
    /// returns (lot paid, payment tokens paid). Fails with `Claimed` only if
    /// both were already done.
    pub fn claim(env: Env, id: u64, bidder: Address) -> Result<(i128, i128), Error> {
        bidder.require_auth();
        let a = load_auction(&env, id)?;
        if !a.settled {
            return Err(Error::NotSettled);
        }
        let b = load_bid(&env, id, &bidder)?;
        if b.units_claimed && b.refund_claimed {
            return Err(Error::Claimed);
        }
        let units = if b.units_claimed { 0 } else { pay_units(&env, id, &bidder)? };
        let refund = if b.refund_claimed { 0 } else { pay_refund(&env, id, &bidder)? };
        Ok((units, refund))
    }

    /// Pays the seller after settlement: the proceeds and any unsold units.
    /// Returns (lot paid, payment tokens paid).
    pub fn claim_seller(env: Env, id: u64) -> Result<(i128, i128), Error> {
        let mut a = load_auction(&env, id)?;
        a.seller.require_auth();
        if !a.settled {
            return Err(Error::NotSettled);
        }
        if a.seller_claimed {
            return Err(Error::Claimed);
        }
        let proceeds = a.proceeds;
        let unsold = a.terms.supply - a.sold;
        if proceeds > a.owed_pay || unsold > a.owed_lot {
            panic!("auction account short");
        }
        a.owed_pay -= proceeds;
        a.owed_lot -= unsold;
        a.seller_claimed = true;
        save_auction(&env, id, &a);
        let ttl = ttl_target(&env, &a);
        push(&env, &a.terms.lot_token, &a.seller, unsold, ttl);
        push(&env, &a.terms.pay_token, &a.seller, proceeds, ttl);
        Claimed {
            id,
            owner: a.seller.clone(),
            lot: unsold,
            pay: proceeds,
        }
        .publish(&env);
        Ok((unsold, proceeds))
    }

    pub fn auction(env: Env, id: u64) -> Result<Auction, Error> {
        load_auction(&env, id)
    }

    pub fn bid(env: Env, id: u64, bidder: Address) -> Result<Bid, Error> {
        load_auction(&env, id)?;
        load_bid(&env, id, &bidder)
    }

    /// The revealed bids that can still win or set the price, best first.
    pub fn book(env: Env, id: u64) -> Result<Vec<Entry>, Error> {
        load_auction(&env, id)?;
        Ok(load_book(&env, id))
    }

    pub fn phase(env: Env, id: u64) -> Result<Phase, Error> {
        let a = load_auction(&env, id)?;
        Ok(phase_of(&env, &a))
    }

    pub fn approved(env: Env, id: u64, bidder: Address) -> bool {
        env.storage().persistent().has(&Key::Approved(id, bidder))
    }

    /// Number of auctions created so far.
    pub fn count(env: Env) -> u64 {
        env.storage().instance().get(&Key::Count).unwrap_or(0)
    }

    /// Total the contract owes in `token` across all auctions.
    pub fn owed(env: Env, token: Address) -> i128 {
        get_i128(&env, &Key::Owed(token))
    }

    /// Forfeits locked in the contract in `token`.
    pub fn locked(env: Env, token: Address) -> i128 {
        get_i128(&env, &Key::Locked(token))
    }

    /// Computes a commitment. Calling this through an RPC shows your bid to
    /// that RPC; compute it locally instead (scripts/commitment.sh or the web
    /// page).
    pub fn commitment(
        env: Env,
        id: u64,
        bidder: Address,
        quantity: i128,
        price: i128,
        salt: BytesN<32>,
    ) -> BytesN<32> {
        commitment_of(&env, id, &bidder, quantity, price, &salt)
    }
}

#[cfg(test)]
mod test;
#[cfg(test)]
mod model_test;
#[cfg(test)]
mod auth_test;
