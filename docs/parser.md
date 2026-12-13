# Lua 5.5 の字句解析・構文解析

Phase 9 では Lua のテキストチャンクから、ソース位置を持つ構文木までを実装した。[パーサ](../crates/luxr-parser/src/lib.rs)は [AST](../crates/luxr-ast/src/lib.rs) と[数値変換](../crates/luxr-numeral/src/lib.rs)だけに依存する。Lua ヒープや VM の生成は不要。

## ソースを読む

```rust
use luxr_ast::StmtKind;
use luxr_parser::parse;

let source = b"global log\nreturn log(...)";
let ast = parse(7, source).unwrap();
let statement = ast.stmt(ast.root().statements[1]);
let StmtKind::Return(values) = &statement.kind else { panic!() };
assert!(ast.expr(values[0]).kind.is_multivalue());
```

最初の引数はホストが割り当てるソース ID。入力は `load` に渡すテキストと同じ扱いで、BOM やシバンを取り除く処理はファイルの読み込み側に任せる。識別子は ASCII、文字列は NUL や不正な UTF-8 を含められるバイト列。木は識別子と文字列リテラルを所有するため、解析後にソースを解放できる。

エラーは最初の 1 件を `Diagnostic` で返す。種類は字句、構文、上限超過の 3 種類。`span` は元のソースの 0 始まりのバイト範囲 `[start, end)`。入力末尾では空の範囲になる。`line_column(source)` は 1 始まりの行番号と行内のバイト位置を返す。CRLF と LFCR はそれぞれ 1 改行として数える。

### global の扱い

既定の `parse` は `global` を予約語とする。`global *`、`global<const> *`、`global function f() end` を扱い、`local global` は拒否する。

Lua 5.5.1 には [`LUA_COMPAT_GLOBAL`](https://www.lua.org/source/5.5/luaconf.h.html#LUA_COMPAT_GLOBAL) がある。この設定が有効な処理系に合わせるには `parse_with_options` に `Options { compat_global: true, ..Options::default() }` を渡す。互換モードでは文頭の `global` に名前、`function`、`<`、`*` が続けば宣言を読み、それ以外では識別子として使える。単独で使う `Lexer` は常に `TokenKind::Global` を返す。

## 構文木に残す情報

[字句解析](../crates/luxr-parser/src/lexer.rs)は逐次処理し、パーサが保持するのは現在のトークンと最大 1 個の先読み。式・文・ブロック・関数は各アリーナ内の型付き `u32` ID で参照する。同じ綴りの名前には同じ `Symbol` を割り当て、出現位置は個別に記録する。ID は発行元の木の中だけで使う。

- [式](../crates/luxr-parser/src/expr.rs)には Pratt 法を使う。`-2^2` の符号はべき乗の外、`2^3^2` と `a..b..c` は右結合になる。メソッド呼び出しをレシーバとメソッド名に分けて保持し、引数にレシーバを複製しない。
- [文](../crates/luxr-parser/src/stmt.rs)には再帰下降法を使う。代入と呼び出しは共通の接尾辞列を読んでから区別する。`f().x` は代入先にでき、`f()` と `(x)` は代入先にできない。
- `return f()` と `return (f())` で結果数や末尾呼び出しの可否が変わるため、括弧をノードとして残す。テーブルの最後の式もリスト要素かキー付き要素かを区別する。
- 宣言では前置属性と名前ごとの後置属性を保存する。`Binding::attribute(prefix)` は個別の属性を優先する。初期化のない `global x` と `global x = nil` も別の木になる。
- 関数の可変長引数は、なし・匿名・名前付きの 3 通り。新しい関数に入るたびにループと可変長引数の文脈を切り替える。チャンク本体では `...` を使える。

ここで検査する範囲には、不正な属性や複数の `<close>`、ループ外の `break`、非可変長関数内の `...` が含まれる。一方、グローバル名の可視性、読み取り専用の変数への代入、ラベルと `goto` の対応は[名前解決](ir.md)で検査する。構文解析が成功しても、その後のコンパイルでエラーになることがある。

## 上限

| `Options` の項目 | 既定値 | 数え方 |
| --- | --- | --- |
| `max_source_bytes` | `u32::MAX` | 最初のトークンを読む前に検査する入力バイト数 |
| `max_nodes` | 2²⁰ | 式、文、ブロック、関数と識別子の出現数の合計 |
| `max_nesting` | 64 | 同時に解析する部分式と内側のブロックの合計。指定できる上限は 128 |

左結合の式、連続する接尾辞や文の列は反復で読む。構文木の深さが `max_nesting` を超えることがあるため、後続の解析でも深い木を再帰だけで辿らない。小さいスレッドスタックを使うホストでは `max_nesting` を下げる。検証環境ではデバッグビルドで 1 MiB のスタックと既定値、2 MiB と上限 128 の組み合わせで深い関数宣言を検査した。

上限はプロセスのメモリ消費量を保証しない。特に長い文字列や識別子は 1 ノードでも大きな領域を必要とする。これらの格納先で検出できた確保失敗は上限エラーで返す。組み込み先では利用できるメモリに合わせて入力バイト数とノード数を制限する。[検証手順](development.md)で構文の受理・拒否と文字列の復号結果を Lua 5.5.1 と照合できる。
