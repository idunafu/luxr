//! コンパイラの出力を待たずに、設計文書の命令列を公開 API から組み立てる。

use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{
    Capture, ConstId as K, Constant, Local, Pc, Proto, ProtoId, Reg as R, SourceSpan, UpvalueId,
    Vararg, VerifyErrorKind, verify,
};

#[test]
fn open_results_flow_through_an_argument_prefix_to_a_tail_call() {
    // function(f,g) return g(1, f()) end
    let mut p = Proto::new(
        5,
        vec![
            Move(R(2), R(1)),
            LoadK(R(3), K(0)),
            Move(R(4), R(0)),
            Call(R(4), Fixed(0), Open),
            TailCall(R(2), Open),
        ],
    );
    p.params = 2;
    p.constants.push(Constant::Integer(1));
    assert!(verify(p.clone()).is_ok());

    p.code[0] = JmpFalse(R(1), Pc(4));
    assert!(verify(p.clone()).is_err());
    p.code[0] = Move(R(2), R(1));
    p.code[4] = TailCall(R(4), Open);
    assert!(verify(p).is_err());
}

#[test]
fn close_can_preserve_open_results_but_not_overwritten_slots() {
    // docs/bytecode.md の run(t, f, g)
    let mut p = Proto::new(
        6,
        vec![
            Move(R(3), R(2)),
            Tbc(R(3)),
            GetField(R(4), R(0), K(0)),
            JmpTrue(R(4), Pc(6)),
            Move(R(4), R(1)),
            Call(R(4), Fixed(0), Fixed(1)),
            Move(R(5), R(1)),
            Call(R(5), Fixed(0), Open),
            Return(R(4), Open),
        ],
    );
    p.params = 3;
    p.constants.push(Constant::String(b"k".to_vec()));
    p.source_map = vec![
        Some(SourceSpan {
            source: 9,
            start: 2,
            end: 8
        });
        p.code.len()
    ];
    let chunk = verify(p.clone()).unwrap();
    assert_eq!(chunk.root().source_map[2].unwrap().start, 2);
    assert!(chunk.disassemble().contains("GETFIELD"));
    let mut clash = p.clone();
    clash.code[5] = Call(R(2), Fixed(0), Fixed(2));
    assert!(verify(clash).is_err());
    p.locals.push(Local {
        name: b"protected".to_vec(),
        slot: R(5),
        start: Pc(0),
        end: Pc(9),
    });
    assert!(verify(p).is_err());
}

#[test]
fn nested_capture_sources_and_cells_are_checked_in_their_own_frames() {
    let mut child = Proto::new(
        1,
        vec![
            GetUp(R(0), UpvalueId(1)),
            SetUp(UpvalueId(0), R(0)),
            Return(R(0), Fixed(1)),
        ],
    );
    child.captures = vec![Capture::Upvalue(UpvalueId(0)), Capture::Local(R(0))];
    let mut p = Proto::new(
        2,
        vec![
            NewCell(R(0), R(0)),
            Closure(R(1), ProtoId(0)),
            Return(R(1), Fixed(1)),
        ],
    );
    p.captures = vec![Capture::Env];
    p.children.push(child);
    verify(p.clone()).unwrap();
    let mut invalid = p.clone();
    invalid.children[0].code[1] = SetUp(UpvalueId(2), R(0));
    let error = verify(invalid).unwrap_err();
    assert_eq!(error.path, [ProtoId(0)]);
    assert_eq!(error.pc, Some(Pc(1)));
    assert_eq!(error.kind, VerifyErrorKind::InvalidUpvalue(UpvalueId(2)));

    p.code[2] = Return(R(0), Fixed(2));
    assert!(verify(p.clone()).is_err());
    p.code[2] = Return(R(1), Fixed(1));
    p.code[0] = Jmp(Pc(1));
    assert!(verify(p).is_err());
}

#[test]
fn wide_operands_stay_wide_and_never_wrap_to_the_first_register() {
    let mut p = Proto::new(
        257,
        vec![
            Vararg(R(255), Fixed(2)),
            Move(R(0), R(256)),
            Return(R(0), Fixed(1)),
        ],
    );
    p.vararg = Vararg::Anonymous;
    let output = verify(p.clone()).unwrap().disassemble();
    assert!(output.contains("R255") && output.contains("R256"));
    for n in [258, u16::MAX] {
        p.code[0] = Vararg(R(255), Fixed(n));
        assert!(verify(p.clone()).is_err());
    }
}
