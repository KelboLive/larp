# Contributing to larp

larp is a compatibility layer: it reimplements the console services the Xbox
Series title expects so the title can run natively on Windows from files the
user supplies. This repository is not a place to share or obtain the game.

**This repository contains no game files, code, assets, or game-derived
data.** You need your own legally obtained copy of the game. Do not ask for,
link to, or attach game files in issues or pull requests. The project is not
affiliated with or endorsed by the game's developer or publisher.

larp is licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)).
Contributions are accepted under the same license.

## Repository layout

| Path | Contents |
|---|---|
| `apps/larp` | The `larp.exe` front end: `run`, `inspect`, `census`, `translate`, `nv-profile`, `zip-logs`, and related commands. |
| `crates/larp-core` | Configuration and data-location policy, localization, logging, and shared support. |
| `crates/larp-loader`, `crates/larp-pe` | Console image loading and PE inspection. |
| `crates/larp-hle` | High-level emulation of the console modules the title calls. |
| `crates/larp-gpu`, `crates/larp-pipeline` | D3D12 resources, pipelines, shader caching, and presentation. |
| `crates/larp-shader` | Shader translation and replacement handling. |
| `crates/larp-formats`, `crates/larp-game` | Container/asset formats and game-specific metadata. |
| `shaders/replace` | Hand-written replacement HLSL compiled by the build. |
| `locales` | UI translation catalogs (`en.json` is the source of truth). |

## Prerequisites

- **Windows 10/11 x64.** The supported build target is
  `x86_64-pc-windows-msvc`.
- **Rust 1.98.1**, pinned by [`rust-toolchain.toml`](rust-toolchain.toml).
  Install it with `rustup`; do not override the toolchain with
  `RUSTUP_TOOLCHAIN` or a newer stable. `cargo` in this tree uses the pinned
  version automatically.
- **Visual Studio 2022 C++ Build Tools** with the MSVC compiler and linker.
- **Windows 10/11 SDK with `dxc.exe`.** The build compiles shaders with dxc.
  [`apps/larp/build.rs`](apps/larp/build.rs) looks for `DXC` first, then the
  newest `C:\Program Files (x86)\Windows Kits\10\bin\<version>\x64\dxc.exe`,
  then `dxc` on `PATH`. Set `DXC` to an explicit path if your SDK is elsewhere.

A game installation and a GPU are **not** needed to build, `cargo check`, or
run the normal test suite.

## Build and test

```powershell
# Release binary: target\release\larp.exe
cargo build --release -p larp

# Compile every crate and target, including tests and examples
cargo check --workspace --all-targets

# Run the test suite (skips hardware- and data-dependent tests)
cargo test --workspace
```

CI runs the last two commands on Windows. See
[`.github/workflows/ci.yml`](.github/workflows/ci.yml).

A release build also compiles the replacement shaders in
[`shaders/replace`](shaders/replace) into `target/shader-replace/` (including
the `heap-2097152/` variant when a shader includes `view_heap_layout.hlsli`).
A source distribution therefore needs that folder copied alongside `larp.exe`
as `shader-replace\`.

Some tests are marked `#[ignore = "..."]` because they need resources the
normal suite does not have:

- a real D3D12 adapter (for example `#[ignore = "requires D3D12"]`);
- `dxc.exe` on `PATH` for disassembly tests;
- a connected controller;
- reference/data files outside the repository.

They are skipped by `cargo test`. Run a specific ignored test on suitable
hardware with:

```powershell
cargo test -p <crate> <test-name> -- --ignored --nocapture
```

## Data and privacy policy

The rule enforced by the code is simple: **game-derived data never lands in
the repository.** The marker file [`.larp-root`](.larp-root) identifies the
source root; [`crates/larp-core/src/policy.rs`](crates/larp-core/src/policy.rs)
refuses to write outputs below any directory containing it.

- `LARP_GAME_DIR` points at your own copy of the game files and is treated as
  **read-only**. Never point it into this repository, and never copy those
  files here.
- `LARP_CACHE_DIR` and `LARP_DATA_DIR` default to
  `%LOCALAPPDATA%\larp\cache` and `%LOCALAPPDATA%\larp\data`. If you override
  them, keep them outside the repository (and outside `target\`). The cache
  may be deleted at any time; persistent data belongs in the data directory.
- Never commit game-derived output: converted assets, prepared images, shader
  caches, crash dumps, game logs, `options.ini`/`settings.ini` containing
  personal paths, or the contents of `target\`.
- To share diagnostics, run:

  ```powershell
  & "C:\path\to\Larp\bin\larp.exe" zip-logs
  ```

  This writes `logs\larp-logs-<timestamp>.zip` and strips
  `C:\Users\<your-name>` paths. **Inspect the archive before sharing it**;
  redact anything else that identifies you or your machine. Never commit the
  archive to this repository.

## Code style and lints

- Match the surrounding code: naming, module-level `//!` documentation, error
  handling, and comment density.
- **Do not run a repo-wide `cargo fmt`.** The tree is not currently
  rustfmt-clean, and a formatting-only diff is not acceptable. If you format,
  format only files you already changed, and keep unrelated lines untouched.
  [`rustfmt.toml`](rustfmt.toml) sets `max_width = 100`.
- Workspace lints are defined in [`Cargo.toml`](Cargo.toml):
  `unsafe_op_in_unsafe_fn = "deny"` and `unused_must_use = "deny"`. Keep new
  `unsafe` blocks narrowly scoped and add a `// SAFETY:` comment explaining
  the invariant, following the existing style.
- Do not add a dependency unless it is necessary. Explain the need in the pull
  request, check that the license is compatible with GPL-3.0-or-later, and
  prefer a crate already in `[workspace.dependencies]` when it fits.
- Do not add a fmt or clippy gate to CI; the current tree is not fmt-clean and
  clippy warnings are not treated as errors.

The optional `diagnostics` and `tracy` features and the `diag`/`tracy`
profiles are documented in [`Cargo.toml`](Cargo.toml) and
[`apps/larp/Cargo.toml`](apps/larp/Cargo.toml). They are not required for a
normal contribution.

## Localization

UI strings live in [`locales/`](locales) as one JSON catalog per language:

```json
{
  "tag": "en",
  "name": "English",
  "aliases": ["en-US", "en-GB"],
  "messages": {
    "look.heap.asked": "Asked: {0}. Restart the game to use it."
  }
}
```

- `en.json` is the source of truth. Add a key there first.
- Every non-English key must exist in `en.json`; every English key must be
  translated, and keys must stay sorted. `larp-core`'s build script parses
  every catalog and fails the build on invalid JSON, duplicate keys, bad key
  syntax, or a key with no English text. The
  `every_catalog_is_sorted_unique_complete_and_keeps_english_placeholders`
  test in `crates/larp-core/src/i18n.rs` enforces completeness, ordering, and
  placeholder equality.
- Placeholders are numbered (`{0}`, `{1}`, ...). A translation must use the
  same placeholders as the English string; do not renumber or omit them.
- Keep files UTF-8 and preserve the existing `tag`, `name`, and `aliases`
  conventions.
- Users select a language with `--lang`, `LARP_LANGUAGE`, or the in-game
  settings menu.

## Shaders

Replacement shaders are source in [`shaders/replace`](shaders/replace), not
generated data:

- Name each file `<16 lower-case hex digits>.<stage>.hlsl`, where `<stage>` is
  `compute`, `pixel`, `vertex`, or `mesh` (profiles `cs_6_6`, `ps_6_6`,
  `vs_6_6`, `ms_6_6`; entry point `main`).
- [`apps/larp/build.rs`](apps/larp/build.rs) compiles every source with
  `dxc.exe` into `target/shader-replace/<hash>.<stage>.dxil`. A misnamed file
  or a shader that fails to compile fails the build.
- A `.views` or `.interface` file beside a source is copied beside the
  compiled output. Read the rules in
  [`shaders/replace/README.md`](shaders/replace/README.md) before adding one.
- Do not include title-derived data beyond what the HLSL itself states.

## Pull requests

- Keep changes small and focused. Separate refactors, formatting, and
  unrelated fixes from behavior changes.
- Add or update tests for behavior changes.
- Run `cargo check --workspace --all-targets` and `cargo test --workspace`
  before opening the pull request.
- For changes that affect runtime behavior, state how you validated them and
  on what:
  - GPU and driver version;
  - Windows version, or the Proton/Wine version;
  - launcher (`series-s` or `series-x`);
  - game build (for example `1.0.2.1`);
  - the exact steps and result.
  If you could not test at runtime, say so explicitly.
- Do not include game files, game-derived data, crash dumps, logs with
  personal paths, or generated `target\` output.
- Update documentation and all affected locale files in the same change.
- Avoid unrelated formatting churn and dependency bumps.
- Use [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md)
  and complete its checklist.

## Reporting bugs

Read the [FAQ](docs/faq.md) and
[troubleshooting guide](docs/troubleshooting-and-crashes.md) first, then open a
bug report with the template. Include the hardware and game-build details the
template asks for, and attach a sanitized archive from `larp.exe zip-logs`.
Never attach game files.
