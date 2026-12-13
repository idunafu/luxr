macro_rules! operand {
    ($name:ident, $int:ty, $prefix:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub $int);

        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    };
}

operand!(Reg, u16, "R");
operand!(ConstId, u32, "K");
operand!(ProtoId, u32, "P");
operand!(UpvalueId, u16, "U");
operand!(Pc, u32, "");

/// `Fixed(0)` はちょうど 0 個。`Open` の実際の個数に u16 の制限はない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    Fixed(u16),
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    BitNot,
    Len,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Concat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// docs/bytecode.md のオペランド順。ジャンプ先は関数先頭からの絶対位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    LoadK(Reg, ConstId),
    Move(Reg, Reg),
    Clear(Reg, u16),
    Unary(UnaryOp, Reg, Reg),
    Binary(BinaryOp, Reg, Reg, Reg),
    Compare(CompareOp, Reg, Reg, Reg),
    Jmp(Pc),
    JmpTrue(Reg, Pc),
    JmpFalse(Reg, Pc),
    JmpNil(Reg, Pc),
    NewTable(Reg, u32, u32),
    GetTable(Reg, Reg, Reg),
    GetField(Reg, Reg, ConstId),
    SetTable(Reg, Reg, Reg),
    SetField(Reg, ConstId, Reg),
    SetList(Reg, u32, Reg, Count),
    CheckNil(Reg, ConstId),
    NewCell(Reg, Reg),
    GetCell(Reg, Reg),
    SetCell(Reg, Reg),
    GetUp(Reg, UpvalueId),
    SetUp(UpvalueId, Reg),
    Closure(Reg, ProtoId),
    /// 関数の位置、関数自身を含まない引数の個数、結果の要求数。
    Call(Reg, Count, Count),
    Vararg(Reg, Count),
    Return(Reg, Count),
    TailCall(Reg, Count),
    Tbc(Reg),
    Close(Reg),
    ForPrep(Reg, Pc),
    ForLoop(Reg, Pc),
}
