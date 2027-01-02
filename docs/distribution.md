# Distributing firmware without a toolchain

CI compiles firmware stages into `.bundle.zip` archives. Users assemble final
flash images locally—via `fbuild compose-bundle` or the static GitHub Pages
WASM web assembler—supplying only files that cannot be redistributed (vendor
BIOS donors, kernels, or signing keys).

```text
master CI ── fbuild bundle ──> GitHub Release nightly-YYYY-MM-DD-<commit>
                                   │
            release proxy (CORS) ──┤
                                   ▼
   GitHub Pages web UI + WASM assembler <── vendor BIOS, kernel, key (local)
                                   │
                                   ▼
                              flashable image
```

## Building and assembling bundles

A bundle (format version 8) is a ZIP containing `manifest.json` (board,
payload, build plan, required local inputs, SHA-256 of every member), compiled
stage binaries, redistributable assets (microcode, public Intel FSPs, VBTs,
DTBs), and a prebuilt image when no local inputs are needed.

```sh
# Export all publishable boards and catalog.json (output dir must be empty):
cargo fbuild bundle --out target/distribution --revision "$(git rev-parse HEAD)"

# Export a single board/payload:
cargo fbuild bundle --board gigabyte-mj11-ec1 --payload uefi \
  --out /tmp/mj11 --revision "$(git rev-parse HEAD)"

# Assemble a bundle natively (no Cargo or linker required):
fbuild compose-bundle --bundle gigabyte-mj11-ec1-uefi.bundle.zip \
  --donor vendor.zip --out image/
```

Common `compose-bundle` flags:
- `--input kernel=bzImage` for named inputs. `--input fsp=Fsp.fd` is the FSP
  of a board whose FSP Intel does not publish (Skylake-SP). Bundles contain the
  public ones, from the `3rdparty/fsp` submodule.
- `--signing-key key.pem` for an ECDSA P-384 PKCS#8 key (omitting generates a
  throwaway key).
- `--setting KEY=VALUE` and `--secure-boot` (with key files) to seed flash
  settings.
- `--donor PATH`: raw ROM or vendor update ZIP (the ROM matching the board's
  SoCs is selected; ambiguous ZIPs must be unpacked). Nothing beyond the
  required PSP/APCB blobs (or preserved vendor PSP regions) enters the image.
- `--intel-flash backup.rom`: for Intel descriptor-mode boards (IFD 1, 1.5, 2),
  produces `<board>-full.rom` by replacing only the primary BIOS region in a
  verified full SPI backup. Capacity and all enabled FLREG ranges must match;
  output filenames must not already exist. A layout match does not authenticate
  firmware or identify the board.

`fbuild bundle --seabios DIR` bundles a prebuilt SeaBIOS (`ci/payloads/seabios/build.sh`)
into `coreboot` bundles where it fits (> 512 KiB BIOS window).

Boards may declare an official vendor download under
`[package.metadata.fstart.donor]` (`vendor`, `name`, `url`, `sha256`, `size`,
`terms`, `page`, optional `note`). Nothing is downloaded at build time; the web
assembler offers it only after the user agrees to the vendor's terms and checks
its size and SHA-256 against `catalog.json`.

## Nightly releases and web assembler

The **Nightly releases** workflow (`.github/workflows/nightly.yml`) builds the
newest master commit with passing CI (`fstart-release pending`), runs
`fstart-release build-distribution`, stages assets in a draft release, promotes
the release, and expires nightlies older than 30 days (always keeping the newest).

The **Deploy site** workflow (`.github/workflows/pages.yml`) independently
builds the WASM web assembler, The fstart Book, and the `site/` shell on
`master` pushes touching the site, docs, web assembler, or build/release
tooling (plus manual dispatch) and deploys `fstart.io` to GitHub Pages. Older
bundle formats still referenced by active releases are served under
`format-<N>/` via `fstart-release archive-sites`.

GitHub Pages setup:
- **Settings -> Pages -> Source: GitHub Actions.**
- Repository variable `RELEASE_PROXY_URL` pointing to the deployed CORS proxy
  (without it, the page only opens local `.bundle.zip` files).

### Release proxy

GitHub release redirects lack CORS headers. `tools/image-web/proxy/worker.mjs`
is a Cloudflare Worker streaming only the configured `REPOSITORY`'s release
assets and catalog-listed `donor_source.url` downloads:

```text
GET https://<worker>/<tag>/<asset>        -> GitHub release download
GET https://<worker>/donor/<tag>/<board>  -> catalog donor_source.url
```

Configure `REPOSITORY` and `ALLOWED_ORIGINS` in `proxy/wrangler.toml`. Deploy
via the **Deploy release proxy** workflow (GitHub environment `cloudflare` with
`CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`) or locally:

```sh
cd tools/image-web/proxy
npm ci && npm test && npm run deploy
```

### Local development and parity testing

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
nix build .#boot-assets # provides result/aarch64/bl31.bin (or set QEMU_BL31)
cargo run --locked --release -p fstart-release -- build-distribution
node tools/image-web/dev-server.mjs target/image-web target/distribution 8080
```

`ci/test-web.mjs` verifies byte-for-byte parity between WASM and native
`compose-bundle` outputs. To include local AMD donors in parity tests, set
`FSTART_TEST_DONOR`, `FSTART_TEST_SP3_DONOR`, `FSTART_TEST_ETHANOLX_DONOR`,
`FSTART_TEST_S8040_DONOR`, or `FSTART_TEST_ONYX_DONOR`. Never upload real
donors to CI.
