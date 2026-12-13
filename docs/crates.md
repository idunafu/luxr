# クレート構成と差し替えの設計案

**提案**　コンパイラと VM は検証済みバイトコードを介して接続する。GC と標準ライブラリには、それぞれ別の小さな API を用意する。どの実装を組み合わせるかは組み込み用の `luxr` またはホストアプリケーションが決める。

## どこを変更すればよいか

| 替えたいもの | 合わせる境界 | 再利用するもの |
| --- | --- | --- |
| パーサ | 同じ `Ast` とソース位置を返す | 名前解決以降のコンパイラ全体 |
| 最適化・レジスタ割り当て | `FunctionIr` の入出力と検証規則 | パーサ、命令の検証器、VM |
| コンパイラ全体 | `Frontend` を実装し `Proto` を返す | 共通検証器、VM、GC、標準ライブラリ |
| VM | `Engine` と標準関数の登録・呼び出し規約を実装する | 検証済みコードと標準ライブラリ。必要なら既存の値表現も使える |
| GC | `Collector` の実装を VM 生成時に選ぶ | コンパイル済みコード、実行ループ、Lua の値と参照列挙 |
| 標準ライブラリ | `Registry` に関数を登録する | 同じ VM。組み込み用途では必要なライブラリだけ選べる |

GC はヒープ生成時に選び、そのヒープの寿命中は固定する。比較実験では同じ検証済みコードを異なるヒープにロードする。動作中のヒープの移行や動的ライブラリの ABI は今回の差し替え範囲に含めない。

## 本格実装の依存関係

矢印は「左が右に依存する」を表す。例えばコンパイラと VM はどちらもバイトコードの型を参照する。独立した入力と出力を持ち、別の実装やツールから利用できる部分をクレートに分ける。VM の命令ディスパッチや個々の GC の内部処理は所有クレートのモジュールに置く。

```text
luxr-cli → luxr
            ├─ luxr-parser   → luxr-ast, luxr-numeral
            ├─ luxr-compiler → luxr-ast, luxr-ir, luxr-bytecode
            ├─ luxr-vm       → luxr-bytecode, luxr-host, luxr-gc
            │                → luxr-runtime → luxr-gc, luxr-numeral
            ├─ luxr-stdlib   → luxr-host
            └─ luxr-bytecode, luxr-host, luxr-gc
```

次の表はすべての標準実装を有効にした場合の直接依存を示す。実行時に呼び出せる機能と、ビルド時に参照してよいクレートを区別する。

| クレート | 直接依存 | 所有する型と処理 |
| --- | --- | --- |
| `luxr-ast` | なし | 構文木、型付き ID、識別子、ソース位置 |
| `luxr-numeral` | なし | 十進・十六進の整数と浮動小数点数の変換 |
| `luxr-parser` | `luxr-ast`、`luxr-numeral` | 字句解析、再帰下降法、Pratt 法、構文エラー |
| `luxr-ir` | なし | 非 SSA の `FunctionIr`、基本ブロック、仮想レジスタ、副作用、IR 検証 |
| `luxr-compiler` | `luxr-ast`、`luxr-ir`、`luxr-bytecode` | 名前解決、IR 生成、最適化、スロット割り当て、命令生成 |
| `luxr-bytecode` | なし | `Proto`、定数、命令、検証器、`VerifiedChunk`、逆アセンブル |
| `luxr-gc` | なし | `GcRef`、`Trace`、ルート、`GlobalHeap`、`Mutator`、`Collector`、アロケータ |
| `luxr-runtime` | `luxr-gc`、`luxr-numeral` | `Value`、文字列、`Table`、キーの等価性、共有セル、GC 経由の更新 |
| `luxr-host` | なし | `Context`、`Registry`、ネイティブ関数の呼び出しと復帰の規約 |
| `luxr-vm` | `luxr-bytecode`、`luxr-host`、`luxr-runtime`、`luxr-gc` | 実行ループ、クロージャ、`Thread`、フレーム、継続、ルート走査 |
| `luxr-stdlib` | `luxr-host` | ライブラリごとの登録関数とネイティブ関数 |
| `luxr` | `luxr-bytecode`、`luxr-host`、`luxr-parser`、`luxr-compiler`、`luxr-gc`、`luxr-vm`、`luxr-stdlib` | 公開 API、`Frontend`、`Engine`、標準実装の接続、構成の選択 |
| `luxr-cli` | `luxr` | 引数、ファイル入出力、REPL、診断と計測の表示 |

各段階のデータは自分の寿命を持つ。例えば IR に AST のアリーナへの借用を残さず、ソース ID とバイト範囲を引き継ぐ。定数の文字列はバイト列で渡し、`VerifiedChunk` にヒープ固有の `GcRef` や VM の継続状態を入れない。

## 循環依存を作らないための規則

### 1. GC は Lua の型をインポートしない

`Trace` と参照の列挙先を `luxr-gc` に定義し、各データ型の所有クレートで `Trace` を実装する。`Value` と `Table` は `luxr-runtime`、`Thread` とクロージャは `luxr-vm` が担当する。これは [Rust のトレイト実装の規則](https://doc.rust-lang.org/reference/items/implementations.html#trait-implementation-coherence)に沿った配置である。

`Value` の関数・コルーチンの各バリアントには不透明なハンドルを格納する。本体の型と走査処理は割り当て側が登録し、解決時には GC 側で型を検査する。これで `luxr-runtime` が `Thread` や命令形式を知る必要がなくなる。型固有の走査は強参照、弱参照、条件付きの参照を列挙し、回収手順は Collector が決める。

GC の実装はまず `luxr-gc` 内のモジュールに分ける。Safe Rust で差し替え可能な回収方針と、メモリを直接扱う内部処理を分離する。外部の `Collector` が誤った判断をしても、解放済みの位置を参照できないようにする。生ポインタ、未検査のレイアウト、移動時の所有権処理は公開しない。自前の `unsafe` は将来もこのクレートの内部に限る。

### 2. 標準ライブラリは VM の具体型を知らない

`luxr-stdlib` の関数は `luxr-host` の `Context` を通じて引数、保護された一時値、結果列を操作する。`Registry` は名前と呼び出し先を登録する。Lua の値を保持する必要があるときは、呼び出しの範囲内で有効なスロットか明示的に保護された参照を使う。

- 通常の関数は結果数を返す。Lua の呼び出しや中断が必要な処理は、引数の範囲と再開に必要な状態を VM に渡す。ホスト関数の Rust スタックを保持しない。
- `pcall` や `coroutine.resume` は VM に保護呼び出しや実行切り替えを依頼する。`debug` には必要な情報だけを返す専用の操作を設ける。`CallFrame` や可変のスタック全体を公開しない。
- 例えば `table.sort` が比較関数を呼び出す間、テーブル本体への借用は解放する。再開時は保護済みの値から位置を再取得する。

### 3. 実行中のコンパイルも同じ検証器を通す

通常の実行と Lua の `load` は、どちらも `luxr` が用意したコンパイル処理を使う。以下はデータの流れである。

```text
初回       ソース → Frontend → Proto → verify → VerifiedChunk → Engine
load       標準関数 → VM へ読み込み要求 → 注入済みのコンパイル処理
                                       → VerifiedChunk → VM で環境を結合
```

検証済みの型は `luxr-bytecode` の検証器だけが構築する。ロード時の環境、文字列の実体、捕捉セルの作成は VM が担う。コンパイラを含めない構成でソースを受け取った場合は利用不可を返す。Lua の `load` には [失敗時の戻り値](https://www.lua.org/manual/5.5/manual.html#pdf-load)として伝える。

## 初期実装からの分割手順

1. **GC 単体**　最初の Rust クレートは `luxr-gc` だけ。型別アリーナ、通常回収、強制移動、テスト用の参照グラフを同じクレートで検証する。Kani の検証コードも対象クレートに置く。[Lean 4 のモデルと Aeneas の生成物](verification.md)は Cargo の依存グラフから分離し、通常のビルドに検証ツールを要求しない。
2. **命令と実行系**　Phase 7 で `luxr-bytecode` の検証器と `luxr-runtime` の値、Phase 8 で `luxr-vm` と `luxr-host` を実装した。[手書きの命令列](../crates/luxr-vm/tests)を使い、パーサと独立に VM をテストできる。
3. **ソースからの実行**　Phase 9 で [`luxr-ast` と `luxr-parser`](parser.md) を実装した。数値変換を `luxr-numeral` に切り出して実行時と共有する。今後 `luxr-ir`、`luxr-compiler` をつなぎ、`luxr` に既定の構成を用意する。`luxr-stdlib` と `luxr-cli` は外側から接続する。
4. **本格実装**　同じ入出力を保ったまま、回収方針、IR パス、フレーム配置、命令の符号化を個別に切り替える。単独で使う必要が出るまでは、個々の最適化や GC ごとに追加クレートを作らない。

## 実装を選ぶ時点

- **ビルド時**　`luxr` の既定 feature は `frontend`、`vm`、`stdlib`。順にパーサとコンパイラ、GC と VM、標準ライブラリを追加する。すべて無効にした `luxr` の直接依存は `luxr-bytecode` と `luxr-host` のみ。[Cargo の feature 統合](https://doc.rust-lang.org/cargo/reference/features.html#feature-unification)を考慮し、複数方式を同時に含められるようにする。
- **生成時**　標準の VM は `Vm<C: Collector>` として、命令実行中の GC 呼び出しを静的に解決する。CLI からは構築時に分岐する。独自 VM を使う場合は、その所有クレートかアプリ側のラッパーで `Engine` を実装する。`luxr` の標準 VM 用の実装は `Engine` を定義した `luxr` 側に置く。
- **登録時**　ライブラリの導入は VM ごとに行い、使う関数だけを登録できるようにする。ホスト側では `Context` 経由の間接呼び出しを許容し、命令ごとの処理には持ち込まない。

### 例　組み込み先でパーサだけを交換する

別の構文から既存のコンパイラと VM を使う場合、組み込み先で次のように接続する。

1. `luxr` の既定 feature を無効にし、`vm` を有効にする。標準ライブラリが必要なら `stdlib` も加える。
2. 組み込み先から `luxr-ast` と `luxr-compiler` を直接参照する。独自パーサがソース位置を含む `Ast` を返すようにする。
3. 組み込み先の型に `luxr::Frontend` を実装し、独自パーサの出力を `luxr-compiler` に渡す。返した `Proto` は通常と同じ検証器を通す。

この構成では標準パーサのソース変更や、新しい構文ごとの feature 追加が不要になる。標準の `load` にも注入した処理を使う場合、読み込み対象の構文も変わる。実行中の `load` では Lua だけを受け付けたいホストは、初回のコンパイルと実行中のローダーを別に選択する。

## 依存関係の検証

一時的な Cargo ワークスペースに数値変換を分離する前の 12 クレートの最小模型を作り、3 つの feature の全 8 構成でビルドと接続テストを行った。別の `Frontend`・`Engine`・`Collector` の選択、検証失敗時の実行拒否、標準関数からの再コンパイルを確認した。別ワークスペースのアプリから独自パーサと独自関数を接続し、標準パーサと標準ライブラリが依存から外れることも確認した。模型は整数 1 個を受け渡すもので、Lua の実行やメモリ安全性の検証は本体の課題として残る。

本体にクレートが揃った段階では、[`cargo metadata`](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html) の依存グラフで次を検査する。依存の混入は間接経路も対象とする。

- `luxr-gc` から他の luxr クレートへの依存がない。
- `luxr-compiler` から GC・実行系へ、`luxr-vm` からパーサ・コンパイラ・標準ライブラリへ辿れない。
- `luxr-stdlib` から辿れる内部依存は `luxr-host` だけ。
- 既定構成と最小構成を別々にビルドする。テスト用の依存やワークスペース全体の feature 統合で欠けた依存が隠れないことを確認する。
