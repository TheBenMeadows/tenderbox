extern crate std;

use crate::{Error, Phase, Tenderbox, TenderboxClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env, String,
};

pub struct World<'a> {
    pub env: Env,
    pub tb: TenderboxClient<'a>,
    pub lot: Address,
    pub pay: Address,
}

impl<'a> World<'a> {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_sequence_number(100);
        let admin = Address::generate(&env);
        let lot = env.register_stellar_asset_contract_v2(admin.clone()).address();
        let pay = env.register_stellar_asset_contract_v2(admin).address();
        let id = env.register(Tenderbox, ());
        let tb = TenderboxClient::new(&env, &id);
        World { env, tb, lot, pay }
    }

    pub fn actor(&self, lot: i128, pay: i128) -> Address {
        let a = Address::generate(&self.env);
        if lot > 0 {
            StellarAssetClient::new(&self.env, &self.lot).mint(&a, &lot);
        }
        if pay > 0 {
            StellarAssetClient::new(&self.env, &self.pay).mint(&a, &pay);
        }
        a
    }

    pub fn bal(&self, token: &Address, who: &Address) -> i128 {
        TokenClient::new(&self.env, token).balance(who)
    }

    pub fn advance(&self, n: u32) {
        let s = self.env.ledger().sequence();
        self.env.ledger().set_sequence_number(s + n);
    }

    pub fn salt(&self, b: u8) -> BytesN<32> {
        BytesN::from_array(&self.env, &[b; 32])
    }

    pub fn bid(&self, id: u64, who: &Address, q: i128, p: i128, deposit: i128, salt: u8) {
        let c = self.tb.commitment(&id, who, &q, &p, &self.salt(salt));
        self.tb.commit(&id, who, &c, &deposit);
    }

    pub fn check_conservation(&self) {
        let me = self.tb.address.clone();
        assert_eq!(self.bal(&self.lot, &me), self.tb.owed(&self.lot));
        assert_eq!(self.bal(&self.pay, &me), self.tb.owed(&self.pay));
    }
}

#[test]
fn single_unit_is_second_price() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let c = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &10, &5, &5);
    w.bid(id, &a, 1, 70, 500, 1);
    w.bid(id, &b, 1, 40, 40, 2);
    w.bid(id, &c, 1, 25, 300, 3);
    w.advance(5);
    assert_eq!(w.tb.phase(&id), Phase::Commit);
    w.advance(1);
    assert_eq!(w.tb.phase(&id), Phase::Reveal);
    w.tb.reveal(&id, &a, &1, &70, &w.salt(1));
    w.tb.reveal(&id, &b, &1, &40, &w.salt(2));
    w.tb.reveal(&id, &c, &1, &25, &w.salt(3));
    w.advance(5);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (1, 40));
    assert_eq!(w.tb.credit(&seller, &w.pay), 40);
    assert_eq!(w.tb.credit(&a, &w.lot), 1);
    assert_eq!(w.tb.credit(&a, &w.pay), 460);
    assert_eq!(w.tb.credit(&b, &w.pay), 40);
    assert_eq!(w.tb.credit(&c, &w.pay), 300);
    w.check_conservation();
    for who in [&seller, &a, &b, &c] {
        w.tb.withdraw(who, &w.lot);
        w.tb.withdraw(who, &w.pay);
    }
    for who in [&seller, &a, &b, &c] {
        assert_eq!(w.tb.credit(who, &w.lot), 0);
        assert_eq!(w.tb.credit(who, &w.pay), 0);
        assert_eq!(w.tb.withdraw(who, &w.pay), 0);
    }
    assert_eq!(w.bal(&w.lot, &a), 1);
    assert_eq!(w.bal(&w.pay, &a), 960);
    assert_eq!(w.bal(&w.pay, &seller), 40);
    assert_eq!(w.tb.owed(&w.pay), 0);
    assert_eq!(w.tb.owed(&w.lot), 0);
    w.check_conservation();
}

#[test]
fn multi_unit_uniform_price_with_partial_fill() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 10_000);
    let b = w.actor(0, 10_000);
    let c = w.actor(0, 10_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &10, &5, &3, &3);
    w.bid(id, &a, 6, 30, 1_000, 1); // highest price, fully filled
    w.bid(id, &b, 6, 20, 1_000, 2); // marginal, gets 4 of 6
    w.bid(id, &c, 3, 10, 1_000, 3); // loses
    w.advance(4);
    w.tb.reveal(&id, &a, &6, &30, &w.salt(1));
    w.tb.reveal(&id, &b, &6, &20, &w.salt(2));
    w.tb.reveal(&id, &c, &3, &10, &w.salt(3));
    w.advance(3);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (10, 20));
    assert_eq!(w.tb.credit(&a, &w.lot), 6);
    assert_eq!(w.tb.credit(&a, &w.pay), 1_000 - 120);
    assert_eq!(w.tb.credit(&b, &w.lot), 4);
    assert_eq!(w.tb.credit(&b, &w.pay), 1_000 - 80);
    assert_eq!(w.tb.credit(&c, &w.pay), 1_000);
    assert_eq!(w.tb.credit(&seller, &w.pay), 200);
    assert_eq!(w.tb.credit(&seller, &w.lot), 0);
    w.check_conservation();
}

#[test]
fn exact_fill_prices_at_highest_losing_bid() {
    let w = World::new();
    let seller = w.actor(4, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let c = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &4, &0, &2, &2);
    w.bid(id, &a, 2, 50, 100, 1);
    w.bid(id, &b, 2, 40, 80, 2);
    w.bid(id, &c, 1, 30, 30, 3);
    w.advance(3);
    w.tb.reveal(&id, &a, &2, &50, &w.salt(1));
    w.tb.reveal(&id, &b, &2, &40, &w.salt(2));
    w.tb.reveal(&id, &c, &1, &30, &w.salt(3));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (4, 30));
    assert_eq!(w.tb.credit(&seller, &w.pay), 120);
    assert_eq!(w.tb.credit(&c, &w.pay), 30);
}

#[test]
fn undersubscribed_pays_reserve_and_returns_unsold() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &5, &7, &2, &2);
    w.bid(id, &a, 2, 9, 18, 1);
    w.bid(id, &b, 1, 6, 6, 2); // below reserve
    w.advance(3);
    w.tb.reveal(&id, &a, &2, &9, &w.salt(1));
    w.tb.reveal(&id, &b, &1, &6, &w.salt(2));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (2, 7));
    assert_eq!(w.tb.credit(&seller, &w.lot), 3);
    assert_eq!(w.tb.credit(&seller, &w.pay), 14);
    assert_eq!(w.tb.credit(&a, &w.pay), 4);
    assert_eq!(w.tb.credit(&b, &w.pay), 6);
    assert_eq!(w.tb.credit(&b, &w.lot), 0);
    w.check_conservation();
}

#[test]
fn unrevealed_bid_is_refunded_and_cannot_win() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &0, &2, &2);
    w.bid(id, &a, 1, 900, 900, 1);
    w.bid(id, &b, 1, 10, 10, 2);
    w.advance(3);
    w.tb.reveal(&id, &b, &1, &10, &w.salt(2));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (1, 0));
    assert_eq!(w.tb.credit(&b, &w.lot), 1);
    assert_eq!(w.tb.credit(&b, &w.pay), 10);
    assert_eq!(w.tb.credit(&a, &w.pay), 900);
    assert_eq!(w.tb.credit(&a, &w.lot), 0);
}

#[test]
fn tie_goes_to_earlier_bid() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &0, &2, &2);
    w.bid(id, &a, 1, 50, 50, 1);
    w.bid(id, &b, 1, 50, 50, 2);
    w.advance(3);
    w.tb.reveal(&id, &b, &1, &50, &w.salt(2));
    w.tb.reveal(&id, &a, &1, &50, &w.salt(1));
    w.advance(2);
    w.tb.settle(&id);
    assert_eq!(w.tb.credit(&a, &w.lot), 1);
    assert_eq!(w.tb.auction(&id).price, 50);
}

#[test]
fn refusals() {
    let w = World::new();
    let seller = w.actor(3, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let t = &w.tb;
    assert_eq!(t.try_create(&seller, &w.lot, &w.pay, &0, &0, &1, &1), Err(Ok(Error::BadSupply)));
    assert_eq!(t.try_create(&seller, &w.lot, &w.pay, &1, &-1, &1, &1), Err(Ok(Error::BadReserve)));
    assert_eq!(t.try_create(&seller, &w.lot, &w.pay, &1, &0, &0, &1), Err(Ok(Error::BadWindows)));
    assert_eq!(t.try_create(&seller, &w.lot, &w.pay, &1, &0, &1, &1_000_001), Err(Ok(Error::BadWindows)));
    assert_eq!(t.try_create(&seller, &w.lot, &w.lot, &1, &0, &1, &1), Err(Ok(Error::SameToken)));
    assert_eq!(t.try_auction(&1), Err(Ok(Error::NoAuction)));

    let id = t.create(&seller, &w.lot, &w.pay, &3, &0, &2, &2);
    let c = t.commitment(&id, &a, &2, &10, &w.salt(1));
    assert_eq!(t.try_commit(&id, &seller, &c, &10), Err(Ok(Error::SellerBid)));
    assert_eq!(t.try_commit(&id, &a, &c, &0), Err(Ok(Error::NoDeposit)));
    t.commit(&id, &a, &c, &15);
    assert_eq!(t.try_commit(&id, &a, &c, &15), Err(Ok(Error::AlreadyBid)));
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(1)), Err(Ok(Error::NotRevealPhase)));
    assert_eq!(t.try_settle(&id), Err(Ok(Error::NotEnded)));

    w.advance(3);
    assert_eq!(t.try_commit(&id, &b, &c, &10), Err(Ok(Error::NotCommitPhase)));
    assert_eq!(t.try_reveal(&id, &b, &2, &10, &w.salt(1)), Err(Ok(Error::NoBid)));
    assert_eq!(t.try_reveal(&id, &a, &4, &10, &w.salt(1)), Err(Ok(Error::BadQuantity)));
    assert_eq!(t.try_reveal(&id, &a, &2, &0, &w.salt(1)), Err(Ok(Error::BadPrice)));
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(9)), Err(Ok(Error::HashMismatch)));
    // Matches the commitment but 2 x 10 = 20 is more than the deposit of 15.
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(1)), Err(Ok(Error::OverDeposit)));
    assert_eq!(t.try_settle(&id), Err(Ok(Error::NotEnded)));
    w.advance(2);
    t.settle(&id);
    assert_eq!(t.try_settle(&id), Err(Ok(Error::Settled)));
    assert_eq!(t.phase(&id), Phase::Settled);
    // The sealed bid is refunded and the lot returns to the seller.
    assert_eq!(t.credit(&a, &w.pay), 15);
    assert_eq!(t.credit(&seller, &w.lot), 3);
    assert_eq!(t.withdraw(&b, &w.pay), 0);
}

#[test]
fn copied_commitment_cannot_be_revealed_by_another_bidder() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &0, &2, &2);
    let c = w.tb.commitment(&id, &a, &1, &10, &w.salt(1));
    w.tb.commit(&id, &a, &c, &10);
    w.tb.commit(&id, &b, &c, &10);
    w.advance(3);
    assert_eq!(w.tb.try_reveal(&id, &b, &1, &10, &w.salt(1)), Err(Ok(Error::HashMismatch)));
}

#[test]
fn too_many_bids() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &0, &2, &2);
    for i in 0..crate::MAX_BIDS {
        let who = w.actor(0, 10);
        w.bid(id, &who, 1, 1, 1, i as u8);
    }
    let late = w.actor(0, 10);
    let c = w.tb.commitment(&id, &late, &1, &1, &w.salt(0));
    assert_eq!(w.tb.try_commit(&id, &late, &c, &1), Err(Ok(Error::TooManyBids)));
}

/// The same vector is checked by scripts/commitment.sh, so the shell helper
/// and the contract agree on the preimage layout.
#[test]
fn commitment_matches_shell_helper() {
    let w = World::new();
    let who = Address::from_string(&String::from_str(
        &w.env,
        "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7",
    ));
    let salt = BytesN::from_array(&w.env, &[0xab; 32]);
    let c = w.tb.commitment(&7, &who, &3, &1_250_000, &salt);
    assert_eq!(c.to_array(), hex32(COMMITMENT_VECTOR));
}

pub const COMMITMENT_VECTOR: &str = "c220572aa00fe37521a2cee86d5f2347cf13995364d5c87f523fd146c3958fef";

fn hex32(s: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    out
}
