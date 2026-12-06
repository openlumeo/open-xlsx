# Third-party notices

lumeo-xlsx (Lumeo Office for Excel) is licensed under MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). It includes or
uses the following third-party material.

## Vendored code

- **IronCalc 0.9.1** (`vendor/ironcalc`), MIT OR Apache-2.0, https://github.com/ironcalc/IronCalc.
  Used for formula recalculation in `crates/lumeo-calc`. Its license files are kept in
  `vendor/ironcalc`. Local change: eight `println!` calls became `eprintln!` (see
  `vendor/README.md`).

## Test fixtures

- **Paper Office evals** (`tests/corpus/paper-evals/`), MIT License, Copyright (c) 2026 Paper
  Instruments (`tests/corpus/paper-evals/LICENSE-paper-office-evals`). Input files from Paper
  Instruments' public Office evaluation tasks, used unmodified as test fixtures. Lumeo Office is
  not a fork of Paper Office and contains none of its library code.

## Rust dependencies

Every crate dependency is under a permissive license (MIT, Apache-2.0, BSD, Zlib, ISC, Unicode-3.0,
Unlicense or CC0, mostly dual MIT OR Apache-2.0). `cargo metadata` lists each one with its license.
