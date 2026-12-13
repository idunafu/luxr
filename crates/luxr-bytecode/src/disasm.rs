use crate::{Capture, Constant, Count, Instruction, Instruction::*, Proto, VerifiedChunk};
use std::fmt::{self, Write};

impl VerifiedChunk {
    /// 子関数を含めた命令列。長いバイト列も参照回数によらず定数表で一度だけ表示する。
    pub fn disassemble(&self) -> String {
        let mut out = String::new();
        function(&mut out, self.root(), "root").expect("writing to a String");
        out
    }
}

fn function(out: &mut String, proto: &Proto, name: &str) -> fmt::Result {
    writeln!(
        out,
        "function {name} (registers={}, params={}, vararg={:?})",
        proto.registers, proto.params, proto.vararg
    )?;
    for (i, capture) in proto.captures.iter().enumerate() {
        write!(out, "  U{i} = ")?;
        match capture {
            Capture::Env => writeln!(out, "_ENV")?,
            Capture::Local(r) => writeln!(out, "parent {r}")?,
            Capture::Upvalue(u) => writeln!(out, "parent {u}")?,
        }
    }
    for (i, constant) in proto.constants.iter().enumerate() {
        writeln!(out, "  K{i} = {constant}")?;
    }
    for (pc, op) in proto.code.iter().enumerate() {
        writeln!(out, "{pc:04}  {op}")?;
    }
    for (id, child) in proto.children.iter().enumerate() {
        out.push('\n');
        function(out, child, &format!("{name}/P{id}"))?;
    }
    Ok(())
}

impl fmt::Display for Constant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nil => f.write_str("nil"),
            Self::Boolean(v) => write!(f, "{v}"),
            Self::Integer(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v:?}"),
            Self::String(bytes) => write!(f, "\"{}\"", bytes.escape_ascii()),
        }
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed(n) => write!(f, "{n}"),
            Self::Open => f.write_str("*"),
        }
    }
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadK(a, k) => write!(f, "LOADK     {a}, {k}"),
            Move(a, b) => write!(f, "MOVE      {a}, {b}"),
            Clear(a, n) => write!(f, "CLEAR     {a}, {n}"),
            Unary(op, a, b) => write!(f, "UNARY     {op:?}, {a}, {b}"),
            Binary(op, a, b, c) => write!(f, "BINARY    {op:?}, {a}, {b}, {c}"),
            Compare(op, a, b, c) => write!(f, "COMPARE   {op:?}, {a}, {b}, {c}"),
            Jmp(l) => write!(f, "JMP       {l}"),
            JmpTrue(a, l) => write!(f, "JMPTRUE   {a}, {l}"),
            JmpFalse(a, l) => write!(f, "JMPFALSE  {a}, {l}"),
            JmpNil(a, l) => write!(f, "JMPNIL    {a}, {l}"),
            NewTable(a, seq, rec) => write!(f, "NEWTABLE  {a}, {seq}, {rec}"),
            GetTable(a, b, c) => write!(f, "GETTABLE  {a}, {b}, {c}"),
            GetField(a, b, k) => write!(f, "GETFIELD  {a}, {b}, {k}"),
            SetTable(a, b, c) => write!(f, "SETTABLE  {a}, {b}, {c}"),
            SetField(a, k, c) => write!(f, "SETFIELD  {a}, {k}, {c}"),
            SetList(a, i, b, n) => write!(f, "SETLIST   {a}, {i}, {b}, {n}"),
            CheckNil(a, k) => write!(f, "CHECKNIL  {a}, {k}"),
            NewCell(a, b) => write!(f, "NEWCELL   {a}, {b}"),
            GetCell(a, b) => write!(f, "GETCELL   {a}, {b}"),
            SetCell(a, b) => write!(f, "SETCELL   {a}, {b}"),
            GetUp(a, u) => write!(f, "GETUP     {a}, {u}"),
            SetUp(u, a) => write!(f, "SETUP     {u}, {a}"),
            Closure(a, p) => write!(f, "CLOSURE   {a}, {p}"),
            Call(a, n, m) => write!(f, "CALL      {a}, {n}, {m}"),
            Vararg(a, n) => write!(f, "VARARG    {a}, {n}"),
            Return(a, n) => write!(f, "RETURN    {a}, {n}"),
            TailCall(a, n) => write!(f, "TAILCALL  {a}, {n}"),
            Tbc(a) => write!(f, "TBC       {a}"),
            Close(a) => write!(f, "CLOSE     {a}"),
            ForPrep(a, l) => write!(f, "FORPREP   {a}, {l}"),
            ForLoop(a, l) => write!(f, "FORLOOP   {a}, {l}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BinaryOp, CompareOp, ConstId as K, Count::*, Pc, ProtoId, Reg as R, UnaryOp,
        UpvalueId as U, Vararg, verify,
    };

    #[test]
    fn shows_each_instruction_in_operand_order_with_child_and_capture_sources() {
        let mut root = Proto::new(
            6,
            vec![
                LoadK(R(2), K(0)),
                Move(R(1), R(2)),
                Clear(R(2), 3),
                Unary(UnaryOp::Len, R(2), R(1)),
                Binary(BinaryOp::FloorDiv, R(2), R(1), R(0)),
                Compare(CompareOp::Ne, R(1), R(2), R(3)),
                Jmp(Pc(7)),
                JmpTrue(R(1), Pc(9)),
                JmpFalse(R(2), Pc(9)),
                JmpNil(R(1), Pc(11)),
                NewTable(R(0), 3, 5),
                GetTable(R(2), R(0), R(1)),
                GetField(R(2), R(0), K(0)),
                SetTable(R(0), R(1), R(2)),
                SetField(R(0), K(0), R(2)),
                SetList(R(0), 1, R(2), Fixed(3)),
                CheckNil(R(1), K(0)),
                NewCell(R(3), R(4)),
                GetCell(R(4), R(3)),
                SetCell(R(3), R(4)),
                GetUp(R(4), U(0)),
                SetUp(U(0), R(4)),
                Closure(R(4), ProtoId(0)),
                Tbc(R(4)),
                Close(R(4)),
                Clear(R(3), 1),
                ForPrep(R(0), Pc(28)),
                ForLoop(R(0), Pc(27)),
                JmpTrue(R(4), Pc(32)),
                Call(R(4), Fixed(0), Fixed(1)),
                Vararg(R(5), Open),
                Return(R(4), Open),
                TailCall(R(4), Fixed(0)),
            ],
        );
        root.params = 1;
        root.vararg = Vararg::Anonymous;
        root.constants.push(Constant::String(vec![0, 255, b'"']));
        root.captures.push(Capture::Env);
        let mut child = Proto::new(0, vec![Return(R(0), Fixed(0))]);
        child.captures = vec![Capture::Local(R(3)), Capture::Upvalue(U(0))];
        root.children.push(child);
        let output = verify(root).unwrap().disassemble();
        assert_eq!(
            output,
            r#"function root (registers=6, params=1, vararg=Anonymous)
  U0 = _ENV
  K0 = "\x00\xff\""
0000  LOADK     R2, K0
0001  MOVE      R1, R2
0002  CLEAR     R2, 3
0003  UNARY     Len, R2, R1
0004  BINARY    FloorDiv, R2, R1, R0
0005  COMPARE   Ne, R1, R2, R3
0006  JMP       7
0007  JMPTRUE   R1, 9
0008  JMPFALSE  R2, 9
0009  JMPNIL    R1, 11
0010  NEWTABLE  R0, 3, 5
0011  GETTABLE  R2, R0, R1
0012  GETFIELD  R2, R0, K0
0013  SETTABLE  R0, R1, R2
0014  SETFIELD  R0, K0, R2
0015  SETLIST   R0, 1, R2, 3
0016  CHECKNIL  R1, K0
0017  NEWCELL   R3, R4
0018  GETCELL   R4, R3
0019  SETCELL   R3, R4
0020  GETUP     R4, U0
0021  SETUP     U0, R4
0022  CLOSURE   R4, P0
0023  TBC       R4
0024  CLOSE     R4
0025  CLEAR     R3, 1
0026  FORPREP   R0, 28
0027  FORLOOP   R0, 27
0028  JMPTRUE   R4, 32
0029  CALL      R4, 0, 1
0030  VARARG    R5, *
0031  RETURN    R4, *
0032  TAILCALL  R4, 0

function root/P0 (registers=0, params=0, vararg=None)
  U0 = parent R3
  U1 = parent U0
0000  RETURN    R0, 0
"#
        );
    }

    #[test]
    fn preserves_the_difference_between_constant_kinds() {
        assert_eq!(Constant::Nil.to_string(), "nil");
        assert_eq!(Constant::Boolean(false).to_string(), "false");
        assert_eq!(Constant::Integer(42).to_string(), "42");
        assert_eq!(Constant::Float(42.0).to_string(), "42.0");
        assert_eq!(Constant::Float(-0.0).to_string(), "-0.0");
        assert_eq!(Constant::String(b"42".to_vec()).to_string(), "\"42\"");
    }
}
