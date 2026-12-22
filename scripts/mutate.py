#!/usr/bin/env python3
"""Mutation check for the Tenderbox tests.

For each mutant: copy the workspace to a scratch directory, plant one
deliberate bug in contracts/tenderbox/src/lib.rs, and run `cargo test`. A
mutant the tests still pass on is a hole in the suite. Exits 1 if any mutant
survives or a pattern is not found exactly once.

Usage: python3 scripts/mutate.py        (from the repository root)
"""
import os
import shutil
import subprocess
import sys
import tempfile

LIB = "contracts/tenderbox/src/lib.rs"

MUTANTS = [
    ("losing bids never set the price",
     "            price = e.price;\n", "            price = reserve;\n"),
    ("bids below the reserve enter the book",
     "        if price >= a.terms.reserve {\n", "        if price >= 1 {\n"),
    ("a tie goes to the later commit",
     "(above.price == e.price && above.seq < e.seq)", "(above.price == e.price && above.seq > e.seq)"),
    ("sealed bids forfeit nothing",
     "            refund -= forfeit_of(b.deposit, a.terms.forfeit_bps);\n", ""),
    ("forfeits go to the seller",
     "        let proceeds = a.sold * a.price;\n", "        let proceeds = a.sold * a.price + a.sealed_forfeit;\n"),
    ("a reveal may cost more than the deposit",
     "Some(cost) if cost <= b.deposit => {}", "Some(_) => {}"),
    ("the seller may bid",
     "        if bidder == a.seller {\n            return Err(Error::SellerBid);\n        }\n", ""),
    ("the commit window is one ledger longer",
     "} else if now <= a.commit_end {", "} else if now <= a.commit_end + 1 {"),
    ("an auction can be settled twice",
     "        if a.settled {\n            return Err(Error::Settled);\n        }\n", ""),
    ("a bid can be claimed twice",
     "        if b.claimed {\n            return Err(Error::Claimed);\n        }\n", ""),
    ("the commitment leaves out the bidder",
     "    pre.extend_from_slice(&buf[..n]);\n", ""),
    ("unsold units are not returned to the seller",
     "        let unsold = a.terms.supply - a.sold;\n", "        let unsold = 0;\n"),
    ("the marginal bid gets its full quantity",
     "let take = if e.quantity < remaining { e.quantity } else { remaining };", "let take = e.quantity;"),
    ("the allowlist is ignored",
     "        if a.terms.allowlist\n", "        if false\n"),
    ("the deposit floor is ignored",
     "        if deposit < a.deposit_floor {", "        if deposit < 1 {"),
    ("a reserve of 0 is accepted",
     "    if t.reserve < 1 {", "    if t.reserve < 0 {"),
    ("the book drops a bid that can still set the price",
     "        if units > supply {", "        if units >= supply {"),
    ("the book never drops a bid",
     "            book.pop_back();\n", "            break;\n"),
    ("storage TTL is never extended",
     "    env.storage().persistent().extend_ttl(key, ttl, slack(env, ttl));\n", ""),
    ("fee-taking tokens are accepted",
     "    if t.balance(&me) - before != amount {", "    if false {"),
    ("a reveal does not release the bid's forfeit",
     "        a.sealed_forfeit -= forfeit_of(b.deposit, a.terms.forfeit_bps);\n", ""),
    ("a claim does not reduce the auction's account",
     "        a.owed_pay -= refund;\n", ""),
    ("create does not require the seller's authorization",
     "        seller.require_auth();\n        let floor", "        let floor"),
    ("approve does not require the seller's authorization",
     "        a.seller.require_auth();\n        if !a.terms.allowlist", "        if !a.terms.allowlist"),
    ("commit does not require the bidder's authorization",
     "        bidder.require_auth();\n        let mut a = load_auction(&env, id)?;\n        if phase_of(&env, &a) != Phase::Commit",
     "        let mut a = load_auction(&env, id)?;\n        if phase_of(&env, &a) != Phase::Commit"),
    ("reveal does not require the bidder's authorization",
     "        bidder.require_auth();\n        let mut a = load_auction(&env, id)?;\n        if phase_of(&env, &a) != Phase::Reveal",
     "        let mut a = load_auction(&env, id)?;\n        if phase_of(&env, &a) != Phase::Reveal"),
    ("claim does not require the bidder's authorization",
     "        bidder.require_auth();\n        let mut a = load_auction(&env, id)?;\n        if !a.settled {",
     "        let mut a = load_auction(&env, id)?;\n        if !a.settled {"),
    ("claim_seller does not require the seller's authorization",
     "        a.seller.require_auth();\n        if !a.settled {", "        if !a.settled {"),
]


def main() -> int:
    root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(root, "target"))
    env = dict(os.environ, CARGO_TARGET_DIR=target)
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
        res = subprocess.run(["cargo", "test", "--quiet"], cwd=ws, env=env,
                             capture_output=True, text=True)
        if "could not compile" in res.stderr:
            print(f"BROKEN    {name}: the mutant does not compile", flush=True)
            bad += 1
        elif res.returncode == 0:
            print(f"SURVIVED  {name}", flush=True)
            bad += 1
        else:
            print(f"killed    {name}", flush=True)
        shutil.rmtree(scratch)
    print(f"{len(MUTANTS) - bad} of {len(MUTANTS)} mutants killed")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
