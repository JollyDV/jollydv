# Contributing to JollyDV

Thank you for helping. This page says how to build JollyDV, which checks a change must pass, and the rules a change
follows. For how the parts fit together, read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) first.

## Prerequisites

You need an Ubuntu 24.04 machine and these tools:

- the Rust toolchain at the version CI pins (1.99.1, with `clippy` and `rustfmt`);
- Node 22;
- `cargo-deny`, `shellcheck` and `jq` for the checks below;
- for the Windows check, the package `gcc-mingw-w64-x86-64` and the Rust target that
  `rustup target add x86_64-pc-windows-gnu` adds;
- the system packages `libvpx-dev`, `libclang-dev`, `pkg-config`, `xauth`, `libpulse-dev` and `cmake`:

```sh
sudo apt-get install -y libvpx-dev libclang-dev pkg-config xauth libpulse-dev cmake
```

## Building

Build the Rust workspace, then the web client:

```sh
cargo build --workspace
cd web
npm ci
npm run build
```

## The checks CI runs

CI runs these on every pull request, and a change must pass them before review. Run them from the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p jdv-agent --features tiles-off --locked
cargo clippy -p jdvd --all-targets --features spike --locked -- -D warnings
cargo test -p jdvd --features spike --locked
cargo deny check
git ls-files -z '*.sh' | xargs -0 -r shellcheck -S warning
git ls-files -z '*.json' | xargs -0 -r -n1 jq -e . > /dev/null
```

The web client builds and tests in its own directory, and the behaviour suite's unit tests run in theirs:

```sh
cd web
npm ci --ignore-scripts
npm run build
npm test
npm audit --omit=dev --audit-level=low
cd ../tests/behaviour
npm run unit
```

CI also checks the Windows build (`cargo check`, and `cargo clippy` on the crates that are clean there, for the
`x86_64-pc-windows-gnu` target), fails on a high or critical advisory in the web client's development dependencies
unless `web/audit-high.mjs` lists it with a reason, and counts a pull request's changed lines: at most 400, not
counting documentation and lock files. The H.264 tests run when `JDV_OPENH264_LIB` names an OpenH264 library, as in
CI; without it they skip.

## Building the package

`crates/jdv-platform-linux/deb/build-deb.sh` builds the `.deb`. With `--src` it builds the Rust binaries and the web
client from a source tree, then packs them:

```sh
crates/jdv-platform-linux/deb/build-deb.sh --src . --sha <commit hash> --out <output directory>
```

`--sha` takes 7 to 40 hex digits. `--src` cannot be combined with `--bin-dir`, `--web-dir` or `--notices`.

## Rules for a change

- **Licence.** JollyDV is licensed under Apache-2.0. Your change comes under the same licence (see [LICENSE](LICENSE)).
- **Upstream code.** You may reuse code only if it is under MIT, BSD-2-Clause, BSD-3-Clause, Apache-2.0, ISC or Zlib.
  MPL-2.0 is allowed as an unmodified dependency only. No GPL, AGPL or LGPL code is copied into the tree. Keep the
  file's licence header and add an entry to [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md).
- **Dependencies.** Add permissively licensed dependencies through Cargo or npm only. `cargo-deny`'s allow-list in
  `deny.toml` decides what passes.
- **`unsafe`.** Only in the capture, input and platform crates and in `third_party/`. Every `unsafe` block carries a
  `// SAFETY:` comment.
- **Tests first.** Write the failing test, then the code that passes it.
- **Small changes.** Keep a change small enough to review in one sitting. Split a large one.
- **No secrets.** Never put a credential, token, account ID, instance ID or IP address in the tree.
- **Nothing from proprietary products.** No code, traffic captures or SDK material from any proprietary
  remote-desktop product.

## Reporting a security problem

Do not open a public issue. Use GitHub's private vulnerability reporting: on the repository page, open the
Security tab and choose "Report a vulnerability".

## Contributions

Contributions come under the Developer Certificate of Origin, with a `Signed-off-by` line on each commit
(`git commit -s` adds it). There is no CLA. The text of the DCO 1.1 is at <https://developercertificate.org/>.

> By contributing you certify the Developer Certificate of Origin 1.1 (add "Signed-off-by"). You also confirm that
> your contribution does not use or derive from the source code, binaries, internal files, SDKs or confidential
> information of any proprietary remote-desktop product, and that no confidentiality or employment obligation
> prevents you from contributing it. AI-assisted contributions are welcome if you disclose the tool in an
> "Assisted-by:" trailer, have reviewed and tested the code yourself, and have not supplied third-party proprietary
> code to the tool.
