#!/usr/bin/env bash
# Runs one full Tenderbox auction of a regulated test asset on Stellar testnet.
#
# Creates six throwaway identities funded by friendbot (deployer, seller,
# alice, bob, carol, dave). The seller issues TBILL with AUTH_REQUIRED set, so only
# accounts the issuer authorizes can hold it, and authorizes alice, bob and
# carol. It deploys the contract, authorizes the contract to hold TBILL, and
# opens an auction for 10 TBILL paid in testnet XLM with an allowlist of the
# same three buyers and a 50 percent forfeit on bids that are never revealed:
#   dave, who is not approved, tries to commit and is refused,
#   alice bids 6 TBILL at 3 XLM each and reveals,
#   bob bids 6 TBILL at 2 XLM each and reveals,
#   carol bids 2 TBILL at 5 XLM each with a 10 XLM deposit and never reveals.
# Expected result: alice gets 6 TBILL and 13 of her 25 XLM back, bob gets
# 4 TBILL and 4 of his 12 XLM back (both pay 2 XLM per TBILL, the highest
# price that lost a unit), carol gets 5 of her 10 XLM back and 5 XLM stays
# locked, and the seller gets 20 XLM. The script checks every one of these
# amounts on chain and exits non-zero if any differs.
#
# Keys are kept outside the repository in $TENDERBOX_CONFIG_DIR (default
# ~/.config/tenderbox-demo). Testnet only. A log of every transaction goes to
# demo-output/ in the repository root.
set -euo pipefail

NETWORK=testnet
RPC=${TENDERBOX_RPC:-https://soroban-testnet.stellar.org}
CFG=${TENDERBOX_CONFIG_DIR:-$HOME/.config/tenderbox-demo}
COMMIT_LEDGERS=${COMMIT_LEDGERS:-30}
REVEAL_LEDGERS=${REVEAL_LEDGERS:-16}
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

# Runs a command, records its transaction hashes under a label, prints stdout.
tx() {
  local label=$1; shift
  local out err
  err=$(mktemp)
  if ! out=$("$@" 2> "$err"); then
    cat "$err" >&2
    rm -f "$err"
    echo "failed: $label" >&2
    exit 1
  fi
  cat "$err" >> "$LOG"
  # The CLI logs "Signing transaction: <hash>" for each transaction it sends.
  local hash
  for hash in $(grep -oE 'Signing (fee bump )?transaction: [0-9a-f]{64}' "$err" | grep -oE '[0-9a-f]{64}' || true); do
    printf '%s\t%s\thttps://stellar.expert/explorer/testnet/tx/%s\n' "$label" "$hash" "$hash" >> "$TXS"
  done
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
    printf '   ok    %-34s %s\n' "$1" "$got" | tee -a "$LOG"
  else
    printf '   WRONG %-34s got %s, want %s\n' "$1" "$got" "$want" | tee -a "$LOG"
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

say "identities (friendbot-funded, stored in $CFG)"
for who in deployer seller alice bob carol dave; do
  if st keys public-key "$who" > /dev/null 2>&1; then
    st keys fund "$who" --network "$NETWORK" >> "$LOG" 2>&1 || true
  else
    st keys generate "$who" --network "$NETWORK" --fund >> "$LOG" 2>&1
  fi
  printf '   %-6s %s\n' "$who" "$(st keys public-key "$who")" | tee -a "$LOG"
done
SELLER=$(st keys public-key seller)
addr() { st keys public-key "$1"; }

say "regulated asset: TBILL with AUTH_REQUIRED, issued by the seller"
ASSET="TBILL:$SELLER"
tx "seller sets AUTH_REQUIRED" st tx new set-options --source-account seller --set-required --network "$NETWORK" > /dev/null
for who in alice bob carol dave; do
  tx "$who trustline TBILL" st tx new change-trust --source-account "$who" --line "$ASSET" --network "$NETWORK" > /dev/null
done
for who in alice bob carol; do
  tx "issuer authorizes $who" st tx new set-trustline-flags --source-account seller --trustor "$(addr $who)" \
    --asset "$ASSET" --set-authorize --network "$NETWORK" > /dev/null
done
LOT=$(st contract id asset --asset "$ASSET" --network "$NETWORK")
PAY=$(st contract id asset --asset native --network "$NETWORK")
if ! st contract invoke --network "$NETWORK" --source-account seller --contract-id "$LOT" --send no -- decimals > /dev/null 2>&1; then
  tx "deploy TBILL asset contract" st contract asset deploy --asset "$ASSET" --source-account seller --network "$NETWORK" > /dev/null
fi
printf '   TBILL  %s\n   XLM    %s\n' "$LOT" "$PAY" | tee -a "$LOG"

say "contract"
if [ ! -f "$WASM" ]; then
  (cd "$ROOT" && stellar contract build) >> "$LOG" 2>&1
fi
# Uploading the Wasm is by far the most expensive step on testnet (about
# 7,700 testnet XLM in December 2026), so a separate friendbot-funded
# identity pays for it and the seller keeps its XLM for the auction.
TB=$(tx "deploy tenderbox" st contract deploy --wasm "$WASM" --source-account deployer --network "$NETWORK")
printf '   tenderbox %s\n' "$TB" | tee -a "$LOG"
tx "issuer authorizes the contract to hold TBILL" st contract invoke --network "$NETWORK" --source-account seller \
  --contract-id "$LOT" -- set_authorized --id "$TB" --authorize true > /dev/null

UNIT=10000000 # 1 TBILL or 1 XLM in base units (7 decimals)
say "create: 10 TBILL, reserve 1 XLM, approved buyers only, 50% forfeit if not revealed"
TERMS=$(printf '{"lot_token":"%s","pay_token":"%s","supply":"%s","reserve":"1","min_quantity":"%s","min_deposit":"%s","forfeit_bps":5000,"allowlist":true,"commit_ledgers":%s,"reveal_ledgers":%s}' \
  "$LOT" "$PAY" $((10 * UNIT)) "$UNIT" "$UNIT" "$COMMIT_LEDGERS" "$REVEAL_LEDGERS")
ID=$(inv "create auction" seller create --seller seller --terms "$TERMS")
ID=${ID//\"/}
inv "approve alice, bob, carol" seller approve --id "$ID" --bidders "[\"$(addr alice)\",\"$(addr bob)\",\"$(addr carol)\"]" > /dev/null
AUCTION=$(view auction --id "$ID")
COMMIT_END=$(field "$AUCTION" commit_end)
REVEAL_END=$(field "$AUCTION" reveal_end)
printf '   auction %s: commits through ledger %s, reveals through %s\n' "$ID" "$COMMIT_END" "$REVEAL_END" | tee -a "$LOG"

# Prices are in XLM base units per TBILL base unit, so 3 means 3 XLM per TBILL.
qty()  { case $1 in alice) echo $((6 * UNIT));; bob) echo $((6 * UNIT));; *) echo $((2 * UNIT));; esac; }
price() { case $1 in alice) echo 3;; bob) echo 2;; *) echo 5;; esac; }
dep()  { case $1 in alice) echo $((25 * UNIT));; bob) echo $((12 * UNIT));; *) echo $((10 * UNIT));; esac; }
SALT_alice=$(salt); SALT_bob=$(salt); SALT_carol=$(salt); SALT_dave=$(salt)
saltof() { eval "echo \$SALT_$1"; }
commitment_of() { "$ROOT/scripts/commitment.sh" "$ID" "$(addr "$1")" "$(qty "$1")" "$(price "$1")" "$(saltof "$1")"; }

say "dave is not on the allowlist: his commit must be refused"
if out=$(st contract invoke --network "$NETWORK" --source-account dave --contract-id "$TB" -- commit --id "$ID" \
    --bidder dave --commitment "$(commitment_of dave)" --deposit "$(dep dave)" 2>&1); then
  expect "dave's commit is refused" "accepted" "refused"
else
  if printf '%s' "$out" | grep -q 'Error(Contract, #21)'; then
    expect "dave's commit is refused" "NotApproved" "NotApproved"
  else
    expect "dave's commit is refused" "other error" "NotApproved"
  fi
fi

say "commit: sealed bids with deposits"
for who in alice bob carol; do
  c=$(commitment_of "$who")
  inv "$who commit" "$who" commit --id "$ID" --bidder "$who" --commitment "$c" --deposit "$(dep "$who")" > /dev/null
  printf '   %-5s deposit %s XLM, commitment %s\n' "$who" "$(( $(dep "$who") / UNIT ))" "$c" | tee -a "$LOG"
done

say "waiting for the reveal window"
wait_past "$COMMIT_END"

say "reveal: alice and bob (carol stays sealed)"
for who in alice bob; do
  inv "$who reveal" "$who" reveal --id "$ID" --bidder "$who" --quantity "$(qty "$who")" --price "$(price "$who")" --salt "$(saltof "$who")" > /dev/null
  printf '   %-5s %s TBILL at %s XLM each\n' "$who" "$(( $(qty "$who") / UNIT ))" "$(price "$who")" | tee -a "$LOG"
done

say "waiting for the reveal window to close"
wait_past "$REVEAL_END"

say "settle (called by dave; anyone may settle)"
inv "settle" dave settle --id "$ID" > /dev/null
AUCTION=$(view auction --id "$ID")
printf '%s\n' "$AUCTION" >> "$LOG"
view book --id "$ID" >> "$LOG"
expect "units sold" "$(field "$AUCTION" sold)" $((10 * UNIT))
expect "clearing price (XLM per TBILL)" "$(field "$AUCTION" price)" 2

say "claims: each return value is [TBILL paid, XLM paid] in base units"
for who in alice bob carol; do
  before=$(balance "$LOT" "$(addr "$who")")
  got=$(inv "$who claim" "$who" claim --id "$ID" --bidder "$who")
  after=$(balance "$LOT" "$(addr "$who")")
  case $who in
    alice) want="[$((6 * UNIT)),$((13 * UNIT))]"; lot=$((6 * UNIT));;
    bob)   want="[$((4 * UNIT)),$((4 * UNIT))]";  lot=$((4 * UNIT));;
    carol) want="[0,$((5 * UNIT))]";              lot=0;;
  esac
  expect "$who claim" "$got" "$want"
  expect "$who TBILL balance change" "$((after - before))" "$lot"
done
got=$(inv "seller claim" seller claim_seller --id "$ID")
expect "seller claim" "$got" "[0,$((20 * UNIT))]"

say "the contract ends owing nothing; carol's forfeit stays locked"
expect "owed TBILL" "$(view owed --token "$LOT")" 0
expect "owed XLM" "$(view owed --token "$PAY")" 0
expect "locked XLM" "$(view locked --token "$PAY")" $((5 * UNIT))
expect "contract TBILL balance" "$(balance "$LOT" "$TB")" 0
expect "contract XLM balance" "$(balance "$PAY" "$TB")" $((5 * UNIT))

say "transactions"
tee -a "$LOG" < "$TXS"
printf '\ncontract %s\nlog %s\n' "$TB" "$LOG"
if [ "$FAILS" = 0 ]; then
  echo "RESULT: OK - every payout, the clearing price and the final balances match"
else
  echo "RESULT: MISMATCH - $FAILS check(s) failed, see $LOG" >&2
  exit 1
fi
