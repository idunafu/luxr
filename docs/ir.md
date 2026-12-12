# 非 SSA レジスタ IR

[設計方針](design.md)で採用した中間表現は、関数ごとの制御フローグラフ（CFG）と、再代入可能な仮想レジスタを使う。分岐やループを跨ぐ生存変数解析と、GC のルート走査方式の比較に使う。以下の命令名、型名、表記は設計例である。

## 各段階で決めること

| 段階 | 入力から確定する情報 |
| --- | --- |
| AST | 式の構造、括弧、メソッド呼び出し、ソース位置。`return f()` と `return (f())` を区別できる形で保持する |
| 名前解決 | ローカル、捕捉変数（upvalue）、可視な `_ENV` 経由の参照を区別する。読み取り専用の制約、ラベル、閉じる対象のスコープも検査する |
| IR 生成 | 評価順、短絡分岐、必要な結果数、スコープ終了時の処理。`obj():m()` の `obj()` は一度だけ評価する |
| 解析・命令生成 | 生存区間、VM のスロット、連続した引数・結果領域、ジャンプ先、命令位置とソースの対応 |

基本ブロックは命令列と、末尾の制御移転命令（terminator）を一つ持つ。通常の演算は「出力先、入力 1、入力 2」の三番地形式とする。呼び出しや返却は値の列を扱う。

```text
FunctionIr  = entry + blocks + registers + constants + upvalues
BasicBlock  = instructions + terminator
Terminator  = Jump | Branch | Return | TailCall | Unreachable
ValueList   = 固定個の仮想レジスタ列 + 省略可能な可変長の末尾
ResultCount = Fixed(n) | Open
```

`Fixed(n)` は n 個に調整し、余分な値を捨て、不足分を nil で補う。`Fixed(0)` でも呼び出し自体は実行する。`Open` は 0 個を含む実際の個数を維持する。[Lua の式リストの規則](https://www.lua.org/manual/5.5/manual.html#3.4.12)に従い、最後の式だけが複数の値に展開できる。

## 例 1　短絡評価と多値返却

同じ関数を 2 か所から呼び出しても、必要な結果数は異なる。以下の Lua コードはそれぞれ単独で Lua 5.5.1 に渡せる。

```lua
local function run(t, f)
    return t.k or f(), f()
end

local calls = 0
local function f()
    calls = calls + 1
    return 10, 20
end
local a, b, c = run({}, f)
assert(a == 10 and b == 10 and c == 20 and calls == 2)
local d, e, g = run({k = 0}, f)
assert(d == 0 and e == 10 and g == 20 and calls == 3)
local r = table.pack(run({}, function() end))
assert(r.n == 1 and r[1] == nil)
```

`run` の IR は次の形になる。仮想レジスタ `v0` は合流前に上書きできる。Lua では nil と false だけが偽なので、`t.k` が 0 のときも `bb1` を飛ばす。

```text
bb0:
    v0 = GetTable t, "k"
    Branch v0, bb2, bb1
bb1:
    v0 = Call f() -> Fixed(1)
    Jump bb2
bb2:
    p0 = Call f() -> Open
    Return [v0, ...p0]
```

スロットを `R0 = t`、`R1 = f` と割り当てた場合の[独自バイトコード](bytecode.md)の例。`CALL` の引数は「関数兼結果の先頭スロット、引数の個数、要求する結果の個数」。`*` は実行時に決まる個数を表す。

```text
    GETFIELD R2, R0, "k"
    JMPTRUE  R2, L1
    MOVE     R2, R1
    CALL     R2, 0, 1
L1:
    MOVE     R3, R1
    CALL     R3, 0, *
    RETURN   R2, *
```

最後の呼び出し中に GC が走っても `R2` の値は保持する。呼び出しが 0 個返す場合、`RETURN` は `R2` の 1 個だけを返す。最後を `(f())` に変えると結果は常に 1 個に調整され、関数全体で 2 個返す。どちらも先頭に別の式があるので末尾呼び出しにはならない。

## 例 2　返却待ちの値を保護する

`return f()` を末尾呼び出しにできるのは、閉じるべき変数がスコープ内にない場合に限られる。[末尾呼び出しの条件](https://www.lua.org/manual/5.5/manual.html#3.4.10)と[スコープ終了時の規則](https://www.lua.org/manual/5.5/manual.html#3.3.8)を同時に扱う例を示す。

```lua
local closed = false
local function values() return {id = 1}, nil, {id = 2} end
local function run()
    local guard <close> = setmetatable({}, {
        __close = function()
            collectgarbage("collect")
            closed = true
        end
    })
    return values()
end
local r = table.pack(run())
assert(closed and r.n == 3)
assert(r[1].id == 1 and r[2] == nil and r[3].id == 2)
```

ここで `values()` の結果を一時レジスタに置き、`__close` の呼び出しで同じ領域を再利用すると値を失う。[VM の実行設計](vm.md)では、返却開始時に結果の範囲と個数をフレームに保存し、クローズ処理の完了までルートとして走査する。クローズ中のエラーでは保留中の返却を取り消し、残りのクローズ処理とエラー伝播を続ける。

## IR の検証規則案

- 各ブロックの終端は一つ。全ジャンプ先が同じ関数内にあり、各レジスタは読み出しに至るすべての経路で初期化済みとする。
- `Open` の結果は値の列の末尾にのみ置く。初期案では生成したブロック内で次の消費命令に渡す。クローズ処理を挟む場合は先にフレームへ退避する。これで分岐の合流点に異なる長さの一時領域を持ち越さずに済む。
- 各命令の副作用を命令種別から求める。ヒープの読み書き、呼び出し、割り当て、エラー、中断の可能性を含める。例えば [`GetTable` は `__index` を呼べる](https://www.lua.org/manual/5.5/manual.html#2.4)ので、結果が未使用でも無条件には削除できない。
- 通常の CFG に加えて、エラー時に閉じる範囲と中断後の再開先を復元できる情報を保持する。生存変数解析では、これらの経路や外部から参照できるスロットも考慮する。

最初は有効な全スロットを走査する。Stack Map を導入するときの検証条件は[設計上の検討事項](review.md)に記す。

## 本格実装の最適化とスロット割り当て

[クレート構成案](crates.md)では `luxr-ir` が形式と検証規則を定義し、`luxr-compiler` が変換を担当する。非 SSA のまま最適化を段階的に追加し、最適化をすべて無効にした場合も同じ VM で実行できるようにする。

1. **変換パス**　定数の畳み込み、到達不能ブロックの除去、不要な転送の除去を独立して切り替える。演算が Lua の型変換やメタメソッドを呼び得る場合、結果が未使用でもその効果を保つ。各パス後に IR を再検証し、変更した命令や分岐に依存する解析結果を破棄する。
2. **生存変数解析**　ブロックの出口で必要な値を後続ブロックの入口から求め、読み書きを逆向きに辿って変化がなくなるまで繰り返す。再代入は以前の値の生存区間を区切る。クローズ、エラー、中断後に必要な値とデバッグから観測できる変数も含める。
3. **Linear Scan**　生存区間を開始位置順に処理し、使い終えたスロットを再利用する。連続した引数・結果領域や、閉じる対象の順序は制約として扱う。必要な場合は呼び出し前に値を並べ直す。初期の単純な方式と固定枠の大きさ、追加の MOVE 数、コンパイル時間を比較する。
4. **Stack Map**　割り当て後の命令位置と停止段階に対し、参照を含み得る固定スロットを記録する。型が不明な値は候補に含めて実行時にタグを調べる。動的な結果領域や転送中の値は [VM が追加で走査する](vm.md)。

例 1 の最後の `Call` で停止する場合、先頭の結果 `v0` は固定スロット R2 として生きている。呼び出し後の `p0` は R3 以降の実際に返った個数だけ有効になる。この差を保てることをスロット再利用の条件にする。
