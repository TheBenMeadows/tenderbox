#!/usr/bin/env bash
# Prints the Tenderbox commitment for a bid, computed locally.
#
#   scripts/commitment.sh <auction id> <bidder address> <quantity> <price> <salt, 64 hex chars>
#
# Preimage: id as 8 bytes big-endian, the bidder's address as ASCII, quantity
# and price as 16 bytes big-endian each, then the 32-byte salt. The digest is
# SHA-256. Needs bash, printf, xxd and sha256sum (or shasum on macOS).
set -euo pipefail

if [ $# -ne 5 ]; then
  echo "usage: $0 <auction id> <bidder address> <quantity> <price> <salt hex>" >&2
  exit 2
fi
id=$1 bidder=$2 qty=$3 price=$4 salt=$5

for n in "$id" "$qty" "$price"; do
  [[ $n =~ ^[0-9]+$ ]] || { echo "not a non-negative integer: $n" >&2; exit 2; }
  # printf handles 64-bit values; larger amounts are not supported here.
  [ ${#n} -le 18 ] || { echo "value too large for this helper: $n" >&2; exit 2; }
done
[[ $salt =~ ^[0-9a-fA-F]{64}$ ]] || { echo "salt must be 64 hex characters" >&2; exit 2; }

hexpre=$(printf '%016x' "$id")$(printf '%s' "$bidder" | xxd -p | tr -d '\n')$(printf '%032x' "$qty")$(printf '%032x' "$price")$salt

if command -v sha256sum > /dev/null; then
  printf '%s' "$hexpre" | xxd -r -p | sha256sum | cut -d' ' -f1
else
  printf '%s' "$hexpre" | xxd -r -p | shasum -a 256 | cut -d' ' -f1
fi
