//! Tenderbox: sealed-bid uniform-price auctions for any Soroban token.
//!
//! A seller escrows `supply` units of a lot token and names a payment token.
//! During the commit window each bidder sends a deposit in the payment token
//! together with the SHA-256 commitment of a (quantity, price per unit, salt)
//! triple. During the reveal window bidders disclose the triple. After the
//! reveal window anyone can settle: units go to the highest prices first (the
//! earlier bid wins a tie), and every winner pays the same price per unit, the
//! highest price that lost a unit, or the reserve if no unit above the reserve
//! went unsold. With one unit this is the second-price (Vickrey) auction.
//!
//! The contract never pays anyone during settlement. Settlement turns the
//! escrow into credits, and each owner pulls its own credits with `withdraw`.
//! For each token, the contract's balance always equals `owed(token)`: the
//! deposits and lots still in escrow plus the credits not yet withdrawn.
#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Bytes,
    BytesN, Env, Vec,
};

/// Most bids one auction accepts, so that settlement fits in one transaction.
pub const MAX_BIDS: u32 = 32;
/// Longest commit or reveal window, in ledgers.
pub const MAX_WINDOW: u32 = 1_000_000;

const TTL_THRESHOLD: u32 = 120_960;
const TTL_EXTEND: u32 = 535_680;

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
    NoDeposit = 12,
    TooManyBids = 13,
    NoBid = 14,
    Revealed = 15,
    BadQuantity = 16,
    BadPrice = 17,
    HashMismatch = 18,
    OverDeposit = 19,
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

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Auction {
    pub seller: Address,
    pub lot_token: Address,
    pub pay_token: Address,
    pub supply: i128,
    pub reserve: i128,
    /// Last ledger that accepts a commit.
    pub commit_end: u32,
    /// Last ledger that accepts a reveal.
    pub reveal_end: u32,
    pub settled: bool,
    /// Units sold at settlement.
    pub sold: i128,
    /// Uniform price per unit paid by every winner.
    pub price: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bid {
    pub bidder: Address,
    pub commitment: BytesN<32>,
    pub deposit: i128,
    pub revealed: bool,
    /// Valid only when `revealed`.
    pub quantity: i128,
    /// Valid only when `revealed`.
    pub price: i128,
    /// Units won, set at settlement.
    pub filled: i128,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Count,
    Auction(u64),
    Bids(u64),
    /// Credit of (owner, token).
    Credit(Address, Address),
    /// Everything the contract owes in one token.
    Owed(Address),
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
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Withdrawn {
    #[topic]
    pub owner: Address,
    pub token: Address,
    pub amount: i128,
}

#[contract]
pub struct Tenderbox;

fn bump(env: &Env, key: &Key) {
    env.storage()
        .persistent()
        .extend_ttl(key, TTL_THRESHOLD, TTL_EXTEND);
}

fn load_auction(env: &Env, id: u64) -> Result<Auction, Error> {
    let key = Key::Auction(id);
    let a = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NoAuction)?;
    bump(env, &key);
    Ok(a)
}

fn save_auction(env: &Env, id: u64, a: &Auction) {
    let key = Key::Auction(id);
    env.storage().persistent().set(&key, a);
    bump(env, &key);
}

fn load_bids(env: &Env, id: u64) -> Vec<Bid> {
    let key = Key::Bids(id);
    match env.storage().persistent().get(&key) {
        Some(b) => {
            bump(env, &key);
            b
        }
        None => Vec::new(env),
    }
}

fn save_bids(env: &Env, id: u64, bids: &Vec<Bid>) {
    let key = Key::Bids(id);
    env.storage().persistent().set(&key, bids);
    bump(env, &key);
}

fn get_i128(env: &Env, key: &Key) -> i128 {
    env.storage().persistent().get(key).unwrap_or(0)
}

fn set_i128(env: &Env, key: &Key, v: i128) {
    if v == 0 {
        env.storage().persistent().remove(key);
    } else {
        env.storage().persistent().set(key, &v);
        bump(env, key);
    }
}

fn add_owed(env: &Env, token: &Address, delta: i128) {
    let key = Key::Owed(token.clone());
    set_i128(env, &key, get_i128(env, &key) + delta);
}

fn add_credit(env: &Env, owner: &Address, token: &Address, amount: i128) {
    if amount == 0 {
        return;
    }
    let key = Key::Credit(owner.clone(), token.clone());
    set_i128(env, &key, get_i128(env, &key) + amount);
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

/// Allocates `supply` units to the valid bids. Returns (sold, price) and sets
/// each bid's `filled`. Valid bids are revealed bids at or above the reserve.
fn clear(env: &Env, bids: &mut Vec<Bid>, supply: i128, reserve: i128) -> (i128, i128) {
    // Indices of valid bids, highest price first, earlier bid first on a tie.
    let mut order: Vec<u32> = Vec::new(env);
    for i in 0..bids.len() {
        let b = bids.get_unchecked(i);
        if !b.revealed || b.price < reserve {
            continue;
        }
        let mut pos = order.len();
        while pos > 0 && bids.get_unchecked(order.get_unchecked(pos - 1)).price < b.price {
            pos -= 1;
        }
        order.insert(pos, i);
    }
    let mut remaining = supply;
    let mut price = reserve;
    let mut priced = false;
    for i in order.iter() {
        let mut b = bids.get_unchecked(i);
        let take = if b.quantity < remaining { b.quantity } else { remaining };
        b.filled = take;
        remaining -= take;
        if take < b.quantity && !priced {
            price = b.price;
            priced = true;
        }
        bids.set(i, b);
    }
    (supply - remaining, price)
}

#[contractimpl]
impl Tenderbox {
    /// Opens an auction and moves `supply` lot tokens from the seller into
    /// escrow. Commits are taken for `commit_ledgers` ledgers after this one,
    /// then reveals for `reveal_ledgers` ledgers.
    pub fn create(
        env: Env,
        seller: Address,
        lot_token: Address,
        pay_token: Address,
        supply: i128,
        reserve: i128,
        commit_ledgers: u32,
        reveal_ledgers: u32,
    ) -> Result<u64, Error> {
        seller.require_auth();
        if supply < 1 {
            return Err(Error::BadSupply);
        }
        if reserve < 0 {
            return Err(Error::BadReserve);
        }
        if commit_ledgers < 1
            || reveal_ledgers < 1
            || commit_ledgers > MAX_WINDOW
            || reveal_ledgers > MAX_WINDOW
        {
            return Err(Error::BadWindows);
        }
        if lot_token == pay_token {
            return Err(Error::SameToken);
        }
        let id: u64 = env.storage().instance().get(&Key::Count).unwrap_or(0) + 1;
        env.storage().instance().set(&Key::Count, &id);
        env.storage()
            .instance()
            .extend_ttl(TTL_THRESHOLD, TTL_EXTEND);

        let now = env.ledger().sequence();
        let a = Auction {
            seller: seller.clone(),
            lot_token: lot_token.clone(),
            pay_token,
            supply,
            reserve,
            commit_end: now + commit_ledgers,
            reveal_end: now + commit_ledgers + reveal_ledgers,
            settled: false,
            sold: 0,
            price: 0,
        };
        token::Client::new(&env, &lot_token).transfer(
            &seller,
            &env.current_contract_address(),
            &supply,
        );
        add_owed(&env, &lot_token, supply);
        save_auction(&env, id, &a);
        Created {
            id,
            seller,
            supply,
            reserve,
            commit_end: a.commit_end,
            reveal_end: a.reveal_end,
        }
        .publish(&env);
        Ok(id)
    }

    /// Records a sealed bid and moves its deposit into escrow. The revealed
    /// quantity times price may not exceed the deposit, so a bidder who wants
    /// to hide the size of a bid deposits more than it.
    pub fn commit(
        env: Env,
        id: u64,
        bidder: Address,
        commitment: BytesN<32>,
        deposit: i128,
    ) -> Result<(), Error> {
        bidder.require_auth();
        let a = load_auction(&env, id)?;
        if phase_of(&env, &a) != Phase::Commit {
            return Err(Error::NotCommitPhase);
        }
        if bidder == a.seller {
            return Err(Error::SellerBid);
        }
        let mut bids = load_bids(&env, id);
        if bids.iter().any(|b| b.bidder == bidder) {
            return Err(Error::AlreadyBid);
        }
        if deposit < 1 {
            return Err(Error::NoDeposit);
        }
        if bids.len() >= MAX_BIDS {
            return Err(Error::TooManyBids);
        }
        token::Client::new(&env, &a.pay_token).transfer(
            &bidder,
            &env.current_contract_address(),
            &deposit,
        );
        add_owed(&env, &a.pay_token, deposit);
        bids.push_back(Bid {
            bidder: bidder.clone(),
            commitment,
            deposit,
            revealed: false,
            quantity: 0,
            price: 0,
            filled: 0,
        });
        save_bids(&env, id, &bids);
        Committed {
            id,
            bidder,
            deposit,
        }
        .publish(&env);
        Ok(())
    }

    /// Discloses a sealed bid. A reveal that does not match the commitment,
    /// or that would cost more than the deposit, is refused and the bid stays
    /// sealed; a sealed bid never wins and is refunded in full.
    pub fn reveal(
        env: Env,
        id: u64,
        bidder: Address,
        quantity: i128,
        price: i128,
        salt: BytesN<32>,
    ) -> Result<(), Error> {
        bidder.require_auth();
        let a = load_auction(&env, id)?;
        if phase_of(&env, &a) != Phase::Reveal {
            return Err(Error::NotRevealPhase);
        }
        let mut bids = load_bids(&env, id);
        let idx = bids
            .iter()
            .position(|b| b.bidder == bidder)
            .ok_or(Error::NoBid)? as u32;
        let mut b = bids.get_unchecked(idx);
        if b.revealed {
            return Err(Error::Revealed);
        }
        if quantity < 1 || quantity > a.supply {
            return Err(Error::BadQuantity);
        }
        if price < 1 {
            return Err(Error::BadPrice);
        }
        if commitment_of(&env, id, &bidder, quantity, price, &salt) != b.commitment {
            return Err(Error::HashMismatch);
        }
        match quantity.checked_mul(price) {
            Some(cost) if cost <= b.deposit => {}
            _ => return Err(Error::OverDeposit),
        }
        b.revealed = true;
        b.quantity = quantity;
        b.price = price;
        bids.set(idx, b);
        save_bids(&env, id, &bids);
        Revealed {
            id,
            bidder,
            quantity,
            price,
        }
        .publish(&env);
        Ok(())
    }

    /// Closes an auction after its reveal window. Anyone may call it. Every
    /// deposit and the escrowed lot become credits: the seller is credited
    /// the proceeds and any unsold units, each winner its units and the rest
    /// of its deposit, and every other bidder its whole deposit.
    pub fn settle(env: Env, id: u64) -> Result<(), Error> {
        let mut a = load_auction(&env, id)?;
        if a.settled {
            return Err(Error::Settled);
        }
        if phase_of(&env, &a) != Phase::Ended {
            return Err(Error::NotEnded);
        }
        let mut bids = load_bids(&env, id);
        let (sold, price) = clear(&env, &mut bids, a.supply, a.reserve);
        a.settled = true;
        a.sold = sold;
        a.price = price;

        add_credit(&env, &a.seller, &a.pay_token, sold * price);
        add_credit(&env, &a.seller, &a.lot_token, a.supply - sold);
        for b in bids.iter() {
            add_credit(&env, &b.bidder, &a.lot_token, b.filled);
            add_credit(&env, &b.bidder, &a.pay_token, b.deposit - b.filled * price);
        }
        save_bids(&env, id, &bids);
        save_auction(&env, id, &a);
        Cleared { id, sold, price }.publish(&env);
        Ok(())
    }

    /// Pays `owner` all of its credit in `token` and returns the amount.
    pub fn withdraw(env: Env, owner: Address, token: Address) -> i128 {
        owner.require_auth();
        let key = Key::Credit(owner.clone(), token.clone());
        let amount = get_i128(&env, &key);
        if amount == 0 {
            return 0;
        }
        set_i128(&env, &key, 0);
        add_owed(&env, &token, -amount);
        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &owner,
            &amount,
        );
        Withdrawn {
            owner,
            token,
            amount,
        }
        .publish(&env);
        amount
    }

    pub fn auction(env: Env, id: u64) -> Result<Auction, Error> {
        load_auction(&env, id)
    }

    pub fn bids(env: Env, id: u64) -> Result<Vec<Bid>, Error> {
        load_auction(&env, id)?;
        Ok(load_bids(&env, id))
    }

    pub fn phase(env: Env, id: u64) -> Result<Phase, Error> {
        let a = load_auction(&env, id)?;
        Ok(phase_of(&env, &a))
    }

    /// Number of auctions created so far.
    pub fn count(env: Env) -> u64 {
        env.storage().instance().get(&Key::Count).unwrap_or(0)
    }

    pub fn credit(env: Env, owner: Address, token: Address) -> i128 {
        get_i128(&env, &Key::Credit(owner, token))
    }

    /// Total the contract owes in `token`: escrow on open auctions plus
    /// unclaimed credits. Equals the contract's balance of `token`.
    pub fn owed(env: Env, token: Address) -> i128 {
        get_i128(&env, &Key::Owed(token))
    }

    /// Computes a commitment. Calling this through an RPC shows your bid to
    /// that RPC; compute it locally instead (see scripts/commitment.sh).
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
