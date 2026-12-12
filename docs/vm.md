# VM の実行設計　スタック、CallFrame、継続状態

初期実装では関数ごとにレジスタ領域を分け、捕捉変数を共有セルに置く。本格実装で配置を変えても、[バイトコード](bytecode.md)の呼び出し規約と中断・再開の意味を保つ。[クレート構成案](crates.md)ではフレームと継続状態を `luxr-vm` が所有する。

## コルーチンとフレーム

コルーチンごとに `Vec<Value>` を一つ持つ。各関数はその一部をレジスタとして使う。関数呼び出し、メタメソッドの呼び出し、別のコルーチンへの切り替えは VM の実行ループが処理する。中断後に必要な情報はすべて VM に戻してから Rust の関数を抜ける。

```text
Thread
  stack       値の連続領域。添字はこのコルーチン内で絶対位置
  frames      呼び出し順に並ぶ Lua フレームとホスト関数のフレーム
  to_close    閉じる対象のスロットを登録順に保持
  status      New / Running / Waiting / Suspended / Returned / Failed
  transfer    yield、resume、終了、失敗で相手に渡す値

LuaFrame
  closure     実行するクロージャ。関数のコードと捕捉変数に到達できる
  base        R0 の絶対位置
  limit       固定レジスタ領域の終端。base + 関数のレジスタ数
  pc          次に読む命令のインデックス
  open        個数が実行時に決まる結果の範囲。なければ None
  varargs     余分な引数の範囲、または名前付き引数テーブル
  close_base  入口での to_close の長さ
  pending     未完了の操作、その命令の位置、子の結果を受け取る方法
```

`Rk = stack[base + k]`。範囲はすべて終端を含まない。`limit` は固定枠の終端を示し、可変個の結果数は `open` の開始位置と終端から得る。0 個の結果も空の範囲として表せる。スタック拡張や GC を跨ぐ位置には添字を使う。

最初の `resume` で `New` から `Running` へ進む。別のコルーチンを再開した側は `Waiting`、自分から yield した側は `Suspended` になる。Lua の `coroutine.status` ではそれぞれ `normal` と `suspended` を返す。再開の対象にできるのは `New` と `Suspended` だけで、`Returned` と `Failed` はどちらも `dead` として見える。

### 呼び出し規約

初期実装では呼び出し元と呼び出し先のレジスタを重ねない。引数コピーのコストは増えるが、呼び出し元の一時値、中断中の操作、可変長の結果の所有者が明確になる。

1. `CALL A, n, m` で `R[A]` とそれに続く n 個の引数を読む。呼び出し元に結果の書き込み先 A と要求数 m を記録する。呼び出し可能性の判定と `__call` の引数追加にも元の値が必要になる。
2. 呼び出し元の使用領域の末尾に子の領域を確保する。固定枠を nil で初期化して引数を渡す。不足分は nil、余分な引数は可変長引数を受ける場合だけ保存する。
3. 子の結果を確定し、必要なクローズ処理を済ませる。`Fixed(m)` なら切り詰めか nil 補充を行い、`Open` なら実際の個数を保存する。返却先の拡張が子の領域と重なる場合は、保護した一時領域を経由する。
4. 子を取り除き、親の `pending` に従って結果を配置する。受け渡しの途中も元か先のどちらかが必ず値を保持する。不要な引数・一時値を消し、動的な末尾を切り詰める。

```text
親の base = 10、固定枠 4、CALL R2, 1, 2
絶対位置       10    11    12    13  │ 14    15    16
呼び出し中    親R0  親R1   関数   引数 │ 子R0  子R1  子R2
返却後        親R0  親R1   値1    値2 │ 解放
```

[末尾呼び出し](https://www.lua.org/manual/5.5/manual.html#3.4.10)では引数と呼び出し先を先に保護し、現在のフレームを置換する。元の親が待っている結果数を引き継ぐ。`return (f())`、`return x, f()`、閉じる対象がスコープ内にある `return f()` は通常の呼び出しと返却にする。

## 命令の途中で Lua を呼ぶ場合

フェッチ時に現在位置を保存し、`pc` を次の命令に進める。追加の呼び出しが必要なら、親の `pending` を設定してから子フレームへ移る。子が正常に戻ったら保存した処理を完了してから次をフェッチする。エラー時は成功時の書き込みを行わず、保護境界を探す。

| 保存する処理の例 | 使う場面 | 戻ったときの動作 |
| --- | --- | --- |
| `Call(dst, count)` | 通常の呼び出し | 結果数を調整して配置する |
| `StoreOne(dst)` | `__index`、`__add` など | 先頭の値か nil を一度だけ格納する |
| `Discard` | `__newindex` | 元の代入は完了済み。追加の直接書き込みをしない |
| `Compare(dst, invert)` | 比較メタメソッド | 真偽値に変換し、必要なら反転する |
| `Closing(reason, boundary, remaining)` | スコープ退出、返却、エラー伝播 | 未処理の対象から閉じる処理を続ける |
| `Protected(handler, ...)` | `pcall`、`xpcall` | 成功時は true と結果列、捕捉時は false とエラー値を返す |

継続状態は「子が戻ったら何をするか」を表す。上位の呼び出しも待っている場合があるので、フレームごとに保存する。単純な命令は `pending` を作らず完了できる。ホスト関数は通常の即時返却と、再開に必要な状態を登録して VM に制御を渡す操作を区別する。再開に対応しないホスト境界を跨ぐ yield はエラーにする。

### 例　1 回の return で 2 回中断する

最初は `__index`、次は `__close` が中断する。2 回の中断中にそれぞれ GC を実行する。以下は Lua 5.5.1 で単独実行できる。[対応する命令列と位置](bytecode.md)も参照。

```lua
local function run(t, f, g)
    local guard <close> = g
    return t.k or f(), f()
end

local reads, calls, closes = 0, 0, 0
local t = setmetatable({}, {__index = function()
    reads = reads + 1
    return coroutine.yield("index")
end})
local function f()
    calls = calls + 1
    return {n = calls}, nil, 20
end
local g = setmetatable({}, {__close = function()
    closes = closes + 1
    coroutine.yield("close")
end})

local co = coroutine.create(run)
local ok, msg = coroutine.resume(co, t, f, g)
assert(ok and msg == "index" and calls == 0)
collectgarbage("collect")
ok, msg = coroutine.resume(co, false)
assert(ok and msg == "close" and calls == 2)
collectgarbage("collect")
local r = table.pack(coroutine.resume(co))
assert(r.n == 5 and r[1] and r[2].n == 1 and r[3].n == 2)
assert(r[4] == nil and r[5] == 20 and reads == 1 and closes == 1)
```

### 中断時に保存する情報

| 時点 | `run` で保持するもの | 再開時の処理 |
| --- | --- | --- |
| `"index"` で中断 | 命令 2 の `StoreOne(R4)`、次の PC は 3 | `resume(co, false)` の false が yield の戻り値となり、`__index` から戻って R4 に入る。命令 3 から分岐を判定する |
| `"close"` で中断 | 命令 8 の `Closing` と保護した 4 個の結果。guard は処理開始済み | `__close` の残りを完了し、保存した 4 個の結果を渡す。命令 8 を再実行しない |
| 終了 | 呼び出し元に転送する値 | `coroutine.resume` が成功フラグを付けるので戻り値は 5 個。途中の nil も 1 個に数える |

## スコープを抜ける処理とエラー

- `<close>` と汎用 for の第 4 の値は登録時に検査する。nil と false は無視する。退出時は対象を逆順に処理し、各対象を登録列から外してから `__close` を呼ぶ。中断やエラーの後も同じ対象を二度閉じない。
- 退出の理由は通常の続行、返却待ちの値列、伝播中のエラー値に分ける。返却値はクローズ前に確定し、捕捉変数が変更されても影響を受けない領域に保持する。クローズ中のエラーは返却を取り消し、残りを閉じる。
- [保護呼び出し](https://www.lua.org/manual/5.5/manual.html#2.3)の境界とハンドラは VM に記録する。通常の実行時エラーで `xpcall` のハンドラを呼ぶ時点では失敗したフレームを残す。Lua のエラー値は文字列以外も保持し、Rust の panic を Lua の例外機構に使わない。
- [コルーチン](https://www.lua.org/manual/5.5/manual.html#2.6)の未捕捉エラーでは `Failed` とし、`resume` は false とエラー値を返す。フレームと未処理のクローズ対象を保持する。`coroutine.close` による明示終了、`wrap` のエラー時の終了、実行中の自分自身を閉じる Lua 5.5 の操作を区別する。[終了時の規則](https://www.lua.org/manual/5.5/manual.html#pdf-coroutine.close)

```lua
local seen = {}
local function guard(name)
    return setmetatable({}, {__close = function(_, err)
        seen[#seen + 1] = name .. ":" .. err
    end})
end
local co = coroutine.create(function()
    local a <close> = guard("a")
    local b <close> = guard("b")
    error("fail", 0)
end)
local ok, err = coroutine.resume(co)
assert(not ok and err == "fail" and #seen == 0)
ok, err = coroutine.close(co)
assert(not ok and err == "fail" and table.concat(seen, ",") == "b:fail,a:fail")
```

## 捕捉変数と GC

初期実装では、クロージャが捕捉するローカル変数の値を GC 管理の**共有セル**に格納する。その宣言を実行するたびに新しいセルを作り、同じ変数を読む複数のクロージャは同じセルを保持する。ループの別の反復は別のセルを得る。元の関数内の読み書きもセル経由に統一する。再帰する `local function` はセルを先に作り、その後で関数を格納する。

セル用スロットには VM 内部専用の `Value` のタグでハンドルを保持する。Lua の式、呼び出しの引数、デバッグ API には中の値を見せる。セルへの格納にも書き込みバリアを適用する。セルと `<close>` の登録は別々に管理し、スコープ終了時にはクロージャが値を保持していてもクローズ処理を行う。

以前の候補だった「コルーチンとスロット位置」で開いた upvalue を表す方式なら、捕捉前の割り当てを省ける。ただし所有コルーチンを強参照すると、その全フレームが残り得る。採用するには、コルーチンだけを回収するときに生きている捕捉値を切り離す処理が必要になる。[公式実装の upvalue 走査](https://www.lua.org/source/5.5/lgc.c.html#remarkupvals)も参考になる。次の例はこの違いを調べる参照実装との比較用である。

```lua
local threads = setmetatable({}, {__mode = "v"})
local function make()
    local co = coroutine.create(function()
        local x = {n = 0}
        coroutine.yield(function() x.n = x.n + 1 return x.n end)
    end)
    threads[1] = co
    local ok, inc = coroutine.resume(co)
    assert(ok)
    return inc
end
local inc = make()
collectgarbage("collect")
assert(threads[1] == nil and inc() == 1 and inc() == 2)
```

### ルート走査の範囲

メイン、実行中、再開元のコルーチンを保護する。中断・失敗したコルーチンは到達可能な場合にフレームを辿る。初期は有効な固定枠、可変長引数、動的な結果列、クロージャ、捕捉セル、保留中の返却・エラー・転送値、ホスト継続が持つ参照を走査する。不要になったスロットは nil で消す。

[GC のルート規約](gc.md)に従い、実行中のスタックをルートとして扱う期間と、休止中のヒープ上の参照として扱う期間の切り替えを Collector に通知する。受け渡し先の保護を確立してから元の保護を外し、切り替え中の回収で値を失わないようにする。

## 本格実装で比較する方式

### 引数領域を共有する呼び出し

通常の Lua 関数への `CALL A, n, m` では親の `R[A+1]` を子の `R0` にできる。例えば親の base が 10 のとき、`CALL R2, 1, 2` の引数は絶対位置 13 にある。独立方式では位置 14 にコピーする。共有方式では子の base を 13 に設定し、位置 12 を結果先頭として保持する。

- 親の生存値、保留中の処理、開いた upvalue と重なる範囲は上書きできない。命令ごとにコンパイラが示す再利用可能な範囲を検査し、安全を確認できない呼び出しでは独立方式を使う。
- 子が使う領域の走査責任を明確にし、中断中も親が所有する値を保持する。子を閉じる前に結果を確定し、重なりに対応した転送を行う。親の結果スロットを子の後片付けで消さない。
- 多引数、深い再帰、末尾再帰、コルーチンの中断を含む負荷で、コピーしたバイト数とスタックのピークを測る。共有できた呼び出しの割合も記録する。

### 捕捉時に開く upvalue

実際にクロージャを生成するまで共有セルの割り当てを遅らせる候補。`NEWCELL` は変数の新しい生存期間の開始を表し、実体化の時点は VM が選べるようにする。

1. 最初の捕捉で、コルーチンの識別子と絶対スロット位置を持つ開いた upvalue を作る。同じ生存期間の変数は既存の upvalue を共有する。
2. スコープ退出、スロット再利用、末尾呼び出しでの置換の前に値を upvalue 本体へ移し、閉じた状態にする。通常の `CLOSE` が出ない退出にも対応するため、変数の有効区間と退出先の情報を使う。Lua の `__close` 呼び出しとは独立に処理する。
3. 所有コルーチンより長く生きる upvalue があれば、参照先の値を走査し、コルーチンのスタックを破棄する前に切り離す。GC の移動・参照更新規約をこの処理にも適用する。

同じ変数を複数の関数が共有する場合と、同じスロットを別の反復で再利用する場合を一つの例で検査する。

```lua
local pairs_of_functions = {}
for i = 1, 3 do
    local x = i
    pairs_of_functions[i] = {
        read = function() return x end,
        add = function(n) x = x + n end
    }
end
pairs_of_functions[1].add(10)
collectgarbage("collect")
assert(pairs_of_functions[1].read() == 11)
assert(pairs_of_functions[2].read() == 2 and pairs_of_functions[3].read() == 3)
```

### Stack Map で走査範囲を絞る

[コンパイラの生存解析](ir.md)で求めた固定スロットの集合に、VM だけが知る動的な範囲を加える。命令の途中で停止した場合は `pending` に保存した命令位置と処理段階を使う。例えば命令 7 の呼び出し中は R4 が必要で、命令 8 でクローズ中なら保護された結果列全体が必要になる。次の PC だけでは区別できない。

対応するマップがない箇所では有効範囲の全走査に戻す。強制移動とデバッグ API の試験を両方式で行い、結果、参照の健全性、走査したスロット数、マップのサイズ、停止時間を比較する。
