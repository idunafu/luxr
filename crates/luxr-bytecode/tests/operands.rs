use luxr_bytecode::{
    BinaryOp, Capture, CompareOp, ConstId as K, Constant, Count::*, Instruction::*, Local, Pc,
    Proto, ProtoId as P, Reg as R, SourceSpan, UnaryOp, UpvalueId as U, Vararg, VerifyErrorKind::*,
    verify,
};

const DONE: luxr_bytecode::Instruction = Return(R(0), Fixed(0));

#[test]
fn unreachable_operands_are_still_checked() {
    let outside = R(2);
    for op in [
        LoadK(outside, K(0)),
        Move(R(0), outside),
        Clear(R(1), 2),
        Unary(UnaryOp::Len, R(0), outside),
        Binary(BinaryOp::Add, R(0), outside, R(1)),
        Compare(CompareOp::Le, outside, R(0), R(1)),
        JmpTrue(outside, Pc(0)),
        JmpFalse(outside, Pc(0)),
        JmpNil(outside, Pc(0)),
        NewTable(outside, 0, 0),
        GetTable(R(0), R(1), outside),
        GetField(R(0), outside, K(0)),
        SetTable(R(0), outside, R(1)),
        SetField(outside, K(0), R(0)),
        SetList(R(1), 1, R(1), Fixed(2)),
        CheckNil(outside, K(0)),
        NewCell(R(0), outside),
        GetCell(R(0), outside),
        SetCell(outside, R(0)),
        GetUp(outside, U(0)),
        SetUp(U(0), outside),
        Closure(outside, P(0)),
        Call(R(1), Fixed(1), Fixed(0)),
        Call(R(1), Fixed(0), Fixed(2)),
        Vararg(R(1), Fixed(2)),
        Return(R(1), Fixed(2)),
        TailCall(R(0), Fixed(2)),
        Tbc(outside),
        Close(outside),
        ForPrep(R(0), Pc(2)),
        ForLoop(R(0), Pc(1)),
    ] {
        let mut proto = Proto::new(2, vec![DONE, op, DONE]);
        proto.constants.push(Constant::String(vec![0xff]));
        proto.captures.push(Capture::Env);
        proto.children.push(Proto::new(0, vec![DONE]));
        proto.vararg = Vararg::Anonymous;
        let err = verify(proto).unwrap_err();
        assert_eq!(err.pc, Some(Pc(1)), "{op}");
        assert!(matches!(err.kind, RegisterRange { .. }), "{op} gave {err}");
    }
}

#[test]
fn count_widths_and_empty_frames() {
    verify(Proto::new(0, vec![DONE])).unwrap();
    verify(Proto::new(1, vec![Call(R(0), Fixed(0), Fixed(0)), DONE])).unwrap();
    let max = u16::MAX;
    let proto = Proto::new(max, vec![Clear(R(0), max), Return(R(max - 1), Fixed(1))]);
    verify(proto).unwrap();
    for op in [
        Call(R(0), Fixed(max), Fixed(0)),
        TailCall(R(max), Fixed(0)),
        Return(R(max - 1), Fixed(max)),
        Clear(R(max), max),
        ForPrep(R(max - 3), Pc(1)),
    ] {
        let err = verify(Proto::new(max, vec![op, DONE])).unwrap_err();
        assert!(matches!(err.kind, RegisterRange { .. }), "{op} gave {err}");
    }
}

#[test]
fn register_and_pc_are_not_truncated_to_narrow_fields() {
    let mut code = vec![DONE; 65_538];
    code[0] = Jmp(Pc(65_536));
    code[65_536] = Move(R(256), R(255));
    let chunk = verify(Proto::new(257, code)).unwrap();
    assert_eq!(chunk.root().code[65_536], Move(R(256), R(255)));
}

#[test]
fn bad_targets_bad_tables_and_missing_terminators() {
    assert_eq!(verify(Proto::default()).unwrap_err().kind, EmptyCode);
    for (op, kind) in [
        (Jmp(Pc(3)), InvalidJump(Pc(3))),
        (JmpTrue(R(0), Pc(u32::MAX)), InvalidJump(Pc(u32::MAX))),
        (LoadK(R(0), K(u32::MAX)), InvalidConstant(K(u32::MAX))),
        (GetField(R(0), R(1), K(1)), InvalidConstant(K(1))),
        (GetField(R(0), R(1), K(0)), ExpectedString(K(0))),
        (SetField(R(0), K(0), R(1)), ExpectedString(K(0))),
        (CheckNil(R(0), K(0)), ExpectedString(K(0))),
        (GetUp(R(0), U(0)), InvalidUpvalue(U(0))),
        (SetUp(U(1), R(0)), InvalidUpvalue(U(1))),
        (Closure(R(0), P(0)), InvalidChild(P(0))),
        (Vararg(R(0), Fixed(0)), UnexpectedVararg),
        (SetList(R(0), 0, R(1), Fixed(1)), InvalidListIndex),
    ] {
        let mut proto = Proto::new(2, vec![DONE, op, DONE]);
        proto.constants.push(Constant::Nil);
        assert_eq!(verify(proto).unwrap_err().kind, kind, "{op}");
    }
    for op in [Move(R(0), R(1)), JmpFalse(R(0), Pc(0))] {
        let proto = Proto::new(2, vec![DONE, op]);
        assert_eq!(verify(proto).unwrap_err().kind, Fallthrough);
    }
    verify(Proto::new(0, vec![Jmp(Pc(0))])).unwrap();
}

#[test]
fn parameter_layout_and_read_only_named_varargs() {
    for (params, vararg) in [
        (3, Vararg::None),
        (1, Vararg::Named(R(0))),
        (0, Vararg::Named(R(2))),
    ] {
        let mut proto = Proto::new(2, vec![DONE]);
        proto.params = params;
        proto.vararg = vararg;
        assert_eq!(verify(proto).unwrap_err().kind, InvalidParameters);
    }
    for op in [
        Clear(R(0), 2),
        Vararg(R(1), Fixed(1)),
        Move(R(1), R(0)),
        Call(R(0), Fixed(0), Fixed(2)),
        Call(R(0), Fixed(0), Open),
        NewCell(R(1), R(0)),
    ] {
        let mut proto = Proto::new(2, vec![op, DONE]);
        proto.vararg = Vararg::Named(R(1));
        assert_eq!(
            verify(proto).unwrap_err().kind,
            OverwriteVararg(R(1)),
            "{op}"
        );
    }
    let mut proto = Proto::new(
        3,
        vec![
            SetField(R(1), K(0), R(0)),
            Vararg(R(2), Open),
            Return(R(2), Open),
        ],
    );
    proto.params = 1;
    proto.vararg = Vararg::Named(R(1));
    proto.constants.push(Constant::String(b"n".to_vec()));
    verify(proto).unwrap();
}

#[test]
fn source_map_and_local_intervals_are_checked_and_preserved() {
    let mut proto = Proto::new(1, vec![DONE]);
    let mut span = SourceSpan {
        source: 42,
        start: 3,
        end: 2,
    };
    proto.source_map.push(Some(span));
    assert_eq!(verify(proto.clone()).unwrap_err().kind, InvalidSourceMap);
    span.end = 6;
    proto.source_map = vec![Some(span), None];
    assert_eq!(verify(proto.clone()).unwrap_err().kind, InvalidSourceMap);
    proto.source_map.pop();
    for (slot, start, end) in [(R(1), 0, 1), (R(0), 1, 0), (R(0), 0, 2)] {
        proto.locals = vec![Local {
            name: vec![0xff],
            slot,
            start: Pc(start),
            end: Pc(end),
        }];
        assert_eq!(verify(proto.clone()).unwrap_err().kind, InvalidLocal);
    }
    proto.locals[0].end = Pc(1);
    let chunk = verify(proto.clone()).unwrap();
    assert_eq!(chunk.root(), &proto);
    assert!(std::ptr::eq(chunk.root(), chunk.clone().root()));
}

#[test]
fn validates_unused_children_and_reports_the_precise_function_path() {
    let mut root = Proto::new(0, vec![DONE]);
    let mut child = root.clone();
    child.children.push(Proto::new(0, vec![DONE, Jmp(Pc(2))]));
    root.children = vec![Proto::new(0, vec![DONE]), child];
    let err = verify(root).unwrap_err();
    assert_eq!(err.path, [P(1), P(0)]);
    assert_eq!(err.pc, Some(Pc(1)));
    assert_eq!(err.kind, InvalidJump(Pc(2)));
    assert!(err.to_string().contains("root/P1/P0 at PC 1"));
}

#[test]
fn captures_must_refer_to_the_immediate_parent() {
    for captures in [
        vec![Capture::Env, Capture::Env],
        vec![Capture::Local(R(0))],
        vec![Capture::Upvalue(U(0))],
    ] {
        let mut root = Proto::new(1, vec![DONE]);
        root.captures = captures;
        assert!(matches!(verify(root).unwrap_err().kind, InvalidCapture(_)));
    }
    for capture in [Capture::Env, Capture::Local(R(1)), Capture::Upvalue(U(1))] {
        let mut root = Proto::new(1, vec![DONE]);
        root.captures.push(Capture::Env);
        let mut child = Proto::new(2, vec![DONE]);
        child.captures = vec![Capture::Local(R(0)), capture];
        root.children.push(child);
        let err = verify(root).unwrap_err();
        assert_eq!(err.path, [P(0)]);
        assert_eq!(err.kind, InvalidCapture(capture));
    }
}

#[test]
fn rejects_and_drops_a_deep_tree_without_unbounded_recursion() {
    let mut tree = Proto::new(0, vec![DONE]);
    for _ in 1..128 {
        let mut parent = Proto::new(0, vec![DONE]);
        parent.children.push(tree);
        tree = parent;
    }
    verify(tree.clone()).unwrap();
    for _ in 0..10_000 {
        let mut parent = Proto::new(0, vec![DONE]);
        parent.children.push(tree);
        tree = parent;
    }
    let err = verify(tree).unwrap_err();
    assert_eq!(err.path.len(), 128);
    assert_eq!(err.kind, LimitExceeded("depth"));
}

#[test]
fn many_wide_branch_targets_have_a_space_limit() {
    let mut code: Vec<_> = (1..=260).map(|i| Jmp(Pc(i))).collect();
    code.push(DONE);
    let err = verify(Proto::new(u16::MAX, code)).unwrap_err();
    assert_eq!(err.kind, LimitExceeded("saved slots"));
}
