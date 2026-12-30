# Fuzzing `pkgscout-analysis`

This fuzz crate is intentionally separate from the root workspace so standard
`cargo test`, `cargo clippy`, and `cargo deny` runs do not require nightly or
`libfuzzer-sys`.

## Running

```sh
cargo install cargo-fuzz
cd crates/analysis
cargo +nightly fuzz run analyze_installer
```

`analyze_installer` configures tight `AnalysisLimits` (256 stack items, 512
registry entries, 512 filesystem nodes) and a 4 MiB extraction cap so fuzz
iterations exercise the parser resource guards quickly.
