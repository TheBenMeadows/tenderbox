#!/usr/bin/env bash
# Runs a Tenderbox bill sale on Stellar testnet and checks every payout.
#
# Identities (throwaway, funded by friendbot): deployer, dollar, seller,
# alice, bob, carol, erin, dave.
#
# - dollar issues TUSD, a test dollar, and pays each buyer 100,000 TUSD.
# - seller issues TBILL, a tokenized bill with a face value of 1 TUSD, with
#   AUTH_REQUIRED set, and authorizes alice, bob, carol and erin to hold it.
# - deployer uploads and deploys the contract; the seller authorizes the
#   contract to hold TBILL.
# - Auction 1 sells 100,000 TBILL for TUSD at one discount price, to
#   approved buyers only, reserve 0.97, minimum bid 2,000 TBILL, 20 percent
#   forfeit if a bid is never revealed:
#     dave, who is not approved, tries to commit and is refused,
#     carol bids 30,000 at 0.9900, alice 60,000 at 0.9875, bob 50,000 at
#     0.9850, all revealed; erin bids 20,000 at 0.9950 with a 25,000 TUSD
#     deposit and never reveals.
#   Expected: carol gets 30,000 TBILL, alice 60,000, bob 10,000 of his
#   50,000; everyone pays 0.985 (bob's price, the highest that lost a unit).
#   Refunds: carol 450, alice 900, bob 40,150, erin 20,000 (5,000 locked).
#   The seller receives 98,500 TUSD.
# - Auction 2 is left open for viewing: dollar sells 1,000 TNOTE (a plain
#   test asset it issues) for testnet XLM, no allowlist, commits open for
#   400,000 ledgers.
#
# The script checks each amount against on-chain return values and
# balances and exits non-zero if any differs. Keys are kept outside the
# repository in $TENDERBOX_CONFIG_DIR (default ~/.config/tenderbox-demo).
# Testnet only. A log of every transaction goes to demo-output/.
set -euo pipefail

NETWORK=testnet
RPC=${TENDERBOX_RPC:-https://soroban-testnet.stellar.org}
CFG=${TENDERBOX_CONFIG_DIR:-$HOME/.config/tenderbox-demo}
COMMIT_LEDGERS=${COMMIT_LEDGERS:-36}
REVEAL_LEDGERS=${REVEAL_LEDGERS:-20}
OPEN_COMMIT_LEDGERS=${OPEN_COMMIT_LEDGERS:-400000}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=$ROOT/demo-output
WASM=$ROOT/target/wasm32v1-none/release/tenderbox.wasm
mkdir -p "$OUT" "$CFG"
RUN=$OUT/run-$(date -u +%Y%m%dT%H%M%SZ)
LOG=$RUN.log
TXS=$RUN.txs.tsv
: > "$LOG"
: > "$TXS"
FAILS=0

for tool in stellar curl od sed; do
  command -v "$tool" > /dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done

# Runs stellar with the demo's config dir, placed before any "--" so that it
# is not read as a contract function argument.
st() {
  local args=() a seen=0
  for a in "$@"; do
    if [ "$a" = "--" ] && [ $seen = 0 ]; then
      args+=(--config-dir "$CFG")
      seen=1
    fi
    args+=("$a")
  done
  [ $seen = 1 ] || args+=(--config-dir "$CFG")
  stellar "${args[@]}"
}
say() { printf '\n== %s\n' "$*" | tee -a "$LOG"; }

# Runs a command, records the hash of the transaction it sent under a label
# (the last one signed: a fee bump wraps an inner transaction), prints stdout.
tx() {
  local label=$1; shift
  local out err hash
  err=$(mktemp)
  if ! out=$("$@" 2> "$err"); then
    cat "$err" >&2
    rm -f "$err"
    echo "failed: $label" >&2
    exit 1
  fi
  cat "$err" >> "$LOG"
  hash=$(grep -oE 'Signing (fee bump )?transaction: [0-9a-f]{64}' "$err" | grep -oE '[0-9a-f]{64}' | tail -1 || true)
  if [ -n "$hash" ]; then
    printf '%s\t%s\thttps://stellar.expert/explorer/testnet/tx/%s\n' "$label" "$hash" "$hash" >> "$TXS"
  fi
  rm -f "$err"
  printf '%s\n' "$out" >> "$LOG"
  printf '%s' "$out"
}

inv() {
  local label=$1 who=$2; shift 2
  tx "$label" st contract invoke --network "$NETWORK" --source-account "$who" --contract-id "$TB" -- "$@"
}

view() {
  st contract invoke --network "$NETWORK" --source-account seller --contract-id "$TB" --send no -- "$@" 2> /dev/null
}

balance() { # token contract, address
  st contract invoke --network "$NETWORK" --source-account seller --contract-id "$1" --send no -- balance --id "$2" 2> /dev/null | tr -d '"'
}

# Compares an on-chain value with the expected one and records a failure.
expect() { # label, got, want
  local got want
  got=$(printf '%s' "$2" | tr -d '" \n')
  want=$(printf '%s' "$3" | tr -d '" \n')
  if [ "$got" = "$want" ]; then
    printf '   ok    %-36s %s\n' "$1" "$got" | tee -a "$LOG"
  else
    printf '   WRONG %-36s got %s, want %s\n' "$1" "$got" "$want" | tee -a "$LOG"
    FAILS=$((FAILS + 1))
  fi
}

latest_ledger() {
  curl -s -X POST "$RPC" -H 'Content-Type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"getLatestLedger"}' | grep -oE '"sequence":[0-9]+' | cut -d: -f2
}

wait_past() {
  local target=$1 now
  while true; do
    now=$(latest_ledger)
    [ -n "$now" ] && [ "$now" -gt "$target" ] && break
    printf '   ledger %s, waiting for %s\n' "${now:-?}" "$((target + 1))"
    sleep 5
  done
}

salt() { od -An -tx1 -N32 /dev/urandom | tr -d ' \n'; }
field() { printf '%s' "$1" | grep -oE "\"$2\":\"?[0-9]+" | grep -oE '[0-9]+$'; }
addr() { st keys public-key "$1"; }

U=10000000 # one whole token in base units (7 decimals)
BUYERS="alice bob carol erin"

say "identities (friendbot-funded, stored in $CFG)"
for who in deployer dollar seller $BUYERS dave; do
  if st keys public-key "$who" > /dev/null 2>&1; then
    st keys fund "$who" --network "$NETWORK" >> "$LOG" 2>&1 || true
  else
    st keys generate "$who" --network "$NETWORK" --fund >> "$LOG" 2>&1
  fi
  printf '   %-8s %s\n' "$who" "$(addr "$who")" | tee -a "$LOG"
done

say "test dollar: TUSD issued by dollar, 100,000 to each buyer"
TUSD="TUSD:$(addr dollar)"
for who in seller $BUYERS dave; do
  tx "$who trustline TUSD" st tx new change-trust --source-account "$who" --line "$TUSD" --network "$NETWORK" > /dev/null
done
for who in $BUYERS dave; do
  tx "dollar pays $who 100,000 TUSD" st tx new payment --source-account dollar --destination "$(addr "$who")" \
    --asset "$TUSD" --amount $((100000 * U)) --network "$NETWORK" > /dev/null
done
PAY=$(st contract id asset --asset "$TUSD" --network "$NETWORK")
if ! st contract invoke --network "$NETWORK" --source-account dollar --contract-id "$PAY" --send no -- decimals > /dev/null 2>&1; then
  tx "deploy TUSD asset contract" st contract asset deploy --asset "$TUSD" --source-account dollar --network "$NETWORK" > /dev/null
fi

say "regulated bill: TBILL with AUTH_REQUIRED, issued by the seller"
TBILL="TBILL:$(addr seller)"
tx "seller sets AUTH_REQUIRED" st tx new set-options --source-account seller --set-required --network "$NETWORK" > /dev/null
for who in $BUYERS dave; do
  tx "$who trustline TBILL" st tx new change-trust --source-account "$who" --line "$TBILL" --network "$NETWORK" > /dev/null
done
for who in $BUYERS; do
  tx "issuer authorizes $who for TBILL" st tx new set-trustline-flags --source-account seller --trustor "$(addr "$who")" \
    --asset "$TBILL" --set-authorize --network "$NETWORK" > /dev/null
done
LOT=$(st contract id asset --asset "$TBILL" --network "$NETWORK")
if ! st contract invoke --network "$NETWORK" --source-account seller --contract-id "$LOT" --send no -- decimals > /dev/null 2>&1; then
  tx "deploy TBILL asset contract" st contract asset deploy --asset "$TBILL" --source-account seller --network "$NETWORK" > /dev/null
fi
printf '   TBILL %s\n   TUSD  %s\n' "$LOT" "$PAY" | tee -a "$LOG"

say "contract (uploaded and deployed by deployer)"
if [ ! -f "$WASM" ]; then
  (cd "$ROOT" && stellar contract build) >> "$LOG" 2>&1
fi
HASH=$(tx "upload Wasm" st contract upload --wasm "$WASM" --source-account deployer --network "$NETWORK")
TB=$(tx "deploy Tenderbox" st contract deploy --wasm-hash "$HASH" --source-account deployer --network "$NETWORK")
printf '   wasm %s\n   tenderbox %s\n' "$HASH" "$TB" | tee -a "$LOG"
tx "issuer authorizes the contract for TBILL" st contract invoke --network "$NETWORK" --source-account seller \
  --contract-id "$LOT" -- set_authorized --id "$TB" --authorize true > /dev/null

say "auction 1: 100,000 TBILL, reserve 0.97 TUSD, approved buyers, 20% forfeit"
TERMS=$(printf '{"lot_token":"%s","pay_token":"%s","supply":"%s","lot_unit":"%s","reserve":"9700000","min_quantity":"%s","min_deposit":"%s","forfeit_bps":2000,"allowlist":true,"commit_ledgers":%s,"reveal_ledgers":%s}' \
  "$LOT" "$PAY" $((100000 * U)) "$U" $((2000 * U)) $((1000 * U)) "$COMMIT_LEDGERS" "$REVEAL_LEDGERS")
ID=$(inv "create auction 1" seller create --seller seller --terms "$TERMS")
ID=${ID//\"/}
inv "approve alice, bob, carol, erin" seller approve --id "$ID" \
  --bidders "[\"$(addr alice)\",\"$(addr bob)\",\"$(addr carol)\",\"$(addr erin)\"]" > /dev/null
AUCTION=$(view auction --id "$ID")
COMMIT_END=$(field "$AUCTION" commit_end)
REVEAL_END=$(field "$AUCTION" reveal_end)
printf '   auction %s: commits through ledger %s, reveals through %s\n' "$ID" "$COMMIT_END" "$REVEAL_END" | tee -a "$LOG"

# Quantities in base units; prices in TUSD base units per whole TBILL.
qty()   { case $1 in carol) echo $((30000 * U));; alice) echo $((60000 * U));; bob) echo $((50000 * U));; *) echo $((20000 * U));; esac; }
price() { case $1 in carol) echo 9900000;; alice) echo 9875000;; bob) echo 9850000;; *) echo 9950000;; esac; }
dep()   { case $1 in carol) echo $((30000 * U));; alice) echo $((60000 * U));; bob) echo $((50000 * U));; *) echo $((25000 * U));; esac; }
SALT_alice=$(salt); SALT_bob=$(salt); SALT_carol=$(salt); SALT_erin=$(salt); SALT_dave=$(salt)
saltof() { eval "echo \$SALT_$1"; }
commitment_of() { "$ROOT/scripts/commitment.sh" "$ID" "$(addr "$1")" "$(qty "$1")" "$(price "$1")" "$(saltof "$1")"; }

say "dave is not approved: his commit must be refused"
if out=$(st contract invoke --network "$NETWORK" --source-account dave --contract-id "$TB" -- commit --id "$ID" \
    --bidder dave --commitment "$(commitment_of dave)" --deposit "$(dep dave)" 2>&1); then
  expect "dave's commit is refused" "accepted" "NotApproved"
elif printf '%s' "$out" | grep -q 'Error(Contract, #21)'; then
  expect "dave's commit is refused" "NotApproved" "NotApproved"
else
  expect "dave's commit is refused" "other error" "NotApproved"
fi

say "commit: sealed bids with deposits"
for who in carol alice bob erin; do
  c=$(commitment_of "$who")
  inv "$who commits" "$who" commit --id "$ID" --bidder "$who" --commitment "$c" --deposit "$(dep "$who")" > /dev/null
  printf '   %-5s deposit %s TUSD, commitment %s\n' "$who" "$(( $(dep "$who") / U ))" "$c" | tee -a "$LOG"
done

say "waiting for the reveal window"
wait_past "$COMMIT_END"

say "reveal: carol, alice and bob (erin stays sealed)"
for who in carol alice bob; do
  inv "$who reveals" "$who" reveal --id "$ID" --bidder "$who" --quantity "$(qty "$who")" --price "$(price "$who")" --salt "$(saltof "$who")" > /dev/null
  printf '   %-5s %s TBILL at %s TUSD base units per TBILL\n' "$who" "$(( $(qty "$who") / U ))" "$(price "$who")" | tee -a "$LOG"
done

say "waiting for the reveal window to close"
wait_past "$REVEAL_END"

say "settle (called by dave; anyone may settle)"
inv "settle auction 1" dave settle --id "$ID" > /dev/null
AUCTION=$(view auction --id "$ID")
printf '%s\n' "$AUCTION" >> "$LOG"
view book --id "$ID" >> "$LOG"
expect "TBILL sold" "$(field "$AUCTION" sold)" $((100000 * U))
expect "clearing price (TUSD per TBILL x 1e7)" "$(field "$AUCTION" price)" 9850000
expect "seller proceeds" "$(field "$AUCTION" proceeds)" $((98500 * U))

say "claims: units and refunds are separate calls"
for who in carol alice bob erin; do
  before=$(balance "$LOT" "$(addr "$who")")
  case $who in
    carol) units=$((30000 * U)); refund=$((450 * U));;
    alice) units=$((60000 * U)); refund=$((900 * U));;
    bob)   units=$((10000 * U)); refund=$((40150 * U));;
    erin)  units=0;              refund=$((20000 * U));;
  esac
  expect "$who refund" "$(inv "$who claims refund" "$who" claim_refund --id "$ID" --bidder "$who")" "$refund"
  expect "$who units" "$(inv "$who claims units" "$who" claim_units --id "$ID" --bidder "$who")" "$units"
  after=$(balance "$LOT" "$(addr "$who")")
  expect "$who TBILL balance change" "$((after - before))" "$units"
done
expect "seller claim [TBILL, TUSD]" "$(inv "seller claims" seller claim_seller --id "$ID")" "[0,$((98500 * U))]"
expect "auction 1 owes TUSD" "$(field "$(view auction --id "$ID")" owed_pay)" 0
expect "auction 1 owes TBILL" "$(field "$(view auction --id "$ID")" owed_lot)" 0
expect "locked TUSD (erin's forfeit)" "$(view locked --token "$PAY")" $((5000 * U))
expect "contract TUSD balance" "$(balance "$PAY" "$TB")" $((5000 * U))
expect "contract TBILL balance" "$(balance "$LOT" "$TB")" 0

# The seller's account has AUTH_REQUIRED, which applies to every asset it
# issues, so the plain TNOTE asset is issued and sold by dollar instead.
say "auction 2, left open: 1,000 TNOTE for testnet XLM, sold by dollar, no allowlist"
TNOTE="TNOTE:$(addr dollar)"
NOTE=$(st contract id asset --asset "$TNOTE" --network "$NETWORK")
XLM=$(st contract id asset --asset native --network "$NETWORK")
if ! st contract invoke --network "$NETWORK" --source-account dollar --contract-id "$NOTE" --send no -- decimals > /dev/null 2>&1; then
  tx "deploy TNOTE asset contract" st contract asset deploy --asset "$TNOTE" --source-account dollar --network "$NETWORK" > /dev/null
fi
TERMS2=$(printf '{"lot_token":"%s","pay_token":"%s","supply":"%s","lot_unit":"%s","reserve":"5000000","min_quantity":"%s","min_deposit":"%s","forfeit_bps":1000,"allowlist":false,"commit_ledgers":%s,"reveal_ledgers":50000}' \
  "$NOTE" "$XLM" $((1000 * U)) "$U" $((100 * U)) "$U" "$OPEN_COMMIT_LEDGERS")
ID2=$(inv "create auction 2 (open)" dollar create --seller dollar --terms "$TERMS2")
ID2=${ID2//\"/}
A2=$(view auction --id "$ID2")
printf '   auction %s: TNOTE %s, commits through ledger %s\n' "$ID2" "$NOTE" "$(field "$A2" commit_end)" | tee -a "$LOG"
expect "contract TNOTE balance" "$(balance "$NOTE" "$TB")" $((1000 * U))
expect "owed TNOTE" "$(view owed --token "$NOTE")" $((1000 * U))
expect "owed TUSD" "$(view owed --token "$PAY")" 0

say "transactions"
tee -a "$LOG" < "$TXS"
printf '\ncontract %s\nlog %s\n' "$TB" "$LOG"
if [ "$FAILS" = 0 ]; then
  echo "RESULT: OK - every payout, the clearing price and the final balances match"
else
  echo "RESULT: MISMATCH - $FAILS check(s) failed, see $LOG" >&2
  exit 1
fi
