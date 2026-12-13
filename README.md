# luxr

Rust で実装する Lua 5.5 インタプリタ。Rust への組み込みと CLI での利用を目指し、同じプログラムと VM を使って Mark-and-Sweep と LXR の挙動を比較する。

Phase 7 で [Lua の値とテーブル](crates/luxr-runtime/src/lib.rs)、[バイトコードと検証器](docs/bytecode.md)を、Phase 8 で [VM](docs/vm.md) と[ホスト関数の API](crates/luxr-host/src/lib.rs) を実装した。Phase 9 で [Lua ソースを構文木に変換するパーサ](docs/parser.md)を追加した。

現在は Rust からソースの構文解析と手書きの検証済みバイトコードの実行をそれぞれ試せる。両者をつなぐ名前解決・IR 生成・バイトコード生成、標準ライブラリ、CLI、LXR は今後の実装対象。

`GlobalHeap` に [`MarkSweep`](crates/luxr-gc/src/mark_sweep.rs) または [`StressMoving`](crates/luxr-gc/src/moving.rs) を指定し、同じルート・更新 API で通常回収と割り当てごとの強制移動を試せる。[Lean 4 のモデル](docs/verification.md)でハンドルの失効、参照グラフの保存、到達可能性と回収の正しさを証明し、Rust 実装と照合している。

## 開発を始める

rustup のある環境でリポジトリのルートから実行する。[rust-toolchain.toml](rust-toolchain.toml) で Rust 1.100.1 を指定している。

```sh
rustup toolchain install --no-self-update
cargo test --workspace --locked
```

パーサの最小例は [`luxr-parser`](crates/luxr-parser/src/lib.rs)、VM の最小例は [`luxr-vm`](crates/luxr-vm/src/lib.rs) の冒頭にある。次のテストでは、メタメソッドで 2 回中断する[同じ関数](docs/vm.md)を両方の GC で実行し、複数の戻り値と回収後の生存数を確認する。

```sh
cargo test --locked -p luxr-vm --test closing return_survives_yields
```

通常のビルドに追加の検証ツールは不要。GitHub Actions の変更は `scripts/lint-actions.sh` で検査できる。[開発環境の構築と検証手順](docs/development.md)にワークフローの検査と Lean 4、Miri、Kani、Aeneas の導入方法をまとめた。

## 設計文書

| 文書 | 内容 |
| --- | --- |
| [設計方針と互換性](docs/design.md) | 初期実装と本格実装の目標、実装順、検証方針 |
| [クレート構成と差し替えの設計案](docs/crates.md) | 依存関係、各型の所属、GC・コンパイラ・VM・標準ライブラリの交換方法 |
| [GC の公開 API とメモリ配置](docs/gc.md) | 参照の保護、型別アリーナ、バリア、Immix から LXR への移行 |
| [GC の形式検証計画](docs/verification.md) | Lean 4 で証明する性質、Kani・Miri による Rust 実装の検査、Aeneas の試行 |
| [字句解析と構文解析](docs/parser.md) | 構文木、ソース位置、`global` の互換設定、入力と再帰の上限 |
| [非 SSA レジスタ IR](docs/ir.md) | 構文木から短絡評価と多値返却を表す中間表現への変換 |
| [VM の実行設計](docs/vm.md) | 呼び出しフレーム、中断と再開、レジスタ領域の共有、捕捉変数の管理 |
| [バイトコード命令セット](docs/bytecode.md) | 命令の意味、引数と結果の配置、命令列の検査と符号化 |
| [設計上の検討事項](docs/review.md) | サイズの実測値、未決事項、判断に使うテスト |
