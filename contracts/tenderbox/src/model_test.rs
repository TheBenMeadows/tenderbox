//! Model-based test. Random sequences of calls run against the contract and
//! against a small independent model of the auction rules. The model keeps
//! every revealed bid (no book) and clears an auction unit by unit: every bid
//! is split into single units, the units are sorted, the top `supply` units
//! win and the next unit sets the price. The contract instead keeps a bounded
//! book and clears bid by bid. The model also computes rounding and forfeits
//! its own way (plain integer arithmetic on small values) rather than calling
//! the contract's `cost` or `forfeit_of`. After every step the test checks
//! that both agree on every refusal, payout, wallet balance and result, that
//! each token's escrow balance equals what is owed plus what is locked, and
//! that no token is created or lost.
extern crate std;

use crate::test::World;
use crate::{Error, Terms, BOOK_MAX};
use proptest::prelude::*;
use soroban_sdk::{Address, Vec as SVec};
use std::vec;
use std::vec::Vec;

const ACTORS: usize = 5;
const LOT0: i128 = 1_000;
const PAY0: i128 = 100_000;

#[derive(Clone, Debug)]
enum Op {
    Create { seller: usize, supply: i128, unit: i128, reserve: i128, min_q: i128, min_dep: i128, bps: u32, allowlist: bool, cw: u32, rw: u32 },
    Approve { auction: u64, bidder: usize },
    Revoke { auction: u64, bidder: usize },
    Commit { auction: u64, bidder: usize, q: i128, p: i128, extra: i128, salt: u8 },
    Reveal { auction: u64, bidder: usize, wrong_salt: bool },
    Advance { n: u32 },
    Settle { auction: u64 },
    ClaimUnits { auction: u64, bidder: usize },
    ClaimRefund { auction: u64, bidder: usize },
    Claim { auction: u64, bidder: usize },
    ClaimSeller { auction: u64 },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (0..ACTORS, 1i128..=6, prop::sample::select(std::vec![1i128, 2, 3, 5]), 0i128..=4, 1i128..=3, 1i128..=12,
              prop::sample::select(std::vec![0u32, 1, 2_500, 3_333, 10_000]), prop::bool::weighted(0.3), 1u32..=4, 1u32..=4)
            .prop_map(|(seller, supply, unit, reserve, min_q, min_dep, bps, allowlist, cw, rw)|
                Op::Create { seller, supply, unit, reserve, min_q, min_dep, bps, allowlist, cw, rw }),
        2 => (1u64..=3, 0..ACTORS).prop_map(|(auction, bidder)| Op::Approve { auction, bidder }),
        1 => (1u64..=3, 0..ACTORS).prop_map(|(auction, bidder)| Op::Revoke { auction, bidder }),
        6 => (1u64..=3, 0..ACTORS, 0i128..=7, 1i128..=8, -3i128..=12, any::<u8>())
            .prop_map(|(auction, bidder, q, p, extra, salt)| Op::Commit { auction, bidder, q, p, extra, salt }),
        5 => (1u64..=3, 0..ACTORS, prop::bool::weighted(0.15))
            .prop_map(|(auction, bidder, wrong_salt)| Op::Reveal { auction, bidder, wrong_salt }),
        3 => (1u32..=6).prop_map(|n| Op::Advance { n }),
        2 => (1u64..=3).prop_map(|auction| Op::Settle { auction }),
        1 => (1u64..=3, 0..ACTORS).prop_map(|(auction, bidder)| Op::ClaimUnits { auction, bidder }),
        1 => (1u64..=3, 0..ACTORS).prop_map(|(auction, bidder)| Op::ClaimRefund { auction, bidder }),
        2 => (1u64..=3, 0..ACTORS).prop_map(|(auction, bidder)| Op::Claim { auction, bidder }),
        1 => (1u64..=3).prop_map(|auction| Op::ClaimSeller { auction }),
    ]
}

/// The model's rounding: the smallest whole number of payment units that is
/// at least q * p / unit, found by counting up.
fn pay_for(q: i128, p: i128, unit: i128) -> i128 {
    let mut c = (q * p) / unit;
    while c * unit < q * p {
        c += 1;
    }
    c
}

/// The model's forfeit: floor of deposit * bps / 10000 on small values.
fn forfeit(deposit: i128, bps: u32) -> i128 {
    deposit * bps as i128 / 10_000
}

#[derive(Clone, Debug)]
struct MBid {
    bidder: usize,
    q: i128,
    p: i128,
    salt: u8,
    deposit: i128,
    revealed: bool,
    units_claimed: bool,
    refund_claimed: bool,
    won: i128,
}

#[derive(Clone, Debug)]
struct MAuction {
    seller: usize,
    supply: i128,
    unit: i128,
    reserve: i128,
    min_q: i128,
    floor: i128,
    bps: u32,
    allowlist: bool,
    approved: Vec<usize>,
    commit_end: u32,
    reveal_end: u32,
    settled: bool,
    sold: i128,
    price: i128,
    seller_claimed: bool,
    bids: Vec<MBid>,
}

#[derive(PartialEq)]
enum MPhase {
    Commit,
    Reveal,
    Ended,
    Settled,
}

#[derive(Default)]
struct Model {
    seq: u32,
    auctions: Vec<MAuction>,
    wallet: [[i128; 2]; ACTORS],
    owed: [i128; 2],
    locked: [i128; 2],
}

const LOT: usize = 0;
const PAY: usize = 1;

impl Model {
    fn phase(&self, a: &MAuction) -> MPhase {
        if a.settled {
            MPhase::Settled
        } else if self.seq <= a.commit_end {
            MPhase::Commit
        } else if self.seq <= a.reveal_end {
            MPhase::Reveal
        } else {
            MPhase::Ended
        }
    }

    fn get(&self, id: u64) -> Result<usize, Error> {
        if id >= 1 && (id as usize) <= self.auctions.len() {
            Ok(id as usize - 1)
        } else {
            Err(Error::NoAuction)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create(&mut self, seller: usize, supply: i128, unit: i128, reserve: i128, min_q: i128, min_dep: i128, bps: u32, allowlist: bool, cw: u32, rw: u32) -> Result<(), Error> {
        if reserve < 1 {
            return Err(Error::BadReserve);
        }
        if min_q > supply {
            return Err(Error::BadMinQuantity);
        }
        if bps == 0 {
            return Err(Error::BadForfeit);
        }
        self.auctions.push(MAuction {
            seller,
            supply,
            unit,
            reserve,
            min_q,
            floor: min_dep.max(pay_for(min_q, reserve, unit)),
            bps,
            allowlist,
            approved: Vec::new(),
            commit_end: self.seq + cw,
            reveal_end: self.seq + cw + rw,
            settled: false,
            sold: 0,
            price: 0,
            seller_claimed: false,
            bids: Vec::new(),
        });
        self.wallet[seller][LOT] -= supply;
        self.owed[LOT] += supply;
        Ok(())
    }

    fn approve(&mut self, id: u64, bidder: usize) -> Result<(), Error> {
        let i = self.get(id)?;
        if !self.auctions[i].allowlist {
            return Err(Error::NoAllowlist);
        }
        if self.phase(&self.auctions[i]) != MPhase::Commit {
            return Err(Error::NotCommitPhase);
        }
        self.auctions[i].approved.push(bidder);
        Ok(())
    }

    fn revoke(&mut self, id: u64, bidder: usize) -> Result<(), Error> {
        let i = self.get(id)?;
        if !self.auctions[i].allowlist {
            return Err(Error::NoAllowlist);
        }
        if self.phase(&self.auctions[i]) != MPhase::Commit {
            return Err(Error::NotCommitPhase);
        }
        let a = &mut self.auctions[i];
        if a.bids.iter().any(|b| b.bidder == bidder) {
            return Err(Error::AlreadyBid);
        }
        a.approved.retain(|x| *x != bidder);
        Ok(())
    }

    fn commit(&mut self, id: u64, bidder: usize, q: i128, p: i128, deposit: i128, salt: u8) -> Result<(), Error> {
        let i = self.get(id)?;
        if self.phase(&self.auctions[i]) != MPhase::Commit {
            return Err(Error::NotCommitPhase);
        }
        let a = &mut self.auctions[i];
        if a.seller == bidder {
            return Err(Error::SellerBid);
        }
        if a.allowlist && !a.approved.contains(&bidder) {
            return Err(Error::NotApproved);
        }
        if a.bids.iter().any(|b| b.bidder == bidder) {
            return Err(Error::AlreadyBid);
        }
        if deposit < a.floor {
            return Err(Error::LowDeposit);
        }
        a.bids.push(MBid { bidder, q, p, salt, deposit, revealed: false, units_claimed: false, refund_claimed: false, won: 0 });
        self.wallet[bidder][PAY] -= deposit;
        self.owed[PAY] += deposit;
        Ok(())
    }

    fn reveal(&mut self, id: u64, bidder: usize, wrong_salt: bool) -> Result<(), Error> {
        let i = self.get(id)?;
        if self.phase(&self.auctions[i]) != MPhase::Reveal {
            return Err(Error::NotRevealPhase);
        }
        let a = &mut self.auctions[i];
        let (supply, min_q, unit) = (a.supply, a.min_q, a.unit);
        let b = a.bids.iter_mut().find(|b| b.bidder == bidder).ok_or(Error::NoBid)?;
        if b.revealed {
            return Err(Error::Revealed);
        }
        if b.q < min_q || b.q > supply {
            return Err(Error::BadQuantity);
        }
        if wrong_salt {
            return Err(Error::HashMismatch);
        }
        if pay_for(b.q, b.p, unit) > b.deposit {
            return Err(Error::OverDeposit);
        }
        b.revealed = true;
        Ok(())
    }

    fn settle(&mut self, id: u64) -> Result<(), Error> {
        let i = self.get(id)?;
        if self.auctions[i].settled {
            return Err(Error::Settled);
        }
        if self.phase(&self.auctions[i]) != MPhase::Ended {
            return Err(Error::NotEnded);
        }
        let a = &mut self.auctions[i];
        // One entry per unit asked for: (price, commit position).
        let mut units: Vec<(i128, usize)> = Vec::new();
        for (pos, b) in a.bids.iter().enumerate() {
            if b.revealed && b.p >= a.reserve {
                for _ in 0..b.q {
                    units.push((b.p, pos));
                }
            }
        }
        units.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
        let k = (a.supply as usize).min(units.len());
        a.price = if units.len() > k { units[k].0 } else { a.reserve };
        for u in &units[..k] {
            a.bids[u.1].won += 1;
        }
        a.settled = true;
        a.sold = k as i128;
        let forfeits: i128 = a.bids.iter().filter(|b| !b.revealed).map(|b| forfeit(b.deposit, a.bps)).sum();
        self.owed[PAY] -= forfeits;
        self.locked[PAY] += forfeits;
        Ok(())
    }

    fn bid_mut(&mut self, id: u64, bidder: usize) -> Result<(usize, usize), Error> {
        let i = self.get(id)?;
        if !self.auctions[i].settled {
            return Err(Error::NotSettled);
        }
        let j = self.auctions[i].bids.iter().position(|b| b.bidder == bidder).ok_or(Error::NoBid)?;
        Ok((i, j))
    }

    fn claim_units(&mut self, id: u64, bidder: usize) -> Result<i128, Error> {
        let (i, j) = self.bid_mut(id, bidder)?;
        let b = &mut self.auctions[i].bids[j];
        if b.units_claimed {
            return Err(Error::Claimed);
        }
        b.units_claimed = true;
        let lot = b.won;
        self.pay_out(bidder, lot, 0);
        Ok(lot)
    }

    fn claim_refund(&mut self, id: u64, bidder: usize) -> Result<i128, Error> {
        let (i, j) = self.bid_mut(id, bidder)?;
        let a = &mut self.auctions[i];
        let (price, bps, unit) = (a.price, a.bps, a.unit);
        let b = &mut a.bids[j];
        if b.refund_claimed {
            return Err(Error::Claimed);
        }
        b.refund_claimed = true;
        let pay = if b.revealed { b.deposit - pay_for(b.won, price, unit) } else { b.deposit - forfeit(b.deposit, bps) };
        self.pay_out(bidder, 0, pay);
        Ok(pay)
    }

    fn claim(&mut self, id: u64, bidder: usize) -> Result<(i128, i128), Error> {
        let (i, j) = self.bid_mut(id, bidder)?;
        let b = &self.auctions[i].bids[j];
        if b.units_claimed && b.refund_claimed {
            return Err(Error::Claimed);
        }
        let (uc, rc) = (b.units_claimed, b.refund_claimed);
        let lot = if uc { 0 } else { self.claim_units(id, bidder)? };
        let pay = if rc { 0 } else { self.claim_refund(id, bidder)? };
        Ok((lot, pay))
    }

    fn claim_seller(&mut self, id: u64) -> Result<(i128, i128), Error> {
        let i = self.get(id)?;
        let a = &mut self.auctions[i];
        if !a.settled {
            return Err(Error::NotSettled);
        }
        if a.seller_claimed {
            return Err(Error::Claimed);
        }
        a.seller_claimed = true;
        let proceeds: i128 = a.bids.iter().filter(|b| b.won > 0).map(|b| pay_for(b.won, a.price, a.unit)).sum();
        let (seller, lot) = (a.seller, a.supply - a.sold);
        self.pay_out(seller, lot, proceeds);
        Ok((lot, proceeds))
    }

    fn pay_out(&mut self, who: usize, lot: i128, pay: i128) {
        self.wallet[who][LOT] += lot;
        self.wallet[who][PAY] += pay;
        self.owed[LOT] -= lot;
        self.owed[PAY] -= pay;
    }
}

fn unwrap<T, E1, E2: std::fmt::Debug>(r: Result<Result<T, E1>, Result<Error, E2>>) -> Result<T, Error> {
    match r {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(_)) => panic!("conversion error"),
        Err(Ok(e)) => Err(e),
        Err(Err(e)) => panic!("host error: {:?}", e),
    }
}

fn run(ops: Vec<Op>) {
    let w = World::new();
    let actors: Vec<Address> = (0..ACTORS).map(|_| w.actor(LOT0, PAY0)).collect();
    let tokens = [w.lot.clone(), w.pay.clone()];
    let mut m = Model { seq: w.env.ledger().sequence(), ..Default::default() };
    for a in 0..ACTORS {
        m.wallet[a] = [LOT0, PAY0];
    }
    let one = |x: usize| SVec::from_array(&w.env, [actors[x].clone()]);
    for (step, op) in ops.iter().enumerate() {
        match op.clone() {
            Op::Create { seller, supply, unit, reserve, min_q, min_dep, bps, allowlist, cw, rw } => {
                let t = Terms {
                    lot_token: w.lot.clone(),
                    pay_token: w.pay.clone(),
                    supply,
                    lot_unit: unit,
                    reserve,
                    min_quantity: min_q,
                    min_deposit: min_dep,
                    forfeit_bps: bps,
                    allowlist,
                    commit_ledgers: cw,
                    reveal_ledgers: rw,
                };
                let got = unwrap(w.tb.try_create(&actors[seller], &t)).map(|_| ());
                assert_eq!(got, m.create(seller, supply, unit, reserve, min_q, min_dep, bps, allowlist, cw, rw), "step {step}: {op:?}");
            }
            Op::Approve { auction, bidder } => {
                let got = unwrap(w.tb.try_approve(&auction, &one(bidder)));
                assert_eq!(got, m.approve(auction, bidder), "step {step}: {op:?}");
            }
            Op::Revoke { auction, bidder } => {
                let got = unwrap(w.tb.try_revoke(&auction, &one(bidder)));
                assert_eq!(got, m.revoke(auction, bidder), "step {step}: {op:?}");
            }
            Op::Commit { auction, bidder, q, p, extra, salt } => {
                let deposit = q * p + extra;
                let c = w.tb.commitment(&auction, &actors[bidder], &q, &p, &w.salt(salt));
                let got = unwrap(w.tb.try_commit(&auction, &actors[bidder], &c, &deposit));
                assert_eq!(got, m.commit(auction, bidder, q, p, deposit, salt), "step {step}: {op:?}");
            }
            Op::Reveal { auction, bidder, wrong_salt } => {
                // Reveal what the bidder committed to, if it committed.
                let (q, p, salt) = m
                    .get(auction)
                    .ok()
                    .and_then(|i| m.auctions[i].bids.iter().find(|b| b.bidder == bidder))
                    .map(|b| (b.q, b.p, b.salt))
                    .unwrap_or((1, 1, 0));
                let salt = if wrong_salt { salt ^ 0x5a } else { salt };
                let got = unwrap(w.tb.try_reveal(&auction, &actors[bidder], &q, &p, &w.salt(salt)));
                assert_eq!(got, m.reveal(auction, bidder, wrong_salt), "step {step}: {op:?}");
            }
            Op::Advance { n } => {
                w.advance(n);
                m.seq += n;
            }
            Op::Settle { auction } => {
                let got = unwrap(w.tb.try_settle(&auction));
                assert_eq!(got, m.settle(auction), "step {step}: {op:?}");
            }
            Op::ClaimUnits { auction, bidder } => {
                let got = unwrap(w.tb.try_claim_units(&auction, &actors[bidder]));
                assert_eq!(got, m.claim_units(auction, bidder), "step {step}: {op:?}");
            }
            Op::ClaimRefund { auction, bidder } => {
                let got = unwrap(w.tb.try_claim_refund(&auction, &actors[bidder]));
                assert_eq!(got, m.claim_refund(auction, bidder), "step {step}: {op:?}");
            }
            Op::Claim { auction, bidder } => {
                let got = unwrap(w.tb.try_claim(&auction, &actors[bidder]));
                assert_eq!(got, m.claim(auction, bidder), "step {step}: {op:?}");
            }
            Op::ClaimSeller { auction } => {
                let got = unwrap(w.tb.try_claim_seller(&auction));
                assert_eq!(got, m.claim_seller(auction), "step {step}: {op:?}");
            }
        }
        check(&w, &m, &actors, &tokens, step);
    }
}

fn check(w: &World, m: &Model, actors: &[Address], tokens: &[Address; 2], step: usize) {
    let me = w.tb.address.clone();
    for t in 0..2 {
        let held = w.bal(&tokens[t], &me);
        assert_eq!(held, w.tb.owed(&tokens[t]) + w.tb.locked(&tokens[t]), "step {step}: balance vs owed + locked");
        assert_eq!(w.tb.owed(&tokens[t]), m.owed[t], "step {step}: owed vs model");
        assert_eq!(w.tb.locked(&tokens[t]), m.locked[t], "step {step}: locked vs model");
        let total0 = if t == LOT { LOT0 } else { PAY0 } * ACTORS as i128;
        let wallets: i128 = (0..ACTORS).map(|a| w.bal(&tokens[t], &actors[a])).sum();
        assert_eq!(wallets + held, total0, "step {step}: tokens created or lost");
        for a in 0..ACTORS {
            assert_eq!(w.bal(&tokens[t], &actors[a]), m.wallet[a][t], "step {step}: wallet {a}/{t}");
        }
    }
    assert_eq!(w.tb.count() as usize, m.auctions.len());
    let mut owed_pay = 0;
    let mut owed_lot = 0;
    for (i, ma) in m.auctions.iter().enumerate() {
        let id = i as u64 + 1;
        let a = w.tb.auction(&id);
        assert_eq!(a.settled, ma.settled, "step {step}: settled {i}");
        assert!(w.tb.book(&id).len() <= BOOK_MAX);
        if ma.settled {
            assert_eq!((a.sold, a.price), (ma.sold, ma.price), "step {step}: result {i}");
        }
        for x in 0..ACTORS {
            assert_eq!(w.tb.approved(&id, &actors[x]), ma.allowlist && ma.approved.contains(&x), "step {step}: approval {i}/{x}");
        }
        assert!(a.owed_pay >= 0 && a.owed_lot >= 0, "step {step}: auction {i} owes a negative amount");
        owed_pay += a.owed_pay;
        owed_lot += a.owed_lot;
    }
    // The per-auction accounts add up to the per-token totals.
    assert_eq!(owed_pay, m.owed[PAY], "step {step}: per-auction pay accounts");
    assert_eq!(owed_lot, m.owed[LOT], "step {step}: per-auction lot accounts");
}

/// Number of random sequences; set TB_CASES for a longer run.
fn cases() -> u32 {
    std::env::var("TB_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(32)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: cases(), ..ProptestConfig::default() })]
    #[test]
    fn contract_matches_model(ops in prop::collection::vec(op(), 1..40)) {
        run(ops);
    }
}

// Second-price property on its own: with one unit and only revealed bids,
// the winner is the highest bid (earliest on a tie) and pays the larger of
// the reserve and the highest other bid.
proptest! {
    #![proptest_config(ProptestConfig { cases: cases(), ..ProptestConfig::default() })]
    #[test]
    fn single_unit_winner_pays_second_price(
        bids in prop::collection::vec(1i128..=50, 1..=6),
        reserve in 1i128..=30,
    ) {
        let w = World::new();
        let seller = w.actor(1, 0);
        let id = w.tb.create(&seller, &w.terms(1, reserve, 1, 1));
        let who: Vec<Address> = bids.iter().map(|_| w.actor(0, 100)).collect();
        for (i, p) in bids.iter().enumerate() {
            w.bid(id, &who[i], 1, *p, 60, i as u8);
        }
        w.advance(2);
        for (i, p) in bids.iter().enumerate() {
            w.tb.reveal(&id, &who[i], &1, p, &w.salt(i as u8));
        }
        w.advance(1);
        w.tb.settle(&id);
        let a = w.tb.auction(&id);
        let valid: Vec<(usize, i128)> = bids.iter().cloned().enumerate().filter(|(_, p)| *p >= reserve).collect();
        if valid.is_empty() {
            prop_assert_eq!(a.sold, 0);
            prop_assert_eq!(w.tb.claim_seller(&id), (1, 0));
        } else {
            let top = valid.iter().map(|v| v.1).max().unwrap();
            let winner = valid.iter().find(|v| v.1 == top).unwrap().0;
            let second = valid.iter().filter(|v| v.0 != winner).map(|v| v.1).max().unwrap_or(reserve).max(reserve);
            prop_assert_eq!(a.sold, 1);
            prop_assert_eq!(a.price, second);
            prop_assert_eq!(w.tb.claim(&id, &who[winner]), (1, 60 - second));
            prop_assert_eq!(w.tb.claim_seller(&id), (0, second));
        }
    }
}

// The contract's 256-bit cost against the Soroban host's own I256 arithmetic,
// on inputs from the whole i128 range.
proptest! {
    #![proptest_config(ProptestConfig { cases: 2_000, ..ProptestConfig::default() })]
    #[test]
    fn cost_matches_host_256_bit_arithmetic(
        q in prop_oneof![0i128..=1_000_000, 0i128..=i128::MAX],
        p in prop_oneof![0i128..=1_000_000, 0i128..=i128::MAX],
        unit in prop_oneof![
            prop::sample::select(std::vec![1i128, 3, 10_000_000, 1_000_000_000_000_000_000, i128::MAX]),
            1i128..=i128::MAX,
        ],
    ) {
        use soroban_sdk::{Env, I256};
        let env = Env::default();
        let x = I256::from_i128(&env, q).mul(&I256::from_i128(&env, p));
        let d = I256::from_i128(&env, unit);
        let zero = I256::from_i128(&env, 0);
        let one = I256::from_i128(&env, 1);
        let mut c = x.div(&d);
        if x.rem_euclid(&d) != zero {
            c = c.add(&one);
        }
        prop_assert_eq!(crate::cost(q, p, unit), c.to_i128());
    }
}

// Products far above 2^128, where the quotient itself does not fit in 128
// bits, against the host's I256 on a fixed grid (the random test above
// reaches these only by chance).
#[test]
fn cost_matches_host_on_huge_products() {
    use soroban_sdk::{Env, I256};
    let env = Env::default();
    let big = [i128::MAX, 1i128 << 126, 3i128 << 120, (1i128 << 100) + 12_345, 1_000 * 1_000_000_000_000_000_000];
    let units = [1i128, 2, 3, (1i128 << 64) + 1, 1i128 << 100, (1i128 << 120) + 7, 1_000_000_000_000_000_000, i128::MAX];
    let mut checked = 0;
    for q in big {
        for p in big {
            for unit in units {
                let x = I256::from_i128(&env, q).mul(&I256::from_i128(&env, p));
                let d = I256::from_i128(&env, unit);
                let mut c = x.div(&d);
                if x.rem_euclid(&d) != I256::from_i128(&env, 0) {
                    c = c.add(&I256::from_i128(&env, 1));
                }
                assert_eq!(crate::cost(q, p, unit), c.to_i128(), "cost({q}, {p}, {unit})");
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 200);
}
