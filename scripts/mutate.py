#!/usr/bin/env python3
"""Mutation check for the Tenderbox tests.

For each mutant: copy the workspace to a scratch directory, plant one
deliberate bug in contracts/tenderbox/src/lib.rs, and run `cargo test`. A
mutant the tests still pass on is a hole in the suite. Exits 1 if any mutant
survives or a pattern is not found exactly once.

Usage: python3 scripts/mutate.py        (from the repository root)
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile

LIB = "contracts/tenderbox/src/lib.rs"

MUTANTS = [
    ('losing bids never set the price',
     '            price = e.price;\n',
     '            price = reserve;\n'),
    ('bids below the reserve enter the book',
     '        if price >= a.terms.reserve {\n',
     '        if price >= 1 {\n'),
    ('a tie goes to the later commit',
     '(above.price == e.price && above.seq < e.seq)',
     '(above.price == e.price && above.seq > e.seq)'),
    ('sealed bids forfeit nothing',
     '        refund -= forfeit_of(b.deposit, a.terms.forfeit_bps);\n',
     ''),
    ('forfeits go to the seller',
     '        let proceeds = a.proceeds;\n',
     '        let proceeds = a.proceeds + a.sealed_forfeit;\n'),
    ('a reveal may cost more than the deposit',
     'Some(c) if c <= b.deposit => {}',
     'Some(_) => {}'),
    ('the seller may bid',
     '        if bidder == a.seller {\n            return Err(Error::SellerBid);\n        }\n',
     ''),
    ('the commit window is one ledger longer',
     '} else if now <= a.commit_end {',
     '} else if now <= a.commit_end + 1 {'),
    ('an auction can be settled twice',
     '        if a.settled {\n            return Err(Error::Settled);\n        }\n',
     ''),
    ('units can be claimed twice',
     '    if b.units_claimed {\n        return Err(Error::Claimed);\n    }\n',
     ''),
    ('a refund can be claimed twice',
     '    if b.refund_claimed {\n        return Err(Error::Claimed);\n    }\n',
     ''),
    ('the commitment leaves out the bidder',
     '    pre.extend_from_slice(&buf[..n]);\n',
     ''),
    ('unsold units are not returned to the seller',
     '        let unsold = a.terms.supply - a.sold;\n',
     '        let unsold = 0;\n'),
    ('the marginal bid gets its full quantity',
     'let take = if e.quantity < remaining { e.quantity } else { remaining };',
     'let take = e.quantity;'),
    ('the allowlist is ignored',
     '        if a.terms.allowlist\n',
     '        if false\n'),
    ('an approval for auction 1 admits a bidder to every auction',
     '                .has(&Key::Approved(id, bidder.clone()))',
     '                .has(&Key::Approved(1, bidder.clone()))'),
    ('approvals are not kept live',
     '            keep(&env, &key, ttl);\n            Approved { id, bidder: b }.publish(&env);',
     '            Approved { id, bidder: b }.publish(&env);'),
    ('revoke removes a bidder who already committed',
     '            if env.storage().persistent().has(&Key::Bid(id, b.clone())) {\n                return Err(Error::AlreadyBid);\n            }\n',
     ''),
    ('the deposit floor is ignored',
     '        if deposit < a.deposit_floor {',
     '        if deposit < 1 {'),
    ('a reserve of 0 is accepted',
     '    if t.reserve < 1 {',
     '    if t.reserve < 0 {'),
    ('a forfeit of 0 is accepted',
     '    if t.forfeit_bps < 1 || t.forfeit_bps > BPS {',
     '    if t.forfeit_bps > BPS {'),
    ('a lot unit of 0 is accepted',
     '    if t.lot_unit < 1 {',
     '    if t.lot_unit < 0 {'),
    ('costs round down',
     '    let c = if r != 0 { q.checked_add(1)? } else { q };',
     '    let c = q;'),
  ('the wide multiply drops the middle carry',
     '    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);',
     '    let hi = p11 + (p01 >> 64) + (p10 >> 64);'),
  ('the wide division ignores the high half',
     '    let mut r = hi;\n',
     '    let mut r = 0;\n'),
  ('the wide division accepts a quotient that does not fit',
     '    if hi >= d {\n        return None;\n    }\n',
     ''),
  ('a cost above i128 is accepted',
     '    if c > i128::MAX as u128 {\n        return None;\n    }\n',
     ''),
  ('the book sum wraps around',
     '            units = units.and_then(|u| u.checked_add(book.get_unchecked(i).quantity));',
     '            units = units.map(|u| u.wrapping_add(book.get_unchecked(i).quantity));'),
  ('a refund can be claimed before settlement',
     '    let mut a = load_auction(env, id)?;\n    if !a.settled {\n        return Err(Error::NotSettled);\n    }\n    let mut b = load_bid(env, id, bidder)?;\n    if b.refund_claimed {',
     '    let mut a = load_auction(env, id)?;\n    let mut b = load_bid(env, id, bidder)?;\n    if b.refund_claimed {'),
  ('units can be claimed before settlement',
     '    let mut a = load_auction(env, id)?;\n    if !a.settled {\n        return Err(Error::NotSettled);\n    }\n    let mut b = load_bid(env, id, bidder)?;\n    if b.units_claimed {',
     '    let mut a = load_auction(env, id)?;\n    let mut b = load_bid(env, id, bidder)?;\n    if b.units_claimed {'),
    ('proceeds are computed on the total, not per winner',
     '            proceeds += cost(e.filled, price, a.terms.lot_unit).unwrap();',
     '            proceeds += e.filled * price / a.terms.lot_unit;'),
    ('the book drops a bid that can still set the price',
     '        if units.map_or(true, |u| u > supply) {',
     '        if units.map_or(true, |u| u >= supply) {'),
    ('the book never drops a bid',
     '            book.pop_back();\n',
     '            break;\n'),
    ('storage TTL is never extended',
     '    env.storage().persistent().extend_ttl(key, ttl, slack(env, ttl));\n',
     ''),
    ('fee-taking tokens are accepted',
     '    if t.balance(&me) - before != amount {',
     '    if false {'),
    ("a reveal does not release the bid's forfeit",
     '        a.sealed_forfeit -= forfeit_of(b.deposit, a.terms.forfeit_bps);\n',
     ''),
    ("a refund does not reduce the auction's account",
     '    a.owed_pay -= refund;\n',
     ''),
    ('the window bound ignores the maximum TTL',
     '        || windows > env.storage().max_ttl() as u64\n',
     ''),
    ('create does not require authorization',
     '    pub fn create(env: Env, seller: Address, terms: Terms) -> Result<u64, Error> {\n        seller.require_auth();\n',
     '    pub fn create(env: Env, seller: Address, terms: Terms) -> Result<u64, Error> {\n'),
    ('approve does not require authorization',
     '    pub fn approve(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {\n        let a = load_auction(&env, id)?;\n        a.seller.require_auth();\n',
     '    pub fn approve(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {\n        let a = load_auction(&env, id)?;\n'),
    ('revoke does not require authorization',
     '    pub fn revoke(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {\n        let a = load_auction(&env, id)?;\n        a.seller.require_auth();\n',
     '    pub fn revoke(env: Env, id: u64, bidders: Vec<Address>) -> Result<(), Error> {\n        let a = load_auction(&env, id)?;\n'),
    ('commit does not require authorization',
     '        deposit: i128,\n    ) -> Result<(), Error> {\n        bidder.require_auth();\n',
     '        deposit: i128,\n    ) -> Result<(), Error> {\n'),
    ('reveal does not require authorization',
     '        salt: BytesN<32>,\n    ) -> Result<(), Error> {\n        bidder.require_auth();\n',
     '        salt: BytesN<32>,\n    ) -> Result<(), Error> {\n'),
    ('claim_refund does not require authorization',
     '    pub fn claim_refund(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {\n        bidder.require_auth();\n',
     '    pub fn claim_refund(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {\n'),
    ('claim_units does not require authorization',
     '    pub fn claim_units(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {\n        bidder.require_auth();\n',
     '    pub fn claim_units(env: Env, id: u64, bidder: Address) -> Result<i128, Error> {\n'),
    ('claim does not require authorization',
     '    pub fn claim(env: Env, id: u64, bidder: Address) -> Result<(i128, i128), Error> {\n        bidder.require_auth();\n',
     '    pub fn claim(env: Env, id: u64, bidder: Address) -> Result<(i128, i128), Error> {\n'),
    ('claim_seller does not require authorization',
     '    pub fn claim_seller(env: Env, id: u64) -> Result<(i128, i128), Error> {\n        let mut a = load_auction(&env, id)?;\n        a.seller.require_auth();\n',
     '    pub fn claim_seller(env: Env, id: u64) -> Result<(i128, i128), Error> {\n        let mut a = load_auction(&env, id)?;\n'),
]


def main() -> int:
    root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(root, "target"))
    env = dict(os.environ, CARGO_TARGET_DIR=target)
    # The 300-bidder capacity test dominates run time; 130 bidders still fill
    # the 100-bid book.
    env.setdefault("TB_BIDDERS", "130")
    bad = 0
    for name, old, new in MUTANTS:
        scratch = tempfile.mkdtemp(prefix="tb-mut-")
        ws = os.path.join(scratch, "ws")
        shutil.copytree(root, ws, ignore=shutil.ignore_patterns("target", ".git", "demo-output", "node_modules"))
        path = os.path.join(ws, LIB)
        with open(path) as f:
            text = f.read()
        n = text.count(old)
        if n != 1:
            print(f"SETUP     {name}: pattern found {n} times", flush=True)
            bad += 1
            shutil.rmtree(scratch)
            continue
        with open(path, "w") as f:
            f.write(text.replace(old, new))
        res = subprocess.run(["cargo", "test"], cwd=ws, env=env,
                             capture_output=True, text=True)
        out = res.stdout + res.stderr
        if "could not compile" in out:
            print(f"BROKEN    {name}: the mutant does not compile", flush=True)
            bad += 1
        elif res.returncode == 0:
            print(f"SURVIVED  {name}", flush=True)
            bad += 1
        elif re.search(r"test result: FAILED\. \d+ passed; [1-9]\d* failed", out):
            failed = sorted(set(re.findall(r"^    ([a-z_]+(?:::[a-z_0-9]+)+)$", out, re.M)))
            print(f"killed    {name}  ({', '.join(failed)})", flush=True)
        else:
            print(f"ERROR     {name}: cargo test failed without a failing test", flush=True)
            print(out[-2000:], flush=True)
            bad += 1
        shutil.rmtree(scratch)
    print(f"{len(MUTANTS) - bad} of {len(MUTANTS)} mutants killed")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
