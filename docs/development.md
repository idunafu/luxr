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

## 追加の検証

### Miri で Rust のテストを実行する

[Miri](https://github.com/rust-lang/miri) には日付を指定した nightly を使う。初回は検証用の標準ライブラリも準備する。

```sh
rustup toolchain install nightly-2026-12-10 --profile minimal --component miri,rust-src
cargo +nightly-2026-12-10 miri setup
cargo +nightly-2026-12-10 miri test --locked -p luxr-gc
```

### Kani でハンドル表を検査する

[Kani 0.68.0](https://model-checking.github.io/kani/install-guide.html) の初回セットアップで、専用の nightly-2026-08-21 と検証器を導入する。`cargo kani` が見つからない場合は `$HOME/.cargo/bin` が `PATH` に入っていることを確認する。

```sh
cargo install --locked kani-verifier --version 0.68.0
cargo kani setup
cargo kani -p luxr-gc --output-format terse
```

[`next_generation` の検査](../crates/luxr-gc/src/lib.rs)に加え、[表の検査](../crates/luxr-gc/src/table/proofs.rs)でヒープ ID の枯渇、解放と再発行、別の型で再利用したスロットの移動、誤ったハンドルでの更新を調べる。5 件すべての成功を確認する。Kani はアトミック操作を逐次実行として扱う。未対応の処理に到達した経路やループ展開の不足は検査失敗になる。
