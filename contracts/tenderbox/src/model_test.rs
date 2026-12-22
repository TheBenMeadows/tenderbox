//! Model-based test. Random sequences of calls run against the contract and
//! against a small independent model of the auction rules. The model clears an
//! auction unit by unit (every bid split into single units, sorted, the top
//! `supply` units win, the next unit sets the price), which is a different
//! method from the contract's bid-by-bid allocation. After every step the test
//! checks that both agree on every refusal, credit, wallet balance, result,
//! and that each token's escrow balance equals what the contract owes.
extern crate std;

use crate::test::World;
use crate::Error;
use proptest::prelude::*;
use soroban_sdk::Address;
use std::vec::Vec;

const ACTORS: usize = 4;
const LOT0: i128 = 1_000;
const PAY0: i128 = 100_000;

#[derive(Clone, Debug)]
enum Op {
    Create { seller: usize, supply: i128, reserve: i128, cw: u32, rw: u32 },
    Commit { auction: u64, bidder: usize, q: i128, p: i128, extra: i128, salt: u8 },
    Reveal { auction: u64, bidder: usize, wrong_salt: bool },
    Advance { n: u32 },
    Settle { auction: u64 },
    Withdraw { actor: usize, token: usize },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (0..ACTORS, 1i128..=6, 0i128..=6, 1u32..=4, 1u32..=4)
            .prop_map(|(seller, supply, reserve, cw, rw)| Op::Create { seller, supply, reserve, cw, rw }),
        5 => (1u64..=4, 0..ACTORS, 1i128..=7, 1i128..=8, -3i128..=12, any::<u8>())
            .prop_map(|(auction, bidder, q, p, extra, salt)| Op::Commit { auction, bidder, q, p, extra, salt }),
        4 => (1u64..=4, 0..ACTORS, prop::bool::weighted(0.15))
            .prop_map(|(auction, bidder, wrong_salt)| Op::Reveal { auction, bidder, wrong_salt }),
        3 => (1u32..=3).prop_map(|n| Op::Advance { n }),
        2 => (1u64..=4).prop_map(|auction| Op::Settle { auction }),
        2 => (0..ACTORS, 0usize..2).prop_map(|(actor, token)| Op::Withdraw { actor, token }),
    ]
}

#[derive(Clone, Debug)]
struct MBid {
    bidder: usize,
    q: i128,
    p: i128,
    salt: u8,
    deposit: i128,
    revealed: bool,
}

#[derive(Clone, Debug)]
struct MAuction {
    seller: usize,
    supply: i128,
    reserve: i128,
    commit_end: u32,
    reveal_end: u32,
    settled: bool,
    sold: i128,
    price: i128,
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
    credit: [[i128; 2]; ACTORS],
    wallet: [[i128; 2]; ACTORS],
    owed: [i128; 2],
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

    fn create(&mut self, seller: usize, supply: i128, reserve: i128, cw: u32, rw: u32) -> Result<(), Error> {
        self.auctions.push(MAuction {
            seller,
            supply,
            reserve,
            commit_end: self.seq + cw,
            reveal_end: self.seq + cw + rw,
            settled: false,
            sold: 0,
            price: 0,
            bids: Vec::new(),
        });
        self.wallet[seller][LOT] -= supply;
        self.owed[LOT] += supply;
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
        if a.bids.iter().any(|b| b.bidder == bidder) {
            return Err(Error::AlreadyBid);
        }
        if deposit < 1 {
            return Err(Error::NoDeposit);
        }
        a.bids.push(MBid { bidder, q, p, salt, deposit, revealed: false });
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
        let supply = a.supply;
        let b = a.bids.iter_mut().find(|b| b.bidder == bidder).ok_or(Error::NoBid)?;
        if b.revealed {
            return Err(Error::Revealed);
        }
        if b.q > supply {
            return Err(Error::BadQuantity);
        }
        if wrong_salt {
            return Err(Error::HashMismatch);
        }
        if b.q * b.p > b.deposit {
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
        // One entry per unit asked for: (price, bid position, bidder).
        let mut units: Vec<(i128, usize, usize)> = Vec::new();
        for (pos, b) in a.bids.iter().enumerate() {
            if b.revealed && b.p >= a.reserve {
                for _ in 0..b.q {
                    units.push((b.p, pos, b.bidder));
                }
            }
        }
        units.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
        let k = (a.supply as usize).min(units.len());
        let price = if units.len() > k { units[k].0 } else { a.reserve };
        let mut won = [0i128; ACTORS];
        for u in &units[..k] {
            won[u.2] += 1;
        }
        a.settled = true;
        a.sold = k as i128;
        a.price = price;
        self.credit[a.seller][PAY] += a.sold * price;
        self.credit[a.seller][LOT] += a.supply - a.sold;
        for b in &a.bids {
            self.credit[b.bidder][LOT] += won[b.bidder];
            self.credit[b.bidder][PAY] += b.deposit - won[b.bidder] * price;
        }
        Ok(())
    }

    fn withdraw(&mut self, actor: usize, token: usize) -> i128 {
        let amt = self.credit[actor][token];
        self.credit[actor][token] = 0;
        self.wallet[actor][token] += amt;
        self.owed[token] -= amt;
        amt
    }
}

fn unwrap<T, E1, E2: std::fmt::Debug>(r: Result<Result<T, E1>, Result<Error, E2>>) -> Result<(), Error> {
    match r {
        Ok(_) => Ok(()),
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
    for (step, op) in ops.iter().enumerate() {
        match op.clone() {
            Op::Create { seller, supply, reserve, cw, rw } => {
                let got = unwrap(w.tb.try_create(&actors[seller], &w.lot, &w.pay, &supply, &reserve, &cw, &rw));
                assert_eq!(got, m.create(seller, supply, reserve, cw, rw), "step {step}: {op:?}");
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
            Op::Withdraw { actor, token } => {
                let got = w.tb.withdraw(&actors[actor], &tokens[token]);
                assert_eq!(got, m.withdraw(actor, token), "step {step}: {op:?}");
            }
        }
        check(&w, &m, &actors, &tokens, step);
    }
}

fn check(w: &World, m: &Model, actors: &[Address], tokens: &[Address; 2], step: usize) {
    let me = w.tb.address.clone();
    for t in 0..2 {
        // Conservation: escrow balance equals what is owed, in both views.
        assert_eq!(w.bal(&tokens[t], &me), w.tb.owed(&tokens[t]), "step {step}: balance vs owed");
        assert_eq!(w.tb.owed(&tokens[t]), m.owed[t], "step {step}: owed vs model");
        let total0 = if t == LOT { LOT0 } else { PAY0 } * ACTORS as i128;
        let wallets: i128 = (0..ACTORS).map(|a| w.bal(&tokens[t], &actors[a])).sum();
        assert_eq!(wallets + w.bal(&tokens[t], &me), total0, "step {step}: tokens created or lost");
        for a in 0..ACTORS {
            assert_eq!(w.tb.credit(&actors[a], &tokens[t]), m.credit[a][t], "step {step}: credit {a}/{t}");
            assert_eq!(w.bal(&tokens[t], &actors[a]), m.wallet[a][t], "step {step}: wallet {a}/{t}");
        }
    }
    assert_eq!(w.tb.count() as usize, m.auctions.len());
    for (i, ma) in m.auctions.iter().enumerate() {
        let a = w.tb.auction(&(i as u64 + 1));
        assert_eq!(a.settled, ma.settled, "step {step}: settled {i}");
        if ma.settled {
            assert_eq!((a.sold, a.price), (ma.sold, ma.price), "step {step}: result {i}");
        }
    }
}

/// Number of random sequences; set TB_CASES for a longer run.
fn cases() -> u32 {
    std::env::var("TB_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(32)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: cases(), ..ProptestConfig::default() })]
    #[test]
    fn contract_matches_model(ops in prop::collection::vec(op(), 1..36)) {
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
        reserve in 0i128..=30,
    ) {
        let w = World::new();
        let seller = w.actor(1, 0);
        let id = w.tb.create(&seller, &w.lot, &w.pay, &1, &reserve, &1, &1);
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
            prop_assert_eq!(w.tb.credit(&seller, &w.lot), 1);
        } else {
            let top = valid.iter().map(|v| v.1).max().unwrap();
            let winner = valid.iter().find(|v| v.1 == top).unwrap().0;
            let second = valid.iter().filter(|v| v.0 != winner).map(|v| v.1).max().unwrap_or(reserve).max(reserve);
            prop_assert_eq!(a.sold, 1);
            prop_assert_eq!(a.price, second);
            prop_assert_eq!(w.tb.credit(&who[winner], &w.lot), 1);
            prop_assert_eq!(w.tb.credit(&who[winner], &w.pay), 60 - second);
            prop_assert_eq!(w.tb.credit(&seller, &w.pay), second);
        }
    }
}
