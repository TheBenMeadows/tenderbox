//! Authorization. Each entry point is called once with every authorization
//! recorded, and the test checks which address had to authorize which
//! function; then it is called with only a wrong address's authorization
//! mocked, and the call must fail.
extern crate std;

use crate::test::World;
use soroban_sdk::{
    testutils::{AuthorizedFunction, MockAuth, MockAuthInvoke},
    Address, IntoVal, Symbol, Val, Vec,
};

/// The only root authorization of the last call was `who` authorizing
/// `name` on the Tenderbox contract.
fn assert_root_auth(w: &World, who: &Address, name: &str) {
    let auths = w.env.auths();
    assert_eq!(auths.len(), 1, "{name}: expected one authorizer, got {auths:?}");
    assert_eq!(&auths[0].0, who, "{name}: wrong authorizer");
    match &auths[0].1.function {
        AuthorizedFunction::Contract((c, f, _)) => {
            assert_eq!(c, &w.tb.address, "{name}: wrong contract");
            assert_eq!(f, &Symbol::new(&w.env, name), "{name}: wrong function");
        }
        other => panic!("{name}: unexpected {other:?}"),
    }
}

/// Mocks only `who` authorizing `name(args)` on Tenderbox, with no
/// sub-invocations, so any other address's `require_auth` fails.
fn only<'a>(w: &World<'a>, who: &Address, name: &'static str, args: Vec<Val>) {
    w.env.mock_auths(&[MockAuth {
        address: who,
        invoke: &MockAuthInvoke {
            contract: &w.tb.address,
            fn_name: name,
            args,
            sub_invokes: &[],
        },
    }]);
}

#[test]
fn every_entry_point_checks_the_right_address() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let alice = w.actor(0, 1_000);
    let mallory = w.actor(5, 1_000);
    let mut terms = w.terms(5, 1, 3, 2);
    terms.allowlist = true;

    // create: the seller authorizes.
    let id = w.tb.create(&seller, &terms);
    assert_root_auth(&w, &seller, "create");
    only(&w, &mallory, "create", (seller.clone(), terms.clone()).into_val(&w.env));
    assert!(w.tb.try_create(&seller, &terms).is_err());
    w.env.mock_all_auths();

    // approve: only the auction's seller.
    let list = Vec::from_array(&w.env, [alice.clone(), mallory.clone()]);
    w.tb.approve(&id, &list);
    assert_root_auth(&w, &seller, "approve");
    only(&w, &mallory, "approve", (id, list.clone()).into_val(&w.env));
    assert!(w.tb.try_approve(&id, &list).is_err());
    w.env.mock_all_auths();

    // revoke: only the auction's seller.
    let gone = Vec::from_array(&w.env, [mallory.clone()]);
    only(&w, &mallory, "revoke", (id, gone.clone()).into_val(&w.env));
    assert!(w.tb.try_revoke(&id, &gone).is_err());
    assert!(w.tb.approved(&id, &mallory));
    w.env.mock_all_auths();
    w.tb.revoke(&id, &gone);
    assert_root_auth(&w, &seller, "revoke");

    // commit: the bidder.
    let c = w.tb.commitment(&id, &alice, &2, &5, &w.salt(1));
    only(&w, &mallory, "commit", (id, alice.clone(), c.clone(), 10i128).into_val(&w.env));
    assert!(w.tb.try_commit(&id, &alice, &c, &10).is_err());
    w.env.mock_all_auths();
    w.tb.commit(&id, &alice, &c, &10);
    assert_root_auth(&w, &alice, "commit");

    // reveal: the bidder, not someone who learned the salt.
    w.advance(4);
    only(&w, &mallory, "reveal", (id, alice.clone(), 2i128, 5i128, w.salt(1)).into_val(&w.env));
    assert!(w.tb.try_reveal(&id, &alice, &2, &5, &w.salt(1)).is_err());
    assert!(!w.tb.bid(&id, &alice).revealed);
    w.env.mock_all_auths();
    w.tb.reveal(&id, &alice, &2, &5, &w.salt(1));
    assert_root_auth(&w, &alice, "reveal");

    // settle: anyone, no authorization at all.
    w.advance(3);
    w.env.mock_auths(&[]);
    w.tb.settle(&id);
    assert_eq!(w.env.auths().len(), 0);

    // claim, claim_units, claim_refund: only the bidder can collect its own
    // payout.
    only(&w, &mallory, "claim", (id, alice.clone()).into_val(&w.env));
    assert!(w.tb.try_claim(&id, &alice).is_err());
    only(&w, &mallory, "claim_units", (id, alice.clone()).into_val(&w.env));
    assert!(w.tb.try_claim_units(&id, &alice).is_err());
    only(&w, &mallory, "claim_refund", (id, alice.clone()).into_val(&w.env));
    assert!(w.tb.try_claim_refund(&id, &alice).is_err());
    let b = w.tb.bid(&id, &alice);
    assert!(!b.units_claimed && !b.refund_claimed);
    w.env.mock_all_auths();
    assert_eq!(w.tb.claim_units(&id, &alice), 2);
    assert_root_auth(&w, &alice, "claim_units");
    assert_eq!(w.tb.claim_refund(&id, &alice), 8);
    assert_root_auth(&w, &alice, "claim_refund");

    // claim_seller: only the seller.
    only(&w, &mallory, "claim_seller", (id,).into_val(&w.env));
    assert!(w.tb.try_claim_seller(&id).is_err());
    assert!(!w.tb.auction(&id).seller_claimed);
    w.env.mock_all_auths();
    assert_eq!(w.tb.claim_seller(&id), (3, 2));
    assert_root_auth(&w, &seller, "claim_seller");
}

#[test]
fn combined_claim_checks_the_bidder() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let alice = w.actor(0, 1_000);
    let mallory = w.actor(0, 1_000);
    let id = w.tb.create(&seller, &w.terms(5, 1, 3, 2));
    w.bid(id, &alice, 2, 5, 10, 1);
    w.advance(4);
    w.tb.reveal(&id, &alice, &2, &5, &w.salt(1));
    w.advance(3);
    w.tb.settle(&id);
    only(&w, &mallory, "claim", (id, alice.clone()).into_val(&w.env));
    assert!(w.tb.try_claim(&id, &alice).is_err());
    w.env.mock_all_auths();
    assert_eq!(w.tb.claim(&id, &alice), (2, 8));
    assert_root_auth(&w, &alice, "claim");
}

/// With no authorization mocked at all, every state-changing call except
/// settle is refused.
#[test]
fn calls_without_any_authorization_fail() {
    let w = World::new();
    let seller = w.actor(5, 0);
    let alice = w.actor(0, 1_000);
    let terms = w.terms(5, 1, 3, 2);
    let id = w.tb.create(&seller, &terms);
    let c = w.tb.commitment(&id, &alice, &1, &5, &w.salt(1));
    w.env.mock_auths(&[]);
    assert!(w.tb.try_create(&seller, &terms).is_err());
    assert!(w.tb.try_commit(&id, &alice, &c, &5).is_err());
    w.env.mock_all_auths();
    w.tb.commit(&id, &alice, &c, &5);
    w.advance(4);
    w.env.mock_auths(&[]);
    assert!(w.tb.try_reveal(&id, &alice, &1, &5, &w.salt(1)).is_err());
    w.env.mock_all_auths();
    w.tb.reveal(&id, &alice, &1, &5, &w.salt(1));
    w.advance(3);
    w.env.mock_auths(&[]);
    w.tb.settle(&id);
    assert!(w.tb.try_claim(&id, &alice).is_err());
    assert!(w.tb.try_claim_units(&id, &alice).is_err());
    assert!(w.tb.try_claim_refund(&id, &alice).is_err());
    assert!(w.tb.try_claim_seller(&id).is_err());
}
