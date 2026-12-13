# 設計上の検討事項

[設計方針](design.md)と [GC の初期方針](gc.md)の根拠、試作で得た測定値、今後の比較項目を記録する。数値は小さな Rust の試作で測定した。Phase 1 では [本体のテスト](../crates/luxr-gc/src/table/tests.rs)でも `GcRef`、`Option<GcRef>`、各スロットがそれぞれ 12 バイトであることを確認した。

## 横断レビュー

再帰下降法と Pratt 法、非 SSA IR、レジスタ VM、安定ハンドル、[クレートの分割案](crates.md)は維持できる。以下は実装着手時の確認項目と推奨案である。特に最初の 3 件は Lua のパーサがなくても検証できる。

### GC 単体の段階で確かめること

| 抜けている条件 | 起こり得る問題 | 試作での確認方法 |
| --- | --- | --- |
| [借用と更新 API](gc.md) | 任意の `T` に対する `&T` を公開すると、`Cell<Option<GcRef>>` を通じてバリアを呼ばずに参照を書き換えられる。全走査だけでは記録漏れに気付きにくい | 管理する型の参照フィールドを非公開にして、利用側には読み取り専用の操作を渡す。外部の `Trace` 実装には参照列挙中の変更禁止と更新規約を明記する。記録がなかった所有者も含め、更新前後の全走査とバリア記録を突き合わせる |
| [VM のルートの受け渡し](vm.md) | 移動し得る `Thread` を借用したまま割り当てられない。借用を外すだけでは、一時退避した値を GC が見失う | 模擬スタックを用意し、実行中は VM からルートとして列挙し、休止中は到達可能な `Thread` から辿る。切り替えの前後で強制移動し、転送値だけが保持する子の生存、最後の保護を外した後の回収、参照数の二重計上がないことを検査する |
| 割り当て失敗時の整合性 | 本体、ハンドル表、ルート表、バリア記録、移動先のいずれかの確保に失敗すると、半端な登録や予算のずれが残り得る | 少量のデータで各確保を順に失敗させる。変更前に必要な容量を予約し、失敗時の既存ルート、参照先、空きリスト、実際の予約容量を照合する。移動を見送る経路も試す |

最初の条件は [Rust の内部可変性](https://doc.rust-lang.org/std/cell/index.html)による。小さな Safe Rust の模型で、共有借用経由の更新後に参照列挙の結果が変わり、更新記録が 0 件のままになることを確認した。外部の型が規約に違反しても、ハンドル解決時の検査は省けない。記録漏れによる早すぎる回収と、解放済みメモリへのアクセスを区別する。

### VM と標準ライブラリの接続までに詰めること

- **実行上限とエラー**　固定枠の検証に加え、再帰の深さ、可変長結果、テーブル容量、メタメソッドの循環に上限または終了条件を設ける。上限超過、回復できるメモリ確保失敗、ホスト自体が継続できない状況を区別する。[Lua のエラー処理](https://www.lua.org/manual/5.5/manual.html#2.3)ではメモリ確保エラーに `xpcall` のハンドラを呼ばない。`error(nil)` は文字列のエラー値として伝わる。
- **検証器**　[命令の検証](bytecode.md)に、内部セルを値として返す命令列、登録中の `<close>` スロットを結果で上書きする呼び出しを加える。独自の `Frontend` が返す `Proto` でも拒否できることを確認する。`Open` では、結果の開始位置以降に保護すべき固定スロットが残る配置を検証器で拒否し、実際の結果数による拡張の可否は VM が検査する。
- **GC の再入と終了**　[ファイナライザ](https://www.lua.org/manual/5.5/manual.html#2.5.3)内の割り当てでは強制移動モードでも再帰的に回収を始めず、要求を保留する。`__gc` での yield は許可せず、失敗は警告として扱う。登録順の逆順での実行、復活、VM 終了時の処理も試す。自動回収停止中の強制移動試験では生存判定を伴う回収と配置だけの移動を分ける。
- **標準ライブラリの範囲**　公式バイトコードとの互換性を初期対象外にしても、[`string.dump`](https://www.lua.org/manual/5.5/manual.html#pdf-string.dump) と [`load`](https://www.lua.org/manual/5.5/manual.html#pdf-load) の往復は別途判断が要る。本格実装ではバージョン付きの独自形式から同じ検証器を通し、ロード時に捕捉セルを新しく作る案がある。`require` の Lua ファイル探索と C モジュール読み込みも対応状況を分けて記載する。

### 段階的に導入できる部分

独立したフレーム、共有セル、enum 命令、型別アリーナは比較基準として残せる。有効スロットの全走査は不要な参照を消すことが前提になる。スコープを抜けた値を保持し続けると弱テーブルからの削除やファイナライザの実行にも影響する。Stack Map、命令の圧縮、引数領域の共有、並行化は、この基準で動作を検証してから比較する。

## GC 単体の試作

### 1. ハンドルとルートの境界

`GcRef { index: u32, generation: u32 }` はスロットの再利用を検出できる。ただし、別の VM に同じ番号と世代のスロットがあれば区別できない。また、Rust のローカル変数に `GcRef` をコピーしても GC はその存在を認識できない。

**サイズの実測**　`rustc 1.100.1`、`x86_64-unknown-linux-gnu` で、ハンドルの構成を変えて `size_of` を測った。単位はバイト。

| ハンドルのフィールド | ハンドル単体 | `Value` の既定表現 | `Value` に `#[repr(u8)]` | `Value` に `#[repr(C)]` |
| --- | ---: | ---: | ---: | ---: |
| index と世代が各 u32 | 8 | 16 | 16 | 16 |
| 上記に u32 のヒープ ID を追加 | 12 | 16 | 16 | 24 |
| 上記のヒープ ID を u64 に拡張 | 16 | 24 | 24 | 24 |

測定に使った型の例を示す。実装では対象環境ごとにサイズを検査する。[Rust の型レイアウト](https://doc.rust-lang.org/reference/type-layout.html#the-rust-representation)上、既定の表現で同じサイズが将来も保証されるわけではない。

```rust
#![allow(dead_code)]
use std::mem::size_of;

struct GcRef { heap: u32, index: u32, generation: u32 }
enum Value<H> {
    Nil, Boolean(bool), Integer(i64), Float(f64),
    String(H), Table(H), Function(H), Thread(H), UserData(H), Cell(H),
}
const _: () = assert!(size_of::<Value<GcRef>>() == 16);
fn main() {}
```

**初期方針**　ヒープ ID 付きの 12 バイト案を採る。ハンドルを単独で並べる GC の作業リストは要素あたり 4 バイト増えるため、その容量も計測する。ヒープ ID を `NonZeroU32` にして [VM 内部の共有セル](vm.md)を表すバリアントを加えた場合も `Value` は 16 バイト、`Option<GcRef>` は 12 バイトだった。

同じ環境で型別アリーナを選ぶ根拠も調べた。以下は本体内の管理情報のみで、外部バッファは別途必要になる。

| 試作の型 | 含めた情報 | バイト数 |
| --- | --- | ---: |
| ハンドル表のエントリ | 世代、格納位置、種別 | 12 |
| `StringBody` | 逆引きインデックスと `Box<[u8]>` | 24 |
| `TableBody` | 逆引きインデックス、メタテーブル、配列部の `Vec`、ハッシュ部の `HashMap` | 88 |
| `enum Body { String(StringBody), Table(TableBody) }` | 上記 2 種の本体を格納する共通の要素 | 88 |

全型を同じ配列に格納すると、文字列も 1 要素 88 バイトを占める。型別にすると、この例では文字列 100 万個あたり約 61 MiB を節約できる。ページの空き領域とハンドル表を含む総量はワークロードごとに測る。

**試作結果**　参照を 1 本持つオブジェクトの模型で、借用を割り当て後に使う例と一時ルートをスコープ外に返す例がコンパイル時に拒否された。古い世代と別ヒープの検出、強制移動、ルートを外した循環の回収も確認した。永続ルートと複数型の走査は [GC 単体の試作](gc.md)で検証する。

**世代履歴を捨てると起きる問題**　1 ヒープ、1 スロット、2 ビットの世代番号で、解放済みハンドルの集合を記録する小さな Python モデルを全探索した。世代を周回させる方式に加え、空きスロットの履歴を捨てる方式でも古いハンドルが再び有効になった。後者では世代上限に達する前に失敗する。

```text
割り当て      index 0、世代 0 のハンドルを発行
解放          index 0 は空き、次の世代は 1
表の末尾を削除  index 0 の世代履歴を失う
再割り当て     index 0 を世代 0 で新設し、最初のハンドルと衝突
```

履歴を保持し、世代 3 の解放時にスロットを永久に使用停止とする方式では、初期状態を含む到達可能な 9 状態に反例はなかった。この探索で扱ったのは 1 スロットの簡略モデルだけである。Phase 1 の [Lean 4 の証明](verification.md)では複数スロットで任意の有限操作列を扱い、Rust 側では `u32` の上限を含めて検査した。

### 2. 書き込みバリアとテーブルの再配置

[LXR 論文 §3.4](https://www.steveblackburn.org/pubs/papers/lxr-pldi-2022.pdf#page=8) のフィールド単位のバリアは、ある期間の最初の上書き前の値と、期間末の値を使って参照の増減をまとめる。`owner, old, new` だけでは、同じ所有者が持つ複数のスロットを区別できない。スロットの生アドレスを記録すると、テーブルの拡張や配列部とハッシュ部の間の移動で無効になり得る。

**初期方針**　遅延参照カウントでは更新対象のオブジェクト単位で変更前の参照を記録し、期間末に再走査する。通常の強いテーブルではキーと値の両方を数え、同じオブジェクトへの複数の参照を区別する。論理的な参照の増減がない内部再配置を二重計上しない。大きなテーブルの一部だけを書き換える負荷では、スロット単位の記録方式とも比較する。

**判断方法**　次の例を通常実行と強制移動で比較する。GC 単体では記録期間を固定し、挿入、上書き、削除、再配置後に、更新記録から求めた参照の増減を全走査の結果と照合する。

```lua
local key, t = {}, {}
t[key] = {id = 1}
for i = 1, 1000 do t[i] = {} end
t[key] = {id = 2}
collectgarbage("collect")
assert(t[key].id == 2 and t[1] == t[1.0])
```

安定ハンドルを採る場合、移動時にはハンドル表を更新すれば直接参照の書き換えを省ける。原論文の移動先への参照更新コストとは条件が異なる。比較では両 GC に同じハンドル方式を用い、ハンドル表のメモリ使用量も記録する。

## VM と命令セットの検討事項

### 3. 中断できる VM 命令とルート走査

`GetTable` の途中でも [`__index`](https://www.lua.org/manual/5.5/manual.html#2.4) から Lua 関数を呼び、中断し得る。再開時に命令の先頭へ戻ると、メタメソッドの副作用を二度実行してしまう。

**初期方針**　フレームに再開する処理、返却先、要求する結果数、保護すべき値の範囲を保持する。[VM の実行設計](vm.md)では、元のコルーチンだけが回収される場合も考慮し、捕捉変数を共有セルで表す。開いた upvalue をスロット位置で表す方式とは、捕捉される宣言の実行回数、実際のクロージャ生成数、割り当て量を比較する。

**判断方法**　中断中に強制 GC を実行し、再開後の値と呼び出し回数を確認する。[返却中のクローズ処理](ir.md)も同じく、Rust 側の一時変数に依存せず続行できる必要がある。

```lua
local calls = 0
local co = coroutine.create(function()
    local t = setmetatable({}, {__index = function()
        calls = calls + 1
        return coroutine.yield("wait")
    end})
    return t.k + 1
end)
local ok, result = coroutine.resume(co)
assert(ok and result == "wait")
collectgarbage("collect")
ok, result = coroutine.resume(co, 41)
assert(ok and result == 42 and calls == 1)
```

### 4. 呼び出し規約と命令の検証

最初に[バイトコード](bytecode.md)の呼び出しと返却を単体で検証する。命令表現を圧縮するかどうかは、実際の命令列の大きさと実行コストを測ってから決める。

| 観点 | 比較・検査する内容 |
| --- | --- |
| フレーム配置 | 固定枠を分ける方式と引数領域を共有する方式で、深い再帰、多引数、頻繁な中断時のコピー量とスタックのピークを測る。末尾再帰ではフレーム数が増え続けないことを検査する |
| 多値返却 | 0 個、nil 1 個、途中に nil を含む複数個、固定枠を超える個数で比較する。固定個数への調整、引数への展開、クローズ中の中断を含める |
| 無効な命令列 | 範囲外ジャンプ、未生成の可変長結果の消費、閉じる対象を残す末尾呼び出しを実行前に検出する |
| 命令の表現 | enum と固定長形式で命令列の総バイト数、デコードを含む実行時間、定数やジャンプ先に必要な追加命令数を比較する |

## Lua 互換性を広げる前に決めること

### 5. 弱参照とファイナライザを両 GC で共有する範囲

弱キー・強値のテーブルでは、値からキーに参照が戻っていても、その経路だけでキーを生存させてはいけない。[Lua の弱テーブル規則](https://www.lua.org/manual/5.5/manual.html#2.5.4)では文字列や復活したオブジェクトにも固有の扱いがある。

**推奨案**　VM が強参照、弱参照、キーが生存する場合だけ辿る値を分類する。まず Mark-and-Sweep で、新たに到達可能になる値がなくなるまで ephemeron を処理する。RC 側でも完全回収時に同じ規則で判定する。ファイナライザの対象は保護し、GC 内部の借用を解放してから VM 側で実行する。

```lua
local cache = setmetatable({}, {__mode = "k"})
local function put()
    local key = {}
    cache[key] = {key = key}
    return key
end
local key = put()
collectgarbage("collect")
assert(cache[key].key == key)
key = nil
collectgarbage("collect")
assert(next(cache) == nil)
```

**追加の検証**　複数の弱テーブルが連鎖する場合、`__mode` が変わる場合、`__gc` が対象をグローバルに復活させる場合を両 GC で調べる。復活するオブジェクトについて、弱い値からの削除と弱いキーからの削除が異なる回収周期に起こる点も確認する。

### 6. Lua から見える GC 制御

[`collectgarbage`](https://www.lua.org/manual/5.5/manual.html#pdf-collectgarbage) には明示回収や自動回収の停止に加え、増分・世代別モードの切り替え、ステップ実行、パラメータ設定がある。VM 起動時に選ぶ Mark-and-Sweep と LXR は、このモード区分に直接対応しない。

**推奨案**　先に `collect`、`stop`、`restart`、`isrunning`、`count` の挙動を定義する。自動回収の停止中も明示回収できることを確認する。`step`、`incremental`、`generational`、`param` は各 GC で意味と戻り値を再現できる範囲を調べる。未対応の操作は明示的に報告し、互換性の集計に残す。

## 最適化と計測の前に決めること

| 論点 | 推奨案と判断方法 |
| --- | --- |
| Stack Map | 最初は有効な全スロットを走査し、スコープ終了後の不要な値を残さない。生存変数解析を導入する際は、[デバッグから観測できる変数](https://www.lua.org/manual/5.5/manual.html#pdf-debug.getlocal)、捕捉変数、可変長の結果、中断・エラー処理中の値も含める。ルート削減による生存量の差と走査時間を別々に測る |
| ヒープ予算 | 文字列やテーブルの可変長バッファが GC 領域外にあっても容量と増減を計上する。比較時はハンドル表、GC メタデータ、外部バッファの内訳と RSS を併記する。`collectgarbage("count")` の集計範囲も定義する |
| 停止時間 | VM が GC のために停止してから再開するまでを 1 件とする。並行処理の時間は分離する。停止回数、試行回数、分位点の算出方法を残す。停止がない試行は p99 を未定義として扱う |
| 並行化 | 初期の割り当て時 Safepoint だけでは、割り当てを行わないループの停止要求に応えられない。並行化時にループの後方分岐や呼び出しでの停止要求確認を試し、応答時間と通常実行の負荷を測る |

## 横断レビューで追加した差分テスト

各例は Lua 5.5.1 で独立に実行できる。参照実装で得られた結果を、luxr で各機能を導入する際の検査に使う。

### ソースの表現と構文解析

ファイルや `load` から独自の `Frontend` にもソースをバイト列として渡す。[文字列リテラル](https://www.lua.org/manual/5.5/manual.html#3.1)に直接入った不正な UTF-8 や NUL を保持する。次の例で [演算子の優先順位と結合方向](https://www.lua.org/manual/5.5/manual.html#3.4.8)も確かめる。深い入力の試験には括弧の入れ子に加え、右結合のべき乗が連なる式と、構文解析後の木が深くなる長い左結合の式を含める。後続の名前解決と IR 生成でも Rust のスタックを使い切らないことを確認する。

```lua
local bytes = string.char(255, 0)
local f = assert(load("return '" .. bytes .. "', -2^2, 2^3^2", "expr", "t"))
local s, x, y = f()
assert(s == bytes and x == -4 and y == 512)
```

### 共有メタテーブルと書き込みバリア

`mt.__mode` を変更すると、書き込んだ `mt` 以外のテーブルでも[参照の強さ](https://www.lua.org/manual/5.5/manual.html#2.5.4)が変わる。変更された所有者だけを再走査する方式ではこの変化を見落とす。RC 導入時は影響するテーブルを再分類してから参照数を確定する。まず全体を再走査し、後で依存先を記録する方式と比較できる。変更の反映に猶予があるため、最初の回収直後の状態は固定しない。

弱キー・強値のテーブルでは、テーブルとキーが生きている限り値も生かす必要がある。条件付き参照を通常のカウントから外す場合、到達可能性の判定が済むまで候補を解放しない。部分回収でも、値への参照がこのエントリにしかない例を試す。

```lua
local mt = {}
local a = setmetatable({{}}, mt)
local b = setmetatable({{}}, mt)
collectgarbage("collect")
assert(a[1] and b[1])
mt.__mode = "v"
collectgarbage("collect")
collectgarbage("collect")
assert(a[1] == nil and b[1] == nil)
```

### テーブルの削除と反復

[`next`](https://www.lua.org/manual/5.5/manual.html#pdf-next) では反復中に現在のキーを削除できる。直前のキーを削除した後でも次の位置を特定できる設計が必要になる。削除済みキーの位置を残す場合、キーへの強参照が残り続けないことも検査する。

```lua
local t = {[{}] = 1, [{}] = 2, [{}] = 3}
local seen = {}
for k, v in pairs(t) do
    assert(not seen[v])
    seen[v] = true
    t[k] = nil
    collectgarbage("collect")
end
assert(seen[1] and seen[2] and seen[3] and next(t) == nil)
```

### ホスト関数からの呼び出しと yield

ホスト関数が Lua の結果を待つ継続と、その境界を跨ぐ [yield の許可](https://www.lua.org/manual/5.5/manual.html#pdf-coroutine.isyieldable)を別々に管理する。Lua 5.5.1 の [`pcall` の本体](https://www.lua.org/source/5.5/lbaselib.c.html#luaB_pcall)は中断でき、[`table.sort` の比較関数](https://www.lua.org/source/5.5/ltablib.c.html#sort_comp)は中断できない。`isyieldable` と実際の yield に同じ判定を使い、エラー後は元の許可状態に戻す。

```lua
local co = coroutine.create(function()
    local ok, v = pcall(function()
        assert(coroutine.isyieldable())
        return coroutine.yield("pause")
    end)
    assert(ok and v == 42)
    local allowed
    ok = pcall(table.sort, {2, 1}, function()
        allowed = coroutine.isyieldable()
        coroutine.yield("unexpected")
    end)
    assert(not ok and allowed == false and coroutine.isyieldable())
    return "done"
end)
local ok, v = coroutine.resume(co)
assert(ok and v == "pause")
ok, v = coroutine.resume(co, 42)
assert(ok and v == "done" and coroutine.status(co) == "dead")
```

### 名前付き可変長引数のテーブル

関数入口で常にテーブルを作る初期案には、[`debug.getlocal` の負の添字](https://www.lua.org/manual/5.5/manual.html#pdf-debug.getlocal)から見える差がある。`debug` 対応時は、[テーブルを省略する条件](https://www.lua.org/manual/5.5/manual.html#3.4.11)をコンパイラから VM に伝える。さらに Lua 5.5.1 の [`...` の展開](https://www.lua.org/source/5.5/ltm.c.html#luaT_getvarargs)は実テーブルの `n` と要素を直接読み、欠けた値に `__index` を使わない。`n` が浮動小数点数の `2.0` でもエラーになる。

```lua
local function indexed(...args)
    local _, first = debug.getlocal(1, -1)
    return args.n, first
end
local n, first = indexed(7)
assert(n == 1 and first == 7)
local function materialized(count, ...args)
    assert(debug.getlocal(1, -1) == nil)
    setmetatable(args, {__index = function() error("unexpected lookup") end})
    args.n = count
    return ...
end
local r = table.pack(materialized(2, 7))
assert(r.n == 2 and r[1] == 7 and r[2] == nil)
assert(not pcall(materialized, 2.0, 7))
```

### 数値演算と標準ライブラリの差し替え

[整数の演算](https://www.lua.org/manual/5.5/manual.html#3.4.1)と[シフト](https://www.lua.org/manual/5.5/manual.html#3.4.2)の境界値を IR の定数畳み込みと VM の両方で比較する。また、[文字列の算術変換](https://www.lua.org/manual/5.5/manual.html#3.4.3)は文字列ライブラリがメタメソッドで提供する。標準ライブラリを選べる設計では型ごとのメタテーブルを登録できる経路が必要になる。同じコードの `"2" + 1` を無条件に `3` に畳み込むと、ライブラリを外した場合やメタメソッドを差し替えた場合に結果が変わる。

```lua
assert(-3 // 2 == -2 and -3 % 2 == 1)
assert(math.mininteger // -1 == math.mininteger)
assert(1 << 64 == 0 and 1 >> -1 == 2)
assert(math.maxinteger ~= 2.0 ^ 63)
local function add() return "2" + 1 end
assert(add() == 3)
local mt = debug.getmetatable("")
debug.setmetatable("", nil)
local ok = pcall(add)
debug.setmetatable("", mt)
assert(not ok and add() == 3)
```

### 複数のグローバル宣言

既存の値が非 nil なら[再初期化エラー](https://www.lua.org/manual/5.5/manual.html#3.3.7)になる。[Lua 5.5.1 の実装](https://www.lua.org/source/5.5/lparser.c.html#initglobal)は右辺を評価した後、右端の変数から順に検査と代入を行う。途中で失敗しても既に書いた値は残る。次の例の `b` の値は参照実装との比較用に記録し、仕様で保証されるエラーの有無とは分けて扱う。

```lua
local env = {a = 1}
local f = assert(load("global a, b = 11, 22", "globals", "t", env))
assert(not pcall(f))
assert(env.a == 1 and env.b == 22)
```
