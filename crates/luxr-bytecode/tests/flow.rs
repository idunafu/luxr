use luxr_bytecode::{
    Capture, Count::*, Instruction, Instruction::*, Local, Pc, Proto, ProtoId, Reg as R, Vararg,
    VerifyErrorKind, VerifyErrorKind::*, verify,
};

const DONE: Instruction = Return(R(0), Fixed(0));

fn function(code: Vec<Instruction>) -> Proto {
    let mut proto = Proto::new(8, code);
    proto.vararg = Vararg::Anonymous;
    proto
}

fn reject(code: Vec<Instruction>, kind: VerifyErrorKind) {
    let error = verify(function(code)).unwrap_err();
    assert_eq!(error.kind, kind, "{error}");
}

#[test]
fn open_chains_have_one_consumer_and_may_produce_new_results() {
    verify(function(vec![
        Vararg(R(6), Open),
        Call(R(4), Open, Open),
        Call(R(3), Open, Open),
        SetList(R(0), 7, R(1), Open),
        DONE,
    ]))
    .unwrap();
    verify(function(vec![
        Vararg(R(1), Open),
        Call(R(0), Open, Fixed(3)),
        Return(R(0), Fixed(3)),
    ]))
    .unwrap();
    for consumer in [
        Return(R(0), Open),
        Call(R(0), Open, Fixed(1)),
        TailCall(R(0), Open),
        SetList(R(0), 1, R(1), Open),
    ] {
        reject(vec![consumer, DONE], MissingOpen);
    }
    reject(vec![Vararg(R(0), Open)], UnusedOpen);
    reject(vec![Call(R(1), Fixed(0), Open), DONE], UnusedOpen);
    reject(
        vec![Vararg(R(2), Open), Jmp(Pc(3)), Return(R(2), Open), DONE],
        UnusedOpen,
    );
    reject(
        vec![
            Vararg(R(2), Open),
            SetList(R(0), 1, R(1), Open),
            Return(R(2), Open),
        ],
        MissingOpen,
    );
}

#[test]
fn open_consumers_cannot_skip_values_or_be_jump_targets() {
    for consumer in [
        Return(R(3), Open),
        Call(R(2), Open, Fixed(0)),
        TailCall(R(2), Open),
        SetList(R(0), 1, R(3), Open),
    ] {
        reject(vec![Vararg(R(2), Open), consumer, DONE], InvalidPrefix);
    }
    reject(
        vec![Vararg(R(2), Open), SetList(R(3), 1, R(2), Open), DONE],
        OpenOverlap(R(3)),
    );
    for branch in [
        Jmp(Pc(2)),
        JmpTrue(R(0), Pc(2)),
        JmpFalse(R(0), Pc(2)),
        JmpNil(R(0), Pc(2)),
    ] {
        reject(
            vec![branch, Vararg(R(1), Open), Return(R(1), Open)],
            JumpIntoOpen(Pc(2)),
        );
    }
    // 後方の到達不能な命令からでも飛び込みは禁止。
    reject(
        vec![Vararg(R(2), Open), Return(R(1), Open), Jmp(Pc(1))],
        JumpIntoOpen(Pc(1)),
    );
}

#[test]
fn open_output_respects_live_ranges_including_non_utf8_locals() {
    let mut proto = function(vec![
        Move(R(2), R(1)),
        Vararg(R(2), Open),
        Return(R(2), Open),
    ]);
    proto.locals = vec![
        Local {
            name: vec![0xff],
            slot: R(7),
            start: Pc(0),
            end: Pc(1),
        },
        Local {
            name: vec![0],
            slot: R(1),
            start: Pc(0),
            end: Pc(3),
        },
    ];
    verify(proto.clone()).unwrap();
    proto.locals[0].end = Pc(2);
    assert_eq!(verify(proto).unwrap_err().kind, OpenOverlap(R(7)));
    reject(
        vec![
            NewCell(R(7), R(0)),
            Call(R(6), Fixed(0), Open),
            Return(R(6), Open),
        ],
        OpenOverlap(R(7)),
    );
}

#[test]
fn expired_slots_propagate_across_branches_and_back_edges_until_written() {
    let mut code = vec![
        JmpFalse(R(0), Pc(3)),
        Vararg(R(2), Open),
        SetList(R(0), 1, R(1), Open),
        Return(R(6), Fixed(1)),
    ];
    reject(code.clone(), ExpiredValue(R(6)));
    code.insert(3, Clear(R(6), 1));
    verify(function(code)).unwrap();
    // 初回の検査では R4 を読めるが、反復時は SETLIST 消費後なので読めない。
    reject(
        vec![
            Move(R(0), R(4)),
            Vararg(R(3), Open),
            SetList(R(1), 1, R(2), Open),
            Jmp(Pc(0)),
        ],
        ExpiredValue(R(4)),
    );
}

#[test]
fn vm_cells_are_never_lua_values_even_in_a_fixed_prefix() {
    for op in [
        Move(R(0), R(2)),
        SetTable(R(1), R(2), R(3)),
        NewCell(R(0), R(2)),
        SetCell(R(2), R(2)),
        Tbc(R(2)),
        JmpTrue(R(2), Pc(2)),
        SetList(R(0), 1, R(1), Fixed(2)),
        Call(R(0), Fixed(2), Fixed(0)),
        TailCall(R(2), Fixed(0)),
        Return(R(1), Fixed(2)),
    ] {
        reject(vec![NewCell(R(2), R(1)), op, DONE], CellAsValue(R(2)));
    }
    for op in [GetCell(R(0), R(2)), SetCell(R(2), R(0))] {
        reject(vec![op, DONE], ExpectedCell(R(2)));
    }
    reject(
        vec![NewCell(R(2), R(1)), Vararg(R(3), Open), Return(R(1), Open)],
        CellAsValue(R(2)),
    );
    let mut proto = function(vec![
        NewCell(R(2), R(2)),
        Closure(R(1), ProtoId(0)),
        SetCell(R(2), R(1)),
        GetCell(R(0), R(2)),
        Clear(R(2), 1),
        Return(R(0), Fixed(3)),
    ]);
    let mut child = Proto::new(0, vec![DONE]);
    child.captures.push(Capture::Local(R(2)));
    proto.children.push(child);
    verify(proto.clone()).unwrap();
    proto.code.swap(1, 4);
    assert_eq!(verify(proto).unwrap_err().kind, ExpectedCell(R(2)));
}

#[test]
fn branches_must_agree_on_internal_slots_and_close_obligations() {
    for op in [NewCell(R(1), R(0)), Tbc(R(1))] {
        reject(vec![JmpNil(R(0), Pc(2)), op, DONE], IncompatibleSlots(R(1)));
        reject(vec![op, Jmp(Pc(0))], IncompatibleSlots(R(1)));
    }
    verify(function(vec![
        JmpNil(R(0), Pc(3)),
        Tbc(R(1)),
        Close(R(1)),
        Jmp(Pc(0)),
    ]))
    .unwrap();
}

#[test]
fn close_slots_are_ordered_and_immutable_until_closed() {
    for op in [
        Clear(R(1), 2),
        Move(R(2), R(0)),
        NewCell(R(2), R(0)),
        Vararg(R(1), Fixed(2)),
        Call(R(0), Fixed(0), Fixed(3)),
    ] {
        reject(vec![Tbc(R(2)), op, DONE], OverwriteTbc(R(2)));
    }
    for op in [Vararg(R(0), Open), Call(R(1), Fixed(0), Open)] {
        reject(vec![Tbc(R(7)), op, Return(R(0), Open)], OverwriteTbc(R(7)));
    }
    for r in [R(1), R(2)] {
        reject(vec![Tbc(R(2)), Tbc(r), DONE], TbcOrder(r));
    }
    reject(
        vec![Tbc(R(1)), Tbc(R(3)), Close(R(2)), TailCall(R(0), Fixed(0))],
        TailCallWithTbc,
    );
    reject(
        vec![Tbc(R(0)), Vararg(R(2), Open), TailCall(R(1), Open)],
        TailCallWithTbc,
    );
    verify(function(vec![
        Tbc(R(1)),
        Tbc(R(3)),
        Close(R(2)),
        Move(R(3), R(1)),
        Tbc(R(2)),
        Close(R(1)),
        Clear(R(0), 4),
        TailCall(R(0), Fixed(0)),
    ]))
    .unwrap();
}

#[test]
fn numeric_for_enforces_control_slot_privacy_and_read_only_visible_value() {
    for (op, reg) in [
        (Move(R(7), R(1)), R(1)),
        (SetList(R(0), 1, R(3), Fixed(2)), R(3)),
        (Clear(R(3), 2), R(3)),
        (Move(R(4), R(7)), R(4)),
        (Tbc(R(4)), R(4)),
        (Call(R(0), Fixed(0), Fixed(2)), R(1)),
    ] {
        reject(
            vec![ForPrep(R(1), Pc(3)), op, ForLoop(R(1), Pc(1)), DONE],
            ForSlot(reg),
        );
    }
    reject(
        vec![
            ForPrep(R(1), Pc(4)),
            Vararg(R(4), Open),
            Return(R(4), Open),
            ForLoop(R(1), Pc(1)),
            DONE,
        ],
        ForSlot(R(4)),
    );
    reject(
        vec![Tbc(R(4)), ForPrep(R(1), Pc(3)), ForLoop(R(1), Pc(2)), DONE],
        OverwriteTbc(R(4)),
    );
}

#[test]
fn numeric_for_initializes_all_four_slots_even_on_skip_or_break() {
    verify(function(vec![
        NewCell(R(3), R(0)),
        ForPrep(R(0), Pc(4)),
        JmpFalse(R(3), Pc(4)),
        ForLoop(R(0), Pc(2)),
        Return(R(0), Fixed(4)),
    ]))
    .unwrap();
}

#[test]
fn numeric_for_allows_nested_loops_and_break_but_no_jump_into_a_loop() {
    let mut code = vec![
        ForPrep(R(0), Pc(6)),
        ForPrep(R(4), Pc(5)),
        JmpTrue(R(7), Pc(6)),  // 両方のループを抜ける
        JmpFalse(R(3), Pc(5)), // 内側だけを抜ける
        ForLoop(R(4), Pc(2)),
        ForLoop(R(0), Pc(1)),
        Clear(R(0), 8),
        DONE,
    ];
    verify(function(code.clone())).unwrap();
    code[5] = ForLoop(R(0), Pc(2));
    reject(code, InvalidFor);
    reject(
        vec![
            Jmp(Pc(2)),
            ForPrep(R(0), Pc(4)),
            Move(R(4), R(3)),
            ForLoop(R(0), Pc(2)),
            DONE,
        ],
        JumpIntoFor(Pc(2)),
    );
    reject(vec![ForLoop(R(0), Pc(0)), DONE], InvalidFor);
    reject(
        vec![ForPrep(R(0), Pc(2)), ForLoop(R(1), Pc(1)), DONE],
        InvalidFor,
    );
    reject(vec![ForPrep(R(0), Pc(0)), DONE], InvalidFor);
}
