#!/usr/bin/env bash
# Runs one full Tenderbox auction on Stellar testnet.
#
# Creates four throwaway identities funded by friendbot (seller, alice, bob,
# carol), issues a test asset TBOND from the seller, deploys the contract, and
# runs an auction for 10 TBOND paid in testnet XLM:
#   alice bids 6 TBOND at 3 XLM each and reveals,
#   bob bids 6 TBOND at 2 XLM each and reveals,
#   carol bids 2 TBOND at 5 XLM each and never reveals.
# Expected result: alice gets 6, bob gets 4, both pay 2 XLM per TBOND (the
# highest price that lost a unit), the seller gets 20 XLM, carol is refunded,
# and the contract ends owing and holding nothing.
#
# Keys are kept outside the repository in $TENDERBOX_CONFIG_DIR (default
# ~/.config/tenderbox-demo). Testnet only. A log of every transaction goes to
# demo-output/ in the repository root.
set -euo pipefail

NETWORK=testnet
RPC=${TENDERBOX_RPC:-https://soroban-testnet.stellar.org}
CFG=${TENDERBOX_CONFIG_DIR:-$HOME/.config/tenderbox-demo}
COMMIT_LEDGERS=${COMMIT_LEDGERS:-24}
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

for tool in stellar xxd curl; do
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

# Runs a command, records its transaction hash under a label, prints stdout.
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
  # The CLI logs "Signing transaction: <hash>" for each transaction it sends
  # (a contract deploy sends two: the Wasm upload and the deploy).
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

salt() { xxd -p -c 64 -l 32 /dev/urandom; }

say "identities (friendbot-funded, stored in $CFG)"
for who in seller alice bob carol; do
  if st keys public-key "$who" > /dev/null 2>&1; then
    st keys fund "$who" --network "$NETWORK" >> "$LOG" 2>&1 || true
  else
    st keys generate "$who" --network "$NETWORK" --fund >> "$LOG" 2>&1
  fi
  printf '   %-6s %s\n' "$who" "$(st keys public-key "$who")" | tee -a "$LOG"
done
SELLER=$(st keys public-key seller)

say "tokens"
ASSET="TBOND:$SELLER"
LOT=$(st contract id asset --asset "$ASSET" --network "$NETWORK")
PAY=$(st contract id asset --asset native --network "$NETWORK")
if ! st contract invoke --network "$NETWORK" --source-account seller --contract-id "$LOT" --send no -- decimals > /dev/null 2>&1; then
  tx "deploy TBOND asset contract" st contract asset deploy --asset "$ASSET" --source-account seller --network "$NETWORK" > /dev/null
fi
for who in alice bob carol; do
  tx "$who trustline TBOND" st tx new change-trust --source-account "$who" --line "$ASSET" --network "$NETWORK" > /dev/null
done
printf '   TBOND  %s\n   XLM    %s\n' "$LOT" "$PAY" | tee -a "$LOG"

say "contract"
if [ ! -f "$WASM" ]; then
  (cd "$ROOT" && stellar contract build) >> "$LOG" 2>&1
fi
TB=$(tx "deploy tenderbox" st contract deploy --wasm "$WASM" --source-account seller --network "$NETWORK")
printf '   tenderbox %s\n' "$TB" | tee -a "$LOG"

UNIT=10000000 # 1 TBOND or 1 XLM in base units (7 decimals)
say "create: 10 TBOND, reserve 1 XLM per TBOND"
ID=$(inv "create auction" seller create --seller seller --lot_token "$LOT" --pay_token "$PAY" \
  --supply $((10 * UNIT)) --reserve 1 --commit_ledgers "$COMMIT_LEDGERS" --reveal_ledgers "$REVEAL_LEDGERS")
ID=${ID//\"/}
AUCTION=$(view auction --id "$ID")
COMMIT_END=$(printf '%s' "$AUCTION" | grep -oE '"commit_end":[0-9]+' | cut -d: -f2)
REVEAL_END=$(printf '%s' "$AUCTION" | grep -oE '"reveal_end":[0-9]+' | cut -d: -f2)
printf '   auction %s: commits through ledger %s, reveals through %s\n' "$ID" "$COMMIT_END" "$REVEAL_END" | tee -a "$LOG"

# Prices are in XLM base units per TBOND base unit, so 3 means 3 XLM per TBOND.
qty()  { case $1 in alice) echo $((6 * UNIT));; bob) echo $((6 * UNIT));; carol) echo $((2 * UNIT));; esac; }
price() { case $1 in alice) echo 3;; bob) echo 2;; carol) echo 5;; esac; }
dep()  { case $1 in alice) echo $((25 * UNIT));; bob) echo $((12 * UNIT));; carol) echo $((10 * UNIT));; esac; }
SALT_alice=$(salt); SALT_bob=$(salt); SALT_carol=$(salt)
saltof() { eval "echo \$SALT_$1"; }

say "commit: sealed bids with deposits"
for who in alice bob carol; do
  addr=$(st keys public-key "$who")
  c=$("$ROOT/scripts/commitment.sh" "$ID" "$addr" "$(qty $who)" "$(price $who)" "$(saltof $who)")
  inv "$who commit" "$who" commit --id "$ID" --bidder "$who" --commitment "$c" --deposit "$(dep $who)" > /dev/null
  printf '   %-5s deposit %s XLM, commitment %s\n' "$who" "$(( $(dep $who) / UNIT ))" "$c" | tee -a "$LOG"
done

say "waiting for the reveal window"
wait_past "$COMMIT_END"

say "reveal: alice and bob (carol stays sealed)"
for who in alice bob; do
  inv "$who reveal" "$who" reveal --id "$ID" --bidder "$who" --quantity "$(qty $who)" --price "$(price $who)" --salt "$(saltof $who)" > /dev/null
  printf '   %-5s %s TBOND at %s XLM each\n' "$who" "$(( $(qty $who) / UNIT ))" "$(price $who)" | tee -a "$LOG"
done

say "waiting for the reveal window to close"
wait_past "$REVEAL_END"

say "settle (called by carol; anyone may settle)"
inv "settle" carol settle --id "$ID" > /dev/null
view auction --id "$ID" | tee -a "$LOG"; echo
view bids --id "$ID" >> "$LOG"

say "withdraw"
for pair in "seller $PAY" "alice $LOT" "alice $PAY" "bob $LOT" "bob $PAY" "carol $PAY"; do
  set -- $pair
  amt=$(inv "$1 withdraw $( [ "$2" = "$LOT" ] && echo TBOND || echo XLM )" "$1" withdraw --owner "$1" --token "$2")
  printf '   %-6s %-5s %s base units\n' "$1" "$( [ "$2" = "$LOT" ] && echo TBOND || echo XLM )" "${amt//\"/}" | tee -a "$LOG"
done

say "conservation check"
OWED_LOT=$(view owed --token "$LOT"); OWED_PAY=$(view owed --token "$PAY")
BAL_LOT=$(st contract invoke --network "$NETWORK" --source-account seller --contract-id "$LOT" --send no -- balance --id "$TB" 2> /dev/null)
BAL_PAY=$(st contract invoke --network "$NETWORK" --source-account seller --contract-id "$PAY" --send no -- balance --id "$TB" 2> /dev/null)
printf '   owed TBOND %s, held TBOND %s\n   owed XLM %s, held XLM %s\n' "$OWED_LOT" "$BAL_LOT" "$OWED_PAY" "$BAL_PAY" | tee -a "$LOG"

AUCTION=$(view auction --id "$ID")
SOLD=$(printf '%s' "$AUCTION" | grep -oE '"sold":"?[0-9]+' | grep -oE '[0-9]+$')
PRICE=$(printf '%s' "$AUCTION" | grep -oE '"price":"?[0-9]+' | grep -oE '[0-9]+$')
ok=1
[ "$SOLD" = "$((10 * UNIT))" ] || ok=0
[ "$PRICE" = "2" ] || ok=0
for v in "$OWED_LOT" "$OWED_PAY" "$BAL_LOT" "$BAL_PAY"; do [ "${v//\"/}" = "0" ] || ok=0; done

say "transactions"
cat "$TXS" | tee -a "$LOG"
printf '\ncontract %s\nlog %s\n' "$TB" "$LOG"
if [ $ok = 1 ]; then
  echo "RESULT: OK - sold 10 TBOND at 2 XLM each, contract owes and holds nothing"
else
  echo "RESULT: MISMATCH - see $LOG" >&2
  exit 1
fi
