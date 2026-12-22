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
    ("winners pay the reserve, losing bids never set the price",
     "            price = b.price;\n", "            price = reserve;\n"),
    ("bids below the reserve can win",
     "if !b.revealed || b.price < reserve {", "if !b.revealed {"),
    ("a tie goes to the later bid",
     ".price < b.price {", ".price <= b.price {"),
    ("unrevealed deposits are kept",
     "            add_credit(&env, &b.bidder, &a.pay_token, b.deposit - b.filled * price);\n",
     "            if b.revealed {\n                add_credit(&env, &b.bidder, &a.pay_token, b.deposit - b.filled * price);\n            }\n"),
    ("a reveal may cost more than the deposit",
     "Some(cost) if cost <= b.deposit => {}", "Some(_) => {}"),
    ("the seller may bid",
     "        if bidder == a.seller {\n            return Err(Error::SellerBid);\n        }\n", ""),
    ("the commit window is one ledger longer",
     "} else if now <= a.commit_end {", "} else if now <= a.commit_end + 1 {"),
    ("settled check removed",
     "        if a.settled {\n            return Err(Error::Settled);\n        }\n", ""),
    ("withdraw does not clear the credit",
     "        set_i128(&env, &key, 0);\n", ""),
    ("the commitment leaves out the bidder",
     "    pre.extend_from_slice(&buf[..n]);\n", ""),
    ("unsold units are not returned to the seller",
     "        add_credit(&env, &a.seller, &a.lot_token, a.supply - sold);\n", ""),
    ("the marginal bid gets its full quantity",
     "let take = if b.quantity < remaining { b.quantity } else { remaining };", "let take = b.quantity;"),
    ("withdraw does not reduce what is owed",
     "        add_owed(&env, &token, -amount);\n", ""),
]


def main() -> int:
    root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(root, "target"))
    env = dict(os.environ, CARGO_TARGET_DIR=target)
    bad = 0
    for name, old, new in MUTANTS:
        scratch = tempfile.mkdtemp(prefix="tb-mut-")
        ws = os.path.join(scratch, "ws")
        shutil.copytree(root, ws, ignore=shutil.ignore_patterns("target", ".git", "demo-output"))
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
