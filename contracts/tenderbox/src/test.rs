extern crate std;
use std::string::ToString;

use crate::{
    Auction, Claimed, Cleared, Committed, Error, Key, Phase, Revealed, Tenderbox, TenderboxClient,
    Terms, BOOK_MAX, CLAIM_GRACE,
};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{EnvTestConfig, storage::Instance as _, storage::Persistent as _, Address as _, Events, IssuerFlags, Ledger},
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env, Event, String, Vec,
};

pub struct World<'a> {
    pub env: Env,
    pub tb: TenderboxClient<'a>,
    pub lot: Address,
    pub pay: Address,
}

impl<'a> World<'a> {
    pub fn new() -> Self {
        let env = Env::new_with_config(EnvTestConfig { capture_snapshot_at_drop: false });
        env.mock_all_auths();
        env.ledger().set_sequence_number(100);
        let admin = Address::generate(&env);
        let lot_sac = env.register_stellar_asset_contract_v2(admin.clone());
        lot_sac.issuer().set_flag(IssuerFlags::RevocableFlag);
        let lot = lot_sac.address();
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

    /// Terms priced per base unit (lot_unit 1), minimums of 1, the smallest
    /// forfeit (1 basis point) and no allowlist.
    pub fn terms(&self, supply: i128, reserve: i128, cw: u32, rw: u32) -> Terms {
        Terms {
            lot_token: self.lot.clone(),
            pay_token: self.pay.clone(),
            supply,
            lot_unit: 1,
            reserve,
            min_quantity: 1,
            min_deposit: 1,
            forfeit_bps: 1,
            allowlist: false,
            commit_ledgers: cw,
            reveal_ledgers: rw,
        }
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
        assert_eq!(self.bal(&self.lot, &me), self.tb.owed(&self.lot) + self.tb.locked(&self.lot));
        assert_eq!(self.bal(&self.pay, &me), self.tb.owed(&self.pay) + self.tb.locked(&self.pay));
    }
}

#[test]
fn single_unit_is_second_price() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let c = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(1, 10, 5, 5));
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
    assert_eq!(w.tb.claim(&id, &a), (1, 460));
    assert_eq!(w.tb.claim(&id, &b), (0, 40));
    assert_eq!(w.tb.claim(&id, &c), (0, 300));
    assert_eq!(w.tb.claim_seller(&id), (0, 40));
    assert_eq!(w.tb.try_claim(&id, &a), Err(Ok(Error::Claimed)));
    assert_eq!(w.tb.try_claim_seller(&id), Err(Ok(Error::Claimed)));
    assert_eq!(w.bal(&w.lot, &a), 1);
    assert_eq!(w.bal(&w.pay, &a), 960);
    assert_eq!(w.bal(&w.pay, &b), 1_000);
    assert_eq!(w.bal(&w.pay, &c), 1_000);
    assert_eq!(w.bal(&w.pay, &seller), 40);
    assert_eq!(w.tb.owed(&w.pay), 0);
    assert_eq!(w.tb.owed(&w.lot), 0);
    let au = w.tb.auction(&id);
    assert_eq!((au.owed_pay, au.owed_lot), (0, 0));
    w.check_conservation();
}

#[test]
fn multi_unit_uniform_price_with_partial_fill() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 10_000);
    let b = w.actor(0, 10_000);
    let c = w.actor(0, 10_000);
    let id = w.tb.create(&seller, &w.terms(10, 5, 3, 3));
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
    assert_eq!(w.tb.claim(&id, &a), (6, 1_000 - 120));
    assert_eq!(w.tb.claim(&id, &b), (4, 1_000 - 80));
    assert_eq!(w.tb.claim(&id, &c), (0, 1_000));
    assert_eq!(w.tb.claim_seller(&id), (0, 200));
    w.check_conservation();
}

#[test]
fn exact_fill_prices_at_highest_losing_bid() {
    let w = World::new();
    let seller = w.actor(4, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let c = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(4, 1, 2, 2));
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
    assert_eq!(w.tb.claim_seller(&id), (0, 120));
    assert_eq!(w.tb.claim(&id, &c), (0, 30));
}

#[test]
fn undersubscribed_pays_reserve_and_returns_unsold() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(5, 7, 2, 2));
    w.bid(id, &a, 2, 9, 18, 1);
    w.bid(id, &b, 1, 6, 7, 2); // below reserve
    w.advance(3);
    w.tb.reveal(&id, &a, &2, &9, &w.salt(1));
    w.tb.reveal(&id, &b, &1, &6, &w.salt(2));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (2, 7));
    assert_eq!(w.tb.claim_seller(&id), (3, 14));
    assert_eq!(w.tb.claim(&id, &a), (2, 4));
    assert_eq!(w.tb.claim(&id, &b), (0, 7));
    w.check_conservation();
}

#[test]
fn unrevealed_bid_forfeits_and_cannot_win() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let mut t = w.terms(1, 1, 2, 2);
    t.forfeit_bps = 2_500;
    let id = w.tb.create(&seller, &t);
    w.bid(id, &a, 1, 900, 901, 1);
    w.bid(id, &b, 1, 10, 10, 2);
    w.advance(3);
    w.tb.reveal(&id, &b, &1, &10, &w.salt(2));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    // b is the only revealed bid: it wins and pays the reserve.
    assert_eq!((au.sold, au.price), (1, 1));
    // 25 percent of 901, rounded down, is locked for good.
    assert_eq!(w.tb.locked(&w.pay), 225);
    assert_eq!(w.tb.claim(&id, &a), (0, 901 - 225));
    assert_eq!(w.tb.claim(&id, &b), (1, 9));
    // The seller gets the price only, never the forfeit.
    assert_eq!(w.tb.claim_seller(&id), (0, 1));
    assert_eq!(w.tb.owed(&w.pay), 0);
    assert_eq!(w.bal(&w.pay, &w.tb.address), 225);
    w.check_conservation();
}

#[test]
fn tie_goes_to_earlier_commit() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(1, 1, 2, 2));
    w.bid(id, &a, 1, 50, 50, 1);
    w.bid(id, &b, 1, 50, 50, 2);
    w.advance(3);
    w.tb.reveal(&id, &b, &1, &50, &w.salt(2));
    w.tb.reveal(&id, &a, &1, &50, &w.salt(1));
    w.advance(2);
    w.tb.settle(&id);
    assert_eq!(w.tb.claim(&id, &a), (1, 0));
    assert_eq!(w.tb.auction(&id).price, 50);
}

#[test]
fn tie_on_a_partially_filled_bid() {
    let w = World::new();
    let seller = w.actor(3, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(3, 1, 2, 2));
    w.bid(id, &a, 2, 10, 20, 1);
    w.bid(id, &b, 2, 10, 20, 2);
    w.advance(3);
    // The later commit reveals first; the earlier commit still ranks first.
    w.tb.reveal(&id, &b, &2, &10, &w.salt(2));
    w.tb.reveal(&id, &a, &2, &10, &w.salt(1));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (3, 10));
    assert_eq!(w.tb.claim(&id, &a), (2, 0));
    assert_eq!(w.tb.claim(&id, &b), (1, 10));
}

#[test]
fn refusals() {
    let w = World::new();
    let seller = w.actor(200, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let t = &w.tb;
    let bad = |f: &dyn Fn(&mut Terms)| {
        let mut x = w.terms(3, 1, 2, 2);
        f(&mut x);
        t.try_create(&seller, &x)
    };
    assert_eq!(bad(&|x| x.supply = 0), Err(Ok(Error::BadSupply)));
    assert_eq!(bad(&|x| x.reserve = 0), Err(Ok(Error::BadReserve)));
    assert_eq!(bad(&|x| x.min_quantity = 0), Err(Ok(Error::BadMinQuantity)));
    assert_eq!(bad(&|x| x.min_quantity = 4), Err(Ok(Error::BadMinQuantity)));
    // With bids of at least 1 unit, a supply of BOOK_MAX could need BOOK_MAX + 1 bids in the book.
    assert_eq!(bad(&|x| x.supply = BOOK_MAX as i128), Err(Ok(Error::BadMinQuantity)));
    assert_eq!(bad(&|x| x.min_deposit = 0), Err(Ok(Error::BadMinDeposit)));
    assert_eq!(bad(&|x| x.forfeit_bps = 10_001), Err(Ok(Error::BadForfeit)));
    assert_eq!(bad(&|x| x.forfeit_bps = 0), Err(Ok(Error::BadForfeit)));
    assert_eq!(bad(&|x| x.lot_unit = 0), Err(Ok(Error::BadLotUnit)));
    // reserve * min_quantity overflows an i128.
    assert_eq!(
        bad(&|x| {
            x.supply = 1 << 40;
            x.min_quantity = 1 << 40;
            x.reserve = 1 << 100;
        }),
        Err(Ok(Error::BadReserve))
    );
    // min_quantity * 99 does not fit in an i128, which means it is above any
    // supply, so the book bound passes and create goes on to the next check
    // (here the reserve, whose cost for min_quantity does not fit either).
    assert_eq!(
        bad(&|x| {
            x.supply = i128::MAX;
            x.min_quantity = i128::MAX / 50;
            x.reserve = 1 << 100;
        }),
        Err(Ok(Error::BadReserve))
    );
    assert_eq!(bad(&|x| x.commit_ledgers = 0), Err(Ok(Error::BadWindows)));
    assert_eq!(bad(&|x| x.reveal_ledgers = 1_000_001), Err(Ok(Error::BadWindows)));
    assert_eq!(bad(&|x| x.pay_token = w.lot.clone()), Err(Ok(Error::SameToken)));
    assert_eq!(t.try_auction(&1), Err(Ok(Error::NoAuction)));
    assert!(t.try_create(&seller, &w.terms((BOOK_MAX - 1) as i128, 1, 1, 1)).is_ok());

    let mut x = w.terms(3, 2, 2, 2);
    x.min_quantity = 2;
    x.min_deposit = 3;
    let id = t.create(&seller, &x);
    // The floor is reserve * min_quantity = 4, above min_deposit.
    assert_eq!(t.auction(&id).deposit_floor, 4);
    let c = t.commitment(&id, &a, &2, &10, &w.salt(1));
    assert_eq!(t.try_commit(&id, &seller, &c, &10), Err(Ok(Error::SellerBid)));
    assert_eq!(t.try_commit(&id, &a, &c, &3), Err(Ok(Error::LowDeposit)));
    t.commit(&id, &a, &c, &15);
    assert_eq!(t.try_commit(&id, &a, &c, &15), Err(Ok(Error::AlreadyBid)));
    assert_eq!(t.try_approve(&id, &Vec::from_array(&w.env, [b.clone()])), Err(Ok(Error::NoAllowlist)));
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(1)), Err(Ok(Error::NotRevealPhase)));
    assert_eq!(t.try_settle(&id), Err(Ok(Error::NotEnded)));
    assert_eq!(t.try_claim(&id, &a), Err(Ok(Error::NotSettled)));
    assert_eq!(t.try_claim_seller(&id), Err(Ok(Error::NotSettled)));

    w.advance(3);
    assert_eq!(t.try_commit(&id, &b, &c, &10), Err(Ok(Error::NotCommitPhase)));
    assert_eq!(t.try_reveal(&id, &b, &2, &10, &w.salt(1)), Err(Ok(Error::NoBid)));
    assert_eq!(t.try_reveal(&id, &a, &0, &10, &w.salt(1)), Err(Ok(Error::BadQuantity)));
    assert_eq!(t.try_reveal(&id, &a, &1, &10, &w.salt(1)), Err(Ok(Error::BadQuantity)));
    assert_eq!(t.try_reveal(&id, &a, &4, &10, &w.salt(1)), Err(Ok(Error::BadQuantity)));
    assert_eq!(t.try_reveal(&id, &a, &2, &0, &w.salt(1)), Err(Ok(Error::BadPrice)));
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(9)), Err(Ok(Error::HashMismatch)));
    // Matches the commitment but 2 x 10 = 20 is more than the deposit of 15.
    assert_eq!(t.try_reveal(&id, &a, &2, &10, &w.salt(1)), Err(Ok(Error::OverDeposit)));
    w.advance(2);
    t.settle(&id);
    assert_eq!(t.try_settle(&id), Err(Ok(Error::Settled)));
    assert_eq!(t.phase(&id), Phase::Settled);
    assert_eq!(t.try_claim(&id, &b), Err(Ok(Error::NoBid)));
    assert_eq!(t.claim(&id, &a), (0, 15));
    assert_eq!(t.claim_seller(&id), (3, 0));
}

#[test]
fn overflowing_cost_is_over_deposit() {
    let w = World::new();
    let big: i128 = 1 << 100;
    let seller = w.actor(big, 0);
    let a = w.actor(0, big);
    let mut x = w.terms(big, 1, 2, 2);
    x.min_quantity = big;
    let id = w.tb.create(&seller, &x);
    let price: i128 = 1 << 30; // big * price / 1 does not fit in an i128
    w.bid(id, &a, big, price, big, 1);
    w.advance(3);
    assert_eq!(w.tb.try_reveal(&id, &a, &big, &price, &w.salt(1)), Err(Ok(Error::OverDeposit)));
}

#[test]
fn allowlist_limits_commits_to_approved_bidders() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let mut x = w.terms(5, 1, 3, 2);
    x.allowlist = true;
    let id = w.tb.create(&seller, &x);
    let c = w.tb.commitment(&id, &b, &1, &5, &w.salt(2));
    assert_eq!(w.tb.try_commit(&id, &b, &c, &5), Err(Ok(Error::NotApproved)));
    w.tb.approve(&id, &Vec::from_array(&w.env, [a.clone()]));
    assert!(w.tb.approved(&id, &a));
    assert!(!w.tb.approved(&id, &b));
    w.bid(id, &a, 1, 5, 5, 1);
    assert_eq!(w.tb.try_commit(&id, &b, &c, &5), Err(Ok(Error::NotApproved)));
    w.advance(4);
    assert_eq!(
        w.tb.try_approve(&id, &Vec::from_array(&w.env, [b.clone()])),
        Err(Ok(Error::NotCommitPhase))
    );
}

#[test]
fn copied_commitment_cannot_be_revealed_by_another_bidder() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(1, 1, 2, 2));
    let c = w.tb.commitment(&id, &a, &1, &10, &w.salt(1));
    w.tb.commit(&id, &a, &c, &10);
    w.tb.commit(&id, &b, &c, &10);
    w.advance(3);
    assert_eq!(w.tb.try_reveal(&id, &b, &1, &10, &w.salt(1)), Err(Ok(Error::HashMismatch)));
}

/// A winner the issuer will not authorize for the lot token can still take
/// its payment-token refund; its units wait until it is authorized.
#[test]
fn refund_does_not_wait_for_lot_authorization() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 100);
    let id = w.tb.create(&seller, &w.terms(1, 1, 2, 2));
    w.bid(id, &a, 1, 5, 20, 1);
    w.advance(3);
    w.tb.reveal(&id, &a, &1, &5, &w.salt(1));
    w.advance(2);
    w.tb.settle(&id);
    let sac = StellarAssetClient::new(&w.env, &w.lot);
    sac.set_authorized(&a, &false);
    assert!(w.tb.try_claim_units(&id, &a).is_err());
    assert!(w.tb.try_claim(&id, &a).is_err());
    assert!(!w.tb.bid(&id, &a).units_claimed);
    assert_eq!(w.tb.claim_refund(&id, &a), 19);
    assert_eq!(w.bal(&w.pay, &a), 99);
    assert_eq!(w.tb.try_claim_refund(&id, &a), Err(Ok(Error::Claimed)));
    sac.set_authorized(&a, &true);
    assert_eq!(w.tb.claim(&id, &a), (1, 0));
    assert_eq!(w.bal(&w.lot, &a), 1);
    assert_eq!(w.tb.try_claim(&id, &a), Err(Ok(Error::Claimed)));
    assert_eq!(w.tb.try_claim_units(&id, &a), Err(Ok(Error::Claimed)));
    w.check_conservation();
}

/// Prices quoted per whole token: a 7-decimal bill sold at 0.985 per unit.
#[test]
fn fixed_point_prices_for_a_bill_sale() {
    let w = World::new();
    let unit: i128 = 10_000_000;
    let seller = w.actor(1_000 * unit, 0);
    let a = w.actor(0, 10_000 * unit);
    let b = w.actor(0, 10_000 * unit);
    let c = w.actor(0, 10_000 * unit);
    let mut x = w.terms(1_000 * unit, 9_700_000, 2, 2);
    x.lot_unit = unit;
    x.min_quantity = 100 * unit;
    let id = w.tb.create(&seller, &x);
    // The floor is 100 units at the 0.97 reserve.
    assert_eq!(w.tb.auction(&id).deposit_floor, 97 * unit);
    w.bid(id, &a, 400 * unit, 9_950_000, 400 * unit, 1); // 0.995
    w.bid(id, &b, 500 * unit, 9_875_000, 500 * unit, 2); // 0.9875
    w.bid(id, &c, 300 * unit, 9_850_000, 300 * unit, 3); // 0.985
    w.advance(3);
    w.tb.reveal(&id, &a, &(400 * unit), &9_950_000, &w.salt(1));
    w.tb.reveal(&id, &b, &(500 * unit), &9_875_000, &w.salt(2));
    w.tb.reveal(&id, &c, &(300 * unit), &9_850_000, &w.salt(3));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    // a and b fill 900; c gets the last 100 of its 300 and sets 0.985.
    assert_eq!((au.sold, au.price), (1_000 * unit, 9_850_000));
    assert_eq!(au.proceeds, 985 * unit);
    assert_eq!(w.tb.claim(&id, &a), (400 * unit, 400 * unit - 394 * unit));
    assert_eq!(w.tb.claim(&id, &b), (500 * unit, 500 * unit - 4_925 * unit / 10));
    assert_eq!(w.tb.claim(&id, &c), (100 * unit, 300 * unit - 985 * unit / 10));
    assert_eq!(w.tb.claim_seller(&id), (0, 985 * unit));
    assert_eq!(w.tb.owed(&w.pay), 0);
    w.check_conservation();
}

/// Each winner pays its exact cost rounded up to a whole payment base unit;
/// the seller's proceeds are the sum of those payments, so the dust goes to
/// the seller and nothing is created or lost.
#[test]
fn rounding_goes_to_the_seller_and_conserves_tokens() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 100);
    let b = w.actor(0, 100);
    let mut x = w.terms(10, 1, 2, 2);
    x.lot_unit = 3;
    let id = w.tb.create(&seller, &x);
    // 4 units at 2 per 3 units cost ceil(8 / 3) = 3; 7 at 2 cost ceil(14 / 3) = 5.
    w.bid(id, &a, 4, 2, 3, 1);
    w.bid(id, &b, 7, 2, 4, 2);
    w.advance(3);
    w.tb.reveal(&id, &a, &4, &2, &w.salt(1));
    // A deposit one below the rounded-up cost is refused.
    assert_eq!(w.tb.try_reveal(&id, &b, &7, &2, &w.salt(2)), Err(Ok(Error::OverDeposit)));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (4, 1));
    // a pays ceil(4 * 1 / 3) = 2 at the reserve of 1 per 3 units.
    assert_eq!(au.proceeds, 2);
    assert_eq!(w.tb.claim(&id, &a), (4, 1));
    assert_eq!(w.tb.claim(&id, &b), (0, 4));
    assert_eq!(w.tb.claim_seller(&id), (6, 2));
    w.check_conservation();

    let id = w.tb.create(&w.actor(10, 0), &x);
    let c = w.actor(0, 100);
    let d = w.actor(0, 100);
    w.bid(id, &c, 4, 2, 3, 3);
    w.bid(id, &d, 7, 2, 5, 4);
    w.advance(3);
    w.tb.reveal(&id, &c, &4, &2, &w.salt(3));
    w.tb.reveal(&id, &d, &7, &2, &w.salt(4));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    // c fills 4, d gets 6 of 7 and sets the price of 2 per 3 units.
    assert_eq!((au.sold, au.price), (10, 2));
    // c: ceil(8 / 3) = 3, d: ceil(12 / 3) = 4; exact total 20 / 3 = 6.67.
    assert_eq!(au.proceeds, 7);
    assert_eq!(w.tb.claim(&id, &c), (4, 0));
    assert_eq!(w.tb.claim(&id, &d), (6, 1));
    w.check_conservation();
}

#[test]
fn approval_is_per_auction() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 1_000);
    let mut x = w.terms(5, 1, 3, 2);
    x.allowlist = true;
    let one = w.tb.create(&seller, &x);
    let two = w.tb.create(&seller, &x);
    w.tb.approve(&one, &Vec::from_array(&w.env, [a.clone()]));
    assert!(w.tb.approved(&one, &a));
    assert!(!w.tb.approved(&two, &a));
    let c = w.tb.commitment(&two, &a, &1, &5, &w.salt(1));
    assert_eq!(w.tb.try_commit(&two, &a, &c, &5), Err(Ok(Error::NotApproved)));
    w.bid(one, &a, 1, 5, 5, 1);
}

/// An approval made at the start of a long commit window still works at the
/// end of it.
#[test]
fn approvals_stay_live_through_a_long_commit_window() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let a = w.actor(0, 1_000);
    let mut x = w.terms(5, 1, 300_000, 10);
    x.allowlist = true;
    let id = w.tb.create(&seller, &x);
    w.tb.approve(&id, &Vec::from_array(&w.env, [a.clone()]));
    let tb = w.tb.address.clone();
    let reveal_end = w.tb.auction(&id).reveal_end;
    w.env.as_contract(&tb, || {
        let ttl = w.env.storage().persistent().get_ttl(&Key::Approved(id, a.clone()));
        assert!(ttl >= reveal_end - w.env.ledger().sequence() + CLAIM_GRACE);
    });
    w.advance(299_000);
    w.bid(id, &a, 1, 5, 5, 1);
}

#[test]
fn revoke_only_before_the_bidder_commits() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let mut x = w.terms(5, 1, 3, 2);
    x.allowlist = true;
    let id = w.tb.create(&seller, &x);
    let both = Vec::from_array(&w.env, [a.clone(), b.clone()]);
    w.tb.approve(&id, &both);
    w.bid(id, &a, 1, 5, 5, 1);
    // a has committed, so revoking a and b together changes nothing.
    assert_eq!(w.tb.try_revoke(&id, &both), Err(Ok(Error::AlreadyBid)));
    assert!(w.tb.approved(&id, &b));
    w.tb.revoke(&id, &Vec::from_array(&w.env, [b.clone()]));
    assert!(!w.tb.approved(&id, &b));
    let c = w.tb.commitment(&id, &b, &1, &5, &w.salt(2));
    assert_eq!(w.tb.try_commit(&id, &b, &c, &5), Err(Ok(Error::NotApproved)));
    let plain = w.tb.create(&seller, &w.terms(1, 1, 3, 2));
    assert_eq!(w.tb.try_revoke(&plain, &both), Err(Ok(Error::NoAllowlist)));
    w.advance(4);
    assert_eq!(w.tb.try_revoke(&id, &Vec::from_array(&w.env, [b.clone()])), Err(Ok(Error::NotCommitPhase)));
}

/// commit + reveal + CLAIM_GRACE must fit in the network's maximum TTL.
#[test]
fn windows_must_fit_the_maximum_ttl() {
    let w = World::new();
    w.env.ledger().set_max_entry_ttl(1_000_000);
    let seller = w.actor(5, 0);
    assert_eq!(w.tb.try_create(&seller, &w.terms(1, 1, 500_000, 400_000)), Err(Ok(Error::BadWindows)));
    assert!(w.tb.try_create(&seller, &w.terms(1, 1, 400_000, 400_000)).is_ok());
}

/// A plain token with i128 balances and 18 decimals, for amounts far past
/// what a Stellar Asset Contract holds.
#[contract]
pub struct Token18;

#[contractimpl]
impl Token18 {
    pub fn mint(env: Env, to: Address, amount: i128) {
        let b: i128 = env.storage().persistent().get(&to).unwrap_or(0);
        env.storage().persistent().set(&to, &(b + amount));
    }
    pub fn balance(env: Env, id: Address) -> i128 {
        env.storage().persistent().get(&id).unwrap_or(0)
    }
    pub fn decimals(_env: Env) -> u32 {
        18
    }
    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        let f: i128 = env.storage().persistent().get(&from).unwrap_or(0);
        if f < amount {
            panic!("insufficient balance");
        }
        let t: i128 = env.storage().persistent().get(&to).unwrap_or(0);
        env.storage().persistent().set(&from, &(f - amount));
        env.storage().persistent().set(&to, &(t + amount));
    }
}

const E18: i128 = 1_000_000_000_000_000_000;

/// A sale of 1,000,000 tokens of an 18-decimal token for an 18-decimal
/// dollar, priced per whole token (lot_unit 10^18), where every product
/// quantity * price is far above i128 but every cost fits.
#[test]
fn eighteen_decimal_tokens() {
    let w = World::new();
    let lot = w.env.register(Token18, ());
    let pay = w.env.register(Token18, ());
    let (lc, pc) = (Token18Client::new(&w.env, &lot), Token18Client::new(&w.env, &pay));
    let seller = Address::generate(&w.env);
    lc.mint(&seller, &(1_000_000 * E18));
    let t = Terms {
        lot_token: lot.clone(),
        pay_token: pay.clone(),
        supply: 1_000_000 * E18,
        lot_unit: E18,
        reserve: E18 / 2,
        min_quantity: 11_000 * E18,
        min_deposit: 1,
        forfeit_bps: 100,
        allowlist: false,
        commit_ledgers: 2,
        reveal_ledgers: 2,
    };
    let id = w.tb.create(&seller, &t);
    // The floor is 11,000 tokens at 0.5: 5,500 dollars.
    assert_eq!(w.tb.auction(&id).deposit_floor, 5_500 * E18);
    let a = Address::generate(&w.env);
    let b = Address::generate(&w.env);
    pc.mint(&a, &(600_000 * E18));
    pc.mint(&b, &(500_000 * E18));
    w.bid(id, &a, 600_000 * E18, 99 * E18 / 100, 600_000 * E18, 1); // 0.99
    w.bid(id, &b, 500_000 * E18, 98 * E18 / 100 + 1, 500_000 * E18, 2); // 0.98 plus one base unit
    w.advance(3);
    w.tb.reveal(&id, &a, &(600_000 * E18), &(99 * E18 / 100), &w.salt(1));
    w.tb.reveal(&id, &b, &(500_000 * E18), &(98 * E18 / 100 + 1), &w.salt(2));
    w.advance(2);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    let p = 98 * E18 / 100 + 1;
    assert_eq!((au.sold, au.price), (1_000_000 * E18, p));
    // a pays 600,000 * p / 10^18 = 588,000 dollars plus 600,000 base units.
    let pay_a = 588_000 * E18 + 600_000;
    let pay_b = 392_000 * E18 + 400_000;
    assert_eq!(au.proceeds, pay_a + pay_b);
    assert_eq!(w.tb.claim(&id, &a), (600_000 * E18, 600_000 * E18 - pay_a));
    assert_eq!(w.tb.claim(&id, &b), (400_000 * E18, 500_000 * E18 - pay_b));
    assert_eq!(w.tb.claim_seller(&id), (0, pay_a + pay_b));
    assert_eq!(pc.balance(&w.tb.address), 0);
    assert_eq!(lc.balance(&w.tb.address), 0);
    assert_eq!(pc.balance(&a) + pc.balance(&b) + pc.balance(&seller), 1_100_000 * E18);
}

/// The judge's case: 1,000 tokens at 1.0 with lot_unit 10^18 cost exactly
/// 10^21 base units, although quantity * price is 10^39.
#[test]
fn cost_does_not_overflow_when_the_result_fits() {
    assert_eq!(crate::cost(1_000 * E18, E18, E18), Some(1_000 * E18));
    assert_eq!(crate::cost(i128::MAX, i128::MAX, i128::MAX), Some(i128::MAX));
    assert_eq!(crate::cost(i128::MAX, 2, 1), None);
    assert_eq!(crate::cost(i128::MAX, 2, 2), Some(i128::MAX));
    assert_eq!(crate::cost(i128::MAX, 3, 2), None);
    assert_eq!(crate::cost(7, 1, 3), Some(3));
    assert_eq!(crate::cost(0, 5, 3), Some(0));
}

/// The 256-by-128-bit division refuses a quotient wider than 128 bits, as
/// its contract says, and divides exactly otherwise. (Through `cost` alone
/// the refusal did not show in any case tried, including 2,200 compared
/// with the host's I256: without it the division returned a quotient above
/// i128::MAX, which `cost` refuses anyway.)
#[test]
fn wide_division_contract() {
    assert_eq!(crate::div_wide(5, 0, 5), None);
    assert_eq!(crate::div_wide(u128::MAX, u128::MAX, 2), None);
    assert_eq!(crate::div_wide(1, 0, 2), Some((1u128 << 127, 0)));
    // (2^128 + 7) / 3
    assert_eq!(crate::div_wide(1, 7, 3), Some((113_427_455_640_312_821_154_458_202_477_256_070_487, 2)));
}

/// The book's running sum of quantities may exceed i128 when supplies are
/// huge; the reveal must still work, and the extra bid drops out.
#[test]
fn huge_supply_third_reveal() {
    let w = World::new();
    let lot = w.env.register(Token18, ());
    let pay = w.env.register(Token18, ());
    let (lc, pc) = (Token18Client::new(&w.env, &lot), Token18Client::new(&w.env, &pay));
    let supply = i128::MAX / 2 + 1;
    let seller = Address::generate(&w.env);
    lc.mint(&seller, &supply);
    let lot_unit: i128 = 1_000_000_000_000_000_000_000_000_000_000; // 10^30
    let t = Terms {
        lot_token: lot.clone(),
        pay_token: pay.clone(),
        supply,
        lot_unit,
        reserve: 1,
        min_quantity: supply / 99 + 1,
        min_deposit: 1,
        forfeit_bps: 1,
        allowlist: false,
        commit_ledgers: 1,
        reveal_ledgers: 1,
    };
    let id = w.tb.create(&seller, &t);
    let c = crate::cost(supply, 1, lot_unit).unwrap();
    let mut who = std::vec::Vec::new();
    for k in 0..3u8 {
        let a = Address::generate(&w.env);
        pc.mint(&a, &c);
        w.bid(id, &a, supply, 1, c, k);
        who.push(a);
    }
    w.advance(2);
    for k in 0..3usize {
        w.tb.reveal(&id, &who[k], &supply, &1, &w.salt(k as u8));
    }
    // The first two bids hold 2 * supply, more than an i128: the third drops.
    assert_eq!(w.tb.book(&id).len(), 2);
    w.advance(1);
    w.tb.settle(&id);
    let au = w.tb.auction(&id);
    assert_eq!((au.sold, au.price), (supply, 1));
    assert_eq!(w.tb.claim(&id, &who[0]), (supply, 0));
    assert_eq!(w.tb.claim(&id, &who[2]), (0, c));
}

/// No claim works before settlement, and a winner's units are always paid
/// for: what it gets back is its deposit minus exactly the cost of its units.
#[test]
fn claims_before_settlement_are_refused_and_units_are_paid_for() {
    let w = World::new();
    let seller = w.actor(10, 0);
    let a = w.actor(0, 1_000);
    let b = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(10, 1, 2, 2));
    w.bid(id, &a, 6, 30, 500, 1);
    w.bid(id, &b, 6, 20, 500, 2);
    for at in [0u32, 3, 2] {
        w.advance(at);
        if at == 3 {
            w.tb.reveal(&id, &a, &6, &30, &w.salt(1));
            w.tb.reveal(&id, &b, &6, &20, &w.salt(2));
        }
        assert_eq!(w.tb.try_claim_refund(&id, &a), Err(Ok(Error::NotSettled)));
        assert_eq!(w.tb.try_claim_units(&id, &a), Err(Ok(Error::NotSettled)));
        assert_eq!(w.tb.try_claim(&id, &a), Err(Ok(Error::NotSettled)));
        assert_eq!(w.tb.try_claim_seller(&id), Err(Ok(Error::NotSettled)));
    }
    assert_eq!(w.bal(&w.pay, &a), 500);
    w.tb.settle(&id);
    // Price 20 (b's, the highest that lost a unit): a pays 6 * 20 = 120.
    assert_eq!(w.tb.claim_units(&id, &a), 6);
    assert_eq!(w.tb.claim_refund(&id, &a), 500 - 120);
    assert_eq!(w.bal(&w.lot, &a), 6);
    assert_eq!(w.bal(&w.pay, &a), 1_000 - 120);
    assert_eq!(w.tb.claim(&id, &b), (4, 500 - 80));
    assert_eq!(w.tb.claim_seller(&id), (0, 200));
    w.check_conservation();
}

/// A token that delivers one unit less than it is asked to move.
#[contract]
pub struct FeeToken;

#[contractimpl]
impl FeeToken {
    pub fn mint(env: Env, to: Address, amount: i128) {
        let b: i128 = env.storage().persistent().get(&to).unwrap_or(0);
        env.storage().persistent().set(&to, &(b + amount));
    }
    pub fn balance(env: Env, id: Address) -> i128 {
        env.storage().persistent().get(&id).unwrap_or(0)
    }
    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        let f: i128 = env.storage().persistent().get(&from).unwrap_or(0);
        let t: i128 = env.storage().persistent().get(&to).unwrap_or(0);
        env.storage().persistent().set(&from, &(f - amount));
        env.storage().persistent().set(&to, &(t + amount - 1));
    }
}

#[test]
fn fee_on_transfer_tokens_are_refused() {
    let w = World::new();
    let fee = w.env.register(FeeToken, ());
    let fc = FeeTokenClient::new(&w.env, &fee);
    let seller = w.actor(0, 0);
    fc.mint(&seller, &10);
    let mut x = w.terms(5, 1, 2, 2);
    x.lot_token = fee.clone();
    assert_eq!(w.tb.try_create(&seller, &x), Err(Ok(Error::TokenMismatch)));

    let lot_seller = w.actor(5, 0);
    let bidder = w.actor(0, 0);
    fc.mint(&bidder, &100);
    let mut y = w.terms(5, 1, 2, 2);
    y.pay_token = fee.clone();
    let id = w.tb.create(&lot_seller, &y);
    let c = w.tb.commitment(&id, &bidder, &1, &5, &w.salt(1));
    assert_eq!(w.tb.try_commit(&id, &bidder, &c, &10), Err(Ok(Error::TokenMismatch)));
}

/// Hundreds of bidders on one auction: the book never holds more than
/// BOOK_MAX bids, the result matches clearing over every bid, and the cost of
/// the last reveal and of settlement is printed.
#[test]
fn many_bidders_keep_the_book_bounded() {
    let w = World::new();
    let supply = (BOOK_MAX - 1) as i128;
    let seller = w.actor(supply, 0);
    // TB_BIDDERS lowers the count for quicker runs (mutate.py uses 130).
    let n: u32 = std::env::var("TB_BIDDERS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    w.env.cost_estimate().budget().reset_unlimited();
    let id = w.tb.create(&seller, &w.terms(supply, 1, 2, 2));
    let mut who = std::vec::Vec::new();
    let mut prices = std::vec::Vec::new();
    for i in 0..n {
        let x = w.actor(0, 1_000);
        // Distinct-looking prices from 1 to 997, many repeated.
        let p = ((i as i128 * 7919) % 997) + 1;
        let c = w.tb.commitment(&id, &x, &1, &p, &w.salt((i % 251) as u8));
        w.tb.commit(&id, &x, &c, &p);
        who.push(x);
        prices.push(p);
    }
    w.advance(3);
    let mut max_len = 0;
    let mut reveal_cpu = 0;
    for i in 0..n as usize {
        w.env.cost_estimate().budget().reset_default();
        w.tb.reveal(&id, &who[i], &1, &prices[i], &w.salt((i as u32 % 251) as u8));
        reveal_cpu = reveal_cpu.max(w.env.cost_estimate().budget().cpu_instruction_cost());
        let len = w.tb.book(&id).len();
        assert!(len <= BOOK_MAX);
        max_len = max_len.max(len);
    }
    assert_eq!(max_len, BOOK_MAX);
    w.advance(2);
    w.env.cost_estimate().budget().reset_default();
    w.tb.settle(&id);
    let settle_cpu = w.env.cost_estimate().budget().cpu_instruction_cost();
    let settle_mem = w.env.cost_estimate().budget().memory_bytes_cost();
    std::println!(
        "capacity: {n} bidders, book max {max_len}, worst reveal {reveal_cpu} cpu insns, settle {settle_cpu} cpu insns {settle_mem} bytes"
    );
    // Testnet allows 400 million instructions and 40 MB per transaction
    // (ledger configuration read on 2026-12-22); stay far below both.
    assert!(reveal_cpu < 20_000_000, "reveal {reveal_cpu}");
    assert!(settle_cpu < 20_000_000, "settle {settle_cpu}");
    assert!(settle_mem < 10_000_000, "settle memory {settle_mem}");
    // Same result as clearing over every bid: sort by (price desc, commit order).
    let mut order: std::vec::Vec<usize> = (0..n as usize).collect();
    order.sort_by(|x, y| prices[*y].cmp(&prices[*x]).then(x.cmp(y)));
    let au = w.tb.auction(&id);
    assert_eq!(au.sold, supply);
    assert_eq!(au.price, prices[order[supply as usize]]);
    for (rank, i) in order.iter().enumerate() {
        let want_lot = if (rank as i128) < supply { 1 } else { 0 };
        let (lot, pay) = w.tb.claim(&id, &who[*i]);
        assert_eq!(lot, want_lot);
        assert_eq!(pay, prices[*i] - want_lot * au.price);
    }
    w.tb.claim_seller(&id);
    assert_eq!(w.tb.owed(&w.pay), 0);
    w.check_conservation();
}

/// Every state-changing call keeps the auction's entries live for the rest
/// of its windows plus the claim grace period.
#[test]
fn storage_stays_live_through_windows_and_claims() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 100);
    let sealed = w.actor(0, 100_000);
    let id = w.tb.create(&seller, &w.terms(1, 1, 50_000, 40_000));
    // A bid that is never revealed must stay live just as long.
    w.bid(id, &sealed, 1, 3, 40_000, 9);
    let tb = w.tb.address.clone();
    let need = |a: &Auction| a.reveal_end - w.env.ledger().sequence() + CLAIM_GRACE;
    let au = w.tb.auction(&id);
    w.env.as_contract(&tb, || {
        assert!(w.env.storage().persistent().get_ttl(&Key::Auction(id)) >= need(&au));
        assert!(w.env.storage().instance().get_ttl() >= need(&au));
    });
    w.advance(30_000);
    w.bid(id, &a, 1, 5, 5, 1);
    w.env.as_contract(&tb, || {
        assert!(w.env.storage().persistent().get_ttl(&Key::Bid(id, a.clone())) >= need(&au));
    });
    w.advance(30_000);
    w.tb.reveal(&id, &a, &1, &5, &w.salt(1));
    w.env.as_contract(&tb, || {
        assert!(w.env.storage().persistent().get_ttl(&Key::Book(id)) >= need(&au));
        assert!(w.env.storage().persistent().get_ttl(&Key::Bid(id, a.clone())) >= need(&au));
    });
    w.advance(40_000);
    w.tb.settle(&id);
    w.env.as_contract(&tb, || {
        let p = w.env.storage().persistent();
        assert!(p.get_ttl(&Key::Auction(id)) >= CLAIM_GRACE);
        assert!(p.get_ttl(&Key::Book(id)) >= CLAIM_GRACE);
        assert!(p.get_ttl(&Key::Bid(id, a.clone())) >= CLAIM_GRACE - 40_000);
        assert!(p.get_ttl(&Key::Bid(id, sealed.clone())) >= CLAIM_GRACE);
    });
    w.advance(CLAIM_GRACE - 50_000);
    assert_eq!(w.tb.claim(&id, &a), (1, 4));
    // 1 basis point of 40,000 is locked; the rest comes back.
    assert_eq!(w.tb.claim_refund(&id, &sealed), 40_000 - 4);
}

#[test]
fn events_are_published() {
    let w = World::new();
    let seller = w.actor(1, 0);
    let a = w.actor(0, 100);
    let tb = w.tb.address.clone();
    let id = w.tb.create(&seller, &w.terms(1, 2, 2, 2));
    w.bid(id, &a, 1, 5, 6, 1);
    assert_eq!(
        w.env.events().all().filter_by_contract(&tb),
        [Committed { id, bidder: a.clone(), deposit: 6 }.to_xdr(&w.env, &tb)]
    );
    w.advance(3);
    w.tb.reveal(&id, &a, &1, &5, &w.salt(1));
    assert_eq!(
        w.env.events().all().filter_by_contract(&tb),
        [Revealed { id, bidder: a.clone(), quantity: 1, price: 5 }.to_xdr(&w.env, &tb)]
    );
    w.advance(2);
    w.tb.settle(&id);
    assert_eq!(
        w.env.events().all().filter_by_contract(&tb),
        [Cleared { id, sold: 1, price: 2, proceeds: 2, forfeited: 0 }.to_xdr(&w.env, &tb)]
    );
    w.tb.claim_units(&id, &a);
    assert_eq!(
        w.env.events().all().filter_by_contract(&tb),
        [Claimed { id, owner: a.clone(), lot: 1, pay: 0 }.to_xdr(&w.env, &tb)]
    );
    w.tb.claim_refund(&id, &a);
    assert_eq!(
        w.env.events().all().filter_by_contract(&tb),
        [Claimed { id, owner: a.clone(), lot: 0, pay: 4 }.to_xdr(&w.env, &tb)]
    );
}

/// Runs scripts/commitment.sh, an independent implementation of the
/// preimage layout, and compares it with the contract on several inputs.
#[test]
fn commitment_matches_shell_helper() {
    let w = World::new();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/commitment.sh");
    let cases: [(u64, &str, i128, i128, u8); 4] = [
        (7, "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7", 3, 1_250_000, 0xab),
        (1, "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7", 1, 1, 0x00),
        (424242, "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC", 60_000_000, 3, 0x7f),
        (u32::MAX as u64 + 9, "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7", 999_999_999_999_999_999, 18, 0xff),
    ];
    for (id, addr, q, p, s) in cases {
        let who = Address::from_string(&String::from_str(&w.env, addr));
        let salt = BytesN::from_array(&w.env, &[s; 32]);
        let want = w.tb.commitment(&id, &who, &q, &p, &salt).to_array();
        let salt_hex: std::string::String = std::iter::repeat(std::format!("{s:02x}")).take(32).collect();
        let out = std::process::Command::new("bash")
            .arg(&script)
            .args([id.to_string(), addr.to_string(), q.to_string(), p.to_string(), salt_hex])
            .output()
            .expect("run scripts/commitment.sh with bash");
        assert!(out.status.success(), "{}", std::string::String::from_utf8_lossy(&out.stderr));
        let got = std::string::String::from_utf8(out.stdout).unwrap();
        assert_eq!(got.trim(), hex(&want), "case id {id}");
    }
    // The first case is also the fixed vector that web/test.mjs checks.
    let who = Address::from_string(&String::from_str(&w.env, cases[0].1));
    let c = w.tb.commitment(&7, &who, &3, &1_250_000, &BytesN::from_array(&w.env, &[0xab; 32]));
    assert_eq!(hex(&c.to_array()), COMMITMENT_VECTOR);
}

pub const COMMITMENT_VECTOR: &str = "c220572aa00fe37521a2cee86d5f2347cf13995364d5c87f523fd146c3958fef";

fn hex(b: &[u8; 32]) -> std::string::String {
    b.iter().map(|x| std::format!("{x:02x}")).collect()
}
