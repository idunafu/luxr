# 開発環境の構築と検証手順

最初の対象は x86_64 Linux。各コマンドはリポジトリのルートから実行する。通常の開発では [rustup](https://rustup.rs/) とシステムのリンカを用意する。検証ツールは目的に応じて追加する。

## Rust のビルドとテスト

[rust-toolchain.toml](../rust-toolchain.toml) で Rust 1.100.1、rustfmt、Clippy を指定し、[Cargo.toml](../Cargo.toml) で Edition 2024 と Resolver 3 を選んでいる。新しい安定版に更新するときは、比較実験の結果と一緒に `rustc -Vv` の出力も残す。

```sh
rustup toolchain install --no-self-update
cargo build --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
```

通常の Cargo ワークスペースは [`luxr-gc`](../crates/luxr-gc/Cargo.toml) だけで始める。現段階では `unsafe` を禁止し、外部クレートに依存しない。
