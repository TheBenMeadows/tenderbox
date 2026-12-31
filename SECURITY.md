# Security

## Report a vulnerability

Report a vulnerability privately through GitHub: open the repository's Security tab and click "Report a vulnerability". The report is visible only to the maintainers. Do not open a public issue for a vulnerability.

In scope: the Soroban contract (`contracts/tenderbox/`), the web page and its client code (`web/index.html`, `web/tenderbox.js`) and the scripts in `scripts/`. The contract is deployed on Stellar testnet only.

## Checks that run

- **scorecard** (`.github/workflows/scorecard.yml`, weekly and on push to main): the OpenSSF Scorecard checks, with results on the Security tab.
- **CodeQL** code scanning, turned on in the repository settings.
- **Dependabot** (`.github/dependabot.yml`): weekly update pull requests for `Cargo.lock`, `web/package-lock.json` and the actions, 7 days after each release.

The contract tests (`cargo test`), the mutant run (`scripts/mutate.py`) and the web checks (`web/test*.mjs`) run by hand, not in CI; the README's Tests section gives the last results.

Dependabot does not raise alerts for advisories that exist only in the RustSec database. `Cargo.lock` and `web/package-lock.json` are checked with osv-scanner; the last check, on 2026-12-31, found the four advisories below and nothing else.

## Known, accepted risks

Every crate below reaches the build only through `soroban-env-host`, the Soroban host that `soroban-sdk` links into native builds for the tests. None of them is in the contract's wasm build (`cargo tree --target wasm32v1-none -e normal -i <crate>` finds no path), so the deployed contract does not contain them; on the network the host is the validators' build, not this repository's.

- **curve25519-dalek 4.1.3, RUSTSEC-2026-0620** (wrong results from scalar multiplication on the AVX-512 backend). Fixed in 4.1.4, released 2026-12-26; `Cargo.lock` moves to it once that release is 7 days old (from 2027-01-03), the minimum age this repository waits for any dependency. Until then: in 4.1.3 the AVX-512 backend is only selected in a nightly build on a CPU with `avx512ifma` and `avx512vl`, and this repository builds on stable Rust.
- **crypto-bigint 0.5.5, RUSTSEC-2026-0387** (timing variation in operations meant to be constant-time). Fixed only in the 0.7 series. It comes in through `elliptic-curve` 0.13, which `k256` and `p256` 0.13 use, and `soroban-env-host` pins those at 0.13 in its latest release (30.0.1) and on its main branch (31.0.0). It cannot be raised here without a new `soroban-env-host`. The tests run the host on public test keys and inputs, so there is no secret for a timing channel to leak.
- **paste 1.0.15, RUSTSEC-2024-0436** (unmaintained, no fixed release). A compile-time macro crate used by `ark-ff` under `soroban-env-host`; it runs only during the build.
- **chrono 0.4.46, RUSTSEC-2026-0543** (unmaintained, no fixed release). Listed in `Cargo.lock` through an optional feature of `serde_with`; `cargo tree --target all` finds no path to it, so it is not compiled.
