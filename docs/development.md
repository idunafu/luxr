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

各クレートで `unsafe` を禁止し、外部クレートに依存しない。[`luxr-parser`](parser.md) と [`luxr-runtime`](../crates/luxr-runtime/Cargo.toml) は数値変換を共有する。`cargo tree --workspace --locked --depth 1` で各クレートの[直接依存](crates.md)を確認できる。

強制移動の挙動を確認するには次の統合試験を実行する。[`stress`](../crates/luxr-gc/tests/stress.rs) は模擬 VM と外部バッファ、[`properties`](../crates/luxr-gc/tests/properties.rs) は固定シードで生成したグラフの操作列を扱う。どちらも通常のワークスペーステストに含まれる。

```sh
cargo test --locked -p luxr-gc --test stress --test properties
cargo test --locked -p luxr-vm --test closing --test recovery
```

VM の [`closing`](../crates/luxr-vm/tests/closing.rs) は中断中の GC とクローズの順序、[`recovery`](../crates/luxr-vm/tests/recovery.rs) は割り当て・バリアの失敗と保護呼び出しからの復帰を検査する。

## 追加の検証

### Lua 5.5 との比較

PATH 上の `lua` が Lua 5.5 のとき、次のコマンドで[数値演算と浮動小数点数の文字列表現](../crates/luxr-runtime/tests/numbers.rs)を照合できる。通常のワークスペーステストに Lua のインストールは不要。

```sh
lua -v
cargo test --locked -p luxr-runtime --test numbers -- --ignored
```

[VM の演算比較](../crates/luxr-vm/tests/reference_ops.rs) では参照実装を Lua 5.5.1 に固定し、文字列ライブラリの算術メタメソッドを無効化する。39 通りの値を使って単項演算 4 種類と二項演算・比較 19 種類を検査する。エラーの有無、成功時の型と値を照合し、NaN は NaN かどうかを比較する。

```sh
cargo test --locked -p luxr-vm --test reference_ops -- --ignored
```

[パーサの比較](../crates/luxr-parser/tests/reference.rs)は `load` でソースの受理と拒否を調べる。参照実装で `local global` を試し、[予約語モードか互換モードか](parser.md)を自動判定する。名前解決を必要とするエラーは比較から外す。[文字列の比較](../crates/luxr-parser/tests/lexer.rs)では、受理されたリテラルを復号したバイト列も照合する。

```sh
cargo test --locked -p luxr-parser -- --ignored --nocapture
```

両モードを試すには [Lua 5.5.1 の公式アーカイブ](https://www.lua.org/ftp/) を展開し、ソースのルートを `lua_dir` に指定する。以下は `global` を予約語としてビルドする例。互換モードには `-DLUA_COMPAT_GLOBAL=1` を使う。設定ごとに新しく展開したディレクトリを使うと以前のオブジェクトが混ざらない。

```sh
lua_dir=/path/to/lua-5.5.1
make -C "$lua_dir/src" generic MYCFLAGS=-DLUA_COMPAT_GLOBAL=0
PATH="$lua_dir/src:$PATH" cargo test --locked -p luxr-parser -- --ignored --nocapture
```

### GitHub Actions のワークフローを検査する

x86_64 Linux で Bash、curl、tar、gzip、sha256sum を用意する。初回は [検査スクリプト](../scripts/lint-actions.sh)が公式リリースのアーカイブを `target/tools/workflow-lint/` に取得する。再実行時も SHA-256 を照合してから展開する。

```sh
scripts/lint-actions.sh
```

個別に実行する場合は引数に `actionlint` または `zizmor` を指定する。

- [actionlint 1.7.12](https://github.com/rhysd/actionlint/releases/tag/v1.7.12) で全ワークフローを検査する。`run` 内のシェルには [ShellCheck 0.12.0](https://github.com/koalaman/shellcheck/releases/tag/v0.12.0) を使う。検査スクリプト自身と `verification/aeneas/*.sh` も ShellCheck に直接渡す。
- [zizmor 1.33.1](https://github.com/zizmorcore/zizmor/releases/tag/v1.33.1) は `pedantic` と `--strict-collection` を使う。ファイルを解析できない場合も検査に失敗する。トークン未指定時はオフラインで検査する。CI と同じオンライン検査も行うには、認証済みの GitHub CLI がある環境で次を実行する。

```sh
GH_TOKEN="$(gh auth token --hostname github.com)" scripts/lint-actions.sh zizmor
```

[lint.yml](../.github/workflows/lint.yml) では `actionlint + ShellCheck` と `zizmor` を独立して実行する。zizmor は [zizmor-action v0.9.2](https://github.com/zizmorcore/zizmor-action/releases/tag/v0.9.2) と自動発行の `GITHUB_TOKEN` を使い、指摘をアノテーションに表示してジョブを失敗させる。外部 Action はコミット SHA で固定する。zizmor 更新時は Action が対象バージョンに対応するかを確認し、ワークフローとローカルスクリプトの指定を揃える。

### Lean 4 で仕様を検査する

[elan](https://github.com/leanprover/elan) の `lake` を使う。[lean-toolchain](../verification/lean/lean-toolchain) で Lean 4.36.0 を指定している。このモデルは Mathlib に依存しない。

```sh
(cd verification/lean && lake build --wfail)
cargo test --locked -p luxr-gc --test lean -- --ignored
```

2 行目の[差分テスト](../crates/luxr-gc/tests/lean.rs)は、Rust で得たハンドルや移動先を使い、Lean の表と物理ヒープのモデルで同じ操作を評価して照合する。通常の `cargo test` と Miri では Lean を起動するテストをスキップする。

[Luxr.lean](../verification/lean/Luxr.lean) から読み込まれる `Luxr` 配下のモジュールはビルド時に[公理監査](../verification/lean/Luxr/Audit.lean)を受ける。新しい証明ファイルを追加したら import を確認する。モデル側で許可するのは `propext` と `Quot.sound` のみ。監査に失敗したときは、エラーに表示された定理の依存を個別に調べられる。

```sh
(cd verification/lean && lake env lean --stdin <<'LEAN'
import Luxr
#print axioms Luxr.Table.no_resurrection
#print axioms Luxr.Heap.stress_exact
LEAN
)
```

### Miri で Rust のテストを実行する

[Miri](https://github.com/rust-lang/miri) には日付を指定した nightly を使う。初回は検証用の標準ライブラリも準備する。

```sh
rustup toolchain install nightly-2026-12-10 --profile minimal --component miri,rust-src
cargo +nightly-2026-12-10 miri setup
cargo +nightly-2026-12-10 miri test --locked -p luxr-gc
cargo +nightly-2026-12-10 miri test --locked -p luxr-ast -p luxr-numeral -p luxr-parser
cargo +nightly-2026-12-10 miri test --locked -p luxr-runtime -p luxr-host -p luxr-vm
```

### Kani でハンドル表と移動先の容量計算を検査する

[Kani 0.68.0](https://model-checking.github.io/kani/install-guide.html) の初回セットアップで、専用の nightly-2026-08-21 と検証器を導入する。`cargo kani` が見つからない場合は `$HOME/.cargo/bin` が `PATH` に入っていることを確認する。

```sh
cargo install --locked kani-verifier --version 0.68.0
cargo kani setup
cargo kani -p luxr-gc --output-format terse
```

[`next_generation` の検査](../crates/luxr-gc/src/lib.rs)に加え、[表の検査](../crates/luxr-gc/src/table/proofs.rs)でヒープ ID の枯渇、解放と再発行、別の型で再利用したスロットの移動、誤ったハンドルでの更新を調べる。[アリーナの検査](../crates/luxr-gc/src/arena.rs)ではスイープで空くセルを考慮した移動先の必要容量を確認する。6 件すべての成功を確認する。Kani はアトミック操作を逐次実行として扱う。未対応の処理に到達した経路やループ展開の不足は検査失敗になる。

### Aeneas で Rust から変換した関数と仕様を照合する

[setup.sh](../verification/aeneas/setup.sh) は Bash、curl、Git、tar、sha256sum、rustup、elan を使う。[Aeneas の Linux 版](https://github.com/AeneasVerif/aeneas/releases/tag/nightly-2026.12.12-b89ab1e) を SHA-256 で照合して展開し、同梱の Charon が指定する nightly-2026-11-25 と Lean 側の依存を導入する。初回はダウンロードと展開に数 GiB の空きが必要になる。

```sh
verification/aeneas/setup.sh
verification/aeneas/check.sh
```

セットアップでは Aeneas が読み込む Mathlib モジュールを抽出し、キャッシュ取得後に同じモジュールを `lake build` に渡す。キャッシュにない生成物はソースから補う。Aeneas 本体と Mathlib は `target/tools/aeneas/` に置くため、`cargo clean` で削除した場合は再度セットアップする。

以降は [check.sh](../verification/aeneas/check.sh) だけで翻訳と型検査をやり直せる。Rust から生成した `target/aeneas/LuxrGc.lean` と手書きのモデルを読み込み、[世代更新](../verification/aeneas/Refinement/Generation.lean)と[スロットの照合・解放](../verification/aeneas/Refinement/Slot.lean)の対応を検査する。`Refinement` 配下の対応証明の監査では、モデル側の 2 公理に加えて `Classical.choice` を許可する。

## CI と検証範囲

[ci.yml](../.github/workflows/ci.yml) と [lint.yml](../.github/workflows/lint.yml) は push、pull request、手動実行で動く。同一のワークフロー・イベント・Git ref で新しい実行が始まると古い実行をキャンセルする。両ワークフローの権限は `contents: read` に限定する。

`ci.yml` は Rust、Lean、Miri、Kani、Aeneas を独立に検査する。Lean と Aeneas の各ジョブは許可外の公理に依存すると失敗する。ツールのバージョンを更新するときは、CI とこの文書の手順を揃える。現在の証明と残る前提は[形式検証計画](verification.md)に記録する。
