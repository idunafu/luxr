//! VM に依存しないホスト関数の登録と呼び出し。
//!
//! 引数は 0 から始まり、継続に保存した値、その場で追加した値が続く。
//! スロット番号が有効なのは 1 回の呼び出しの間だけ。中断を跨ぐ値は
//! [`Continuation::saved`] に指定し、再開時に [`Context::saved`] で読み直す。
//!
//! ```
//! use luxr_host::{Context, HostResult, Outcome, Registry, Value};
//!
//! fn twice(ctx: &mut dyn Context) -> HostResult {
//!     let Value::Integer(n) = ctx.get(0)? else { return Err("integer expected") };
//!     ctx.push_integer(n.wrapping_mul(2))?;
//!     Ok(Outcome::Return(1))
//! }
//!
//! fn install<R: Registry>(registry: &mut R) -> Result<(), R::Error> {
//!     registry.register(b"twice", twice)
//! }
//! ```

#![forbid(unsafe_code)]

use std::ops::Range;

pub type Slot = usize;
pub type Native = fn(&mut dyn Context) -> HostResult;

/// 固定メッセージ以外の Lua エラーには [`Outcome::Raise`] を使う。
pub type HostResult<T = Outcome> = Result<T, &'static str>;

pub trait Registry {
    type Error;

    fn register(&mut self, name: &[u8], callback: Native) -> Result<(), Self::Error>;
}

/// スロットの内容。文字列はバイト列として借用し、テーブルなどは型だけを返す。
/// 同じオブジェクトを返却・保存するときは [`Context::push_copy`] で複製する。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(&'a [u8]),
    Table,
    Function,
    Thread,
    Userdata,
}

/// push 操作は末尾に保護済みの値を追加し、そのスロット番号を返す。
/// 文字列の借用は次の割り当てを跨げない。
///
/// ```compile_fail,E0502
/// use luxr_host::{Context, HostResult, Outcome, Value};
/// fn invalid(ctx: &mut dyn Context) -> HostResult {
///     let Value::String(bytes) = ctx.get(0)? else { return Err("string expected") };
///     ctx.push_string(b"new")?;
///     ctx.push_integer(bytes.len() as i64)?;
///     Ok(Outcome::Return(1))
/// }
/// ```
pub trait Context {
    /// 引数の範囲は `0..arg_count()`。
    fn arg_count(&self) -> usize;
    /// 前の呼び出しで保存した値の範囲。初回は空。
    fn saved(&self) -> Range<Slot>;
    fn get(&self, index: Slot) -> HostResult<Value<'_>>;

    fn push_nil(&mut self) -> HostResult<Slot>;
    fn push_boolean(&mut self, value: bool) -> HostResult<Slot>;
    fn push_integer(&mut self, value: i64) -> HostResult<Slot>;
    fn push_float(&mut self, value: f64) -> HostResult<Slot>;
    fn push_string(&mut self, bytes: &[u8]) -> HostResult<Slot>;
    fn push_copy(&mut self, index: Slot) -> HostResult<Slot>;
    fn push_current(&mut self) -> HostResult<Slot>;

    fn is_main(&self) -> bool;
    fn is_yieldable(&self) -> bool;
}

/// 再開時の引数は子の結果列または resume の引数列になる。
#[derive(Clone, Debug)]
pub struct Continuation {
    pub callback: Native,
    pub saved: Range<Slot>,
}

/// VM に引き継ぐ操作。範囲はすべて終端を含まない。
#[derive(Debug)]
pub enum Outcome {
    /// 末尾の指定個数を返す。途中の nil も 1 個に数える。
    Return(usize),
    /// nil を含む任意の値でエラーを送る。
    Raise(Slot),
    Yield {
        values: Range<Slot>,
        /// 省略時は resume の引数をそのまま返す。
        then: Option<Continuation>,
    },
    Call {
        function: Slot,
        args: Range<Slot>,
        then: Continuation,
        /// 子の実行中、このホスト境界を跨ぐ yield を許すか。
        yieldable: bool,
    },
    /// 成功時は true と子の結果列、失敗時は false とエラー値を返す。
    Protected {
        function: Slot,
        args: Range<Slot>,
        handler: Option<Slot>,
    },
    Resume {
        thread: Slot,
        args: Range<Slot>,
    },
    Close(Slot),
}

/// すべての引数を渡して中断し、再開時の引数をそのまま返す。
pub fn yield_now(ctx: &mut dyn Context) -> HostResult {
    Ok(Outcome::Yield {
        values: 0..ctx.arg_count(),
        then: None,
    })
}

pub fn pcall(ctx: &mut dyn Context) -> HostResult {
    if ctx.arg_count() == 0 {
        return Err("value expected");
    }
    Ok(Outcome::Protected {
        function: 0,
        args: 1..ctx.arg_count(),
        handler: None,
    })
}

pub fn xpcall(ctx: &mut dyn Context) -> HostResult {
    if ctx.arg_count() < 2 || !matches!(ctx.get(1)?, Value::Function) {
        return Err("error handler must be a function");
    }
    Ok(Outcome::Protected {
        function: 0,
        args: 2..ctx.arg_count(),
        handler: Some(1),
    })
}

/// ソース位置を付加せず、エラー値をそのまま渡す。
pub fn error(ctx: &mut dyn Context) -> HostResult {
    let slot = if ctx.arg_count() == 0 {
        ctx.push_nil()?
    } else {
        0
    };
    Ok(Outcome::Raise(slot))
}

fn check_thread(ctx: &dyn Context) -> HostResult<()> {
    if ctx.arg_count() == 0 || !matches!(ctx.get(0)?, Value::Thread) {
        return Err("thread expected");
    }
    Ok(())
}

pub fn resume(ctx: &mut dyn Context) -> HostResult {
    check_thread(ctx)?;
    Ok(Outcome::Resume {
        thread: 0,
        args: 1..ctx.arg_count(),
    })
}

pub fn close(ctx: &mut dyn Context) -> HostResult {
    if ctx.arg_count() == 0 {
        return Ok(Outcome::Close(ctx.push_current()?));
    }
    check_thread(ctx)?;
    Ok(Outcome::Close(0))
}

/// 現在実行しているコルーチンについて判定する。
pub fn isyieldable(ctx: &mut dyn Context) -> HostResult {
    if ctx.arg_count() != 0 {
        return Err("expected no arguments");
    }
    ctx.push_boolean(ctx.is_yieldable())?;
    Ok(Outcome::Return(1))
}

pub fn running(ctx: &mut dyn Context) -> HostResult {
    ctx.push_current()?;
    ctx.push_boolean(ctx.is_main())?;
    Ok(Outcome::Return(2))
}
