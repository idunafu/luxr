//! ヒープに依存しない Lua の命令と実行前の検証。
//!
//! 手書きの命令もコンパイラの出力も [`verify`] を通す。
//! 検証後に環境や文字列の実体を用意するのは VM の役割。
//!
//! ```
//! use luxr_bytecode::{verify, ConstId, Constant, Count::Fixed, Instruction::*, Proto, Reg};
//!
//! let mut proto = Proto::new(1, vec![LoadK(Reg(0), ConstId(0)), Return(Reg(0), Fixed(1))]);
//! proto.constants.push(Constant::Integer(42));
//! let chunk = verify(proto)?;
//! assert_eq!(chunk.root().code.len(), 2);
//! # Ok::<(), luxr_bytecode::VerifyError>(())
//! ```

#![forbid(unsafe_code)]

mod disasm;
mod instruction;
mod verify;

pub use instruction::{
    BinaryOp, CompareOp, ConstId, Count, Instruction, Pc, ProtoId, Reg, UnaryOp, UpvalueId,
};
pub use verify::{VerifiedChunk, VerifyError, VerifyErrorKind, verify};

/// 文字列には NUL や UTF-8 でないバイトも含められる。
#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(Vec<u8>),
}

/// クロージャが共有するセルの取得元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    /// ロード時に VM が束縛する `_ENV`。ルート関数の U0 に限る。
    Env,
    /// 親関数で NEWCELL により用意したセル。
    Local(Reg),
    /// 親クロージャが保持するセル。
    Upvalue(UpvalueId),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Vararg {
    #[default]
    None,
    Anonymous,
    /// 関数入口で余分な引数のテーブルを置く読み取り専用スロット。
    /// テーブルの要素や `n` は書き換えられる。
    Named(Reg),
}

/// ソース ID とバイト範囲 `[start, end)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceSpan {
    pub source: u32,
    pub start: u32,
    pub end: u32,
}

/// ローカル変数の有効区間 `[start, end)`。この間は Open の出力先にできない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub name: Vec<u8>,
    pub slot: Reg,
    pub start: Pc,
    pub end: Pc,
}

/// 検証前の関数。先頭の `params` スロットが固定引数。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Proto {
    pub registers: u16,
    pub params: u16,
    pub vararg: Vararg,
    pub code: Vec<Instruction>,
    pub constants: Vec<Constant>,
    pub children: Vec<Proto>,
    pub captures: Vec<Capture>,
    /// 命令ごとのソース位置。デバッグ情報を省略するときは空。
    pub source_map: Vec<Option<SourceSpan>>,
    pub locals: Vec<Local>,
}

impl Proto {
    pub fn new(registers: u16, code: Vec<Instruction>) -> Self {
        Self {
            registers,
            code,
            ..Self::default()
        }
    }
}
