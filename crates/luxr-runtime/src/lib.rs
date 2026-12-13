//! Lua の値と、GC 上の文字列・テーブル・共有セル。
//! 実行系が所有する関数とコルーチンはハンドルだけで表現する。

#![forbid(unsafe_code)]

mod number;
mod table;
mod value;

pub use number::*;
pub use table::Table;
pub use value::{LuaString, SharedCell, Value, ValueType};

use luxr_gc::HandleError;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    Gc(HandleError),
    NilKey,
    NaNKey,
    InvalidKey,
    TableOverflow,
    InternalCell,
    AllocationFailed,
}

impl From<HandleError> for RuntimeError {
    fn from(error: HandleError) -> Self {
        Self::Gc(error)
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gc(error) => return error.fmt(f),
            Self::NilKey => "table index is nil",
            Self::NaNKey => "table index is NaN",
            Self::InvalidKey => "invalid key to 'next'",
            Self::TableOverflow => "table overflow",
            Self::InternalCell => "internal cell used as a Lua value",
            Self::AllocationFailed => "not enough memory",
        })
    }
}

impl std::error::Error for RuntimeError {}
