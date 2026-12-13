use luxr_ast::{ExprKind, StmtKind};
use luxr_parser::{ErrorKind, MAX_NESTING, Options, Span, parse, parse_with_options};

#[test]
fn spans_use_original_bytes_even_with_comments_and_mixed_line_endings() {
    let input = b"-- \xff\r\n\n\r  local x = '\0\xff'\r-- ignored\n  return x   -- tail";
    let ast = parse(17, input).unwrap();
    let bytes = |span: Span| {
        assert_eq!(span.source, 17);
        &input[span.start as usize..span.end as usize]
    };
    assert_eq!(
        bytes(ast.root().span),
        b"local x = '\0\xff'\r-- ignored\n  return x"
    );
    let local = ast.stmt(ast.root().statements[0]);
    assert_eq!(bytes(local.span), b"local x = '\0\xff'");
    let StmtKind::Declare { names, values, .. } = &local.kind else {
        panic!()
    };
    let lit = ast.expr(values[0]);
    assert_eq!(bytes(lit.span), b"'\0\xff'");
    assert_eq!(lit.kind, ExprKind::String(vec![0, 255]));
    let ret = ast.stmt(ast.root().statements[1]);
    assert_eq!(bytes(ret.span), b"return x");
    let StmtKind::Return(values) = &ret.kind else {
        panic!()
    };
    let ExprKind::Name(name) = ast.expr(values[0]).kind else {
        panic!()
    };
    assert_eq!(name.symbol, names[0].name.symbol);
    assert_eq!(bytes(name.span), b"x");
    assert_ne!(name.span, names[0].name.span);
    let empty = parse(42, b"-- empty").unwrap();
    assert_eq!(
        empty.root().span,
        Span {
            source: 42,
            start: 8,
            end: 8
        }
    );
}

#[test]
fn diagnostics_point_at_the_failure_and_distinguish_unfinished_input() {
    for (input, kind, range, position) in [
        (
            &b"\r\n\n\r  local = 0"[..],
            ErrorKind::Syntax,
            12..13,
            (3, 9),
        ),
        (b"do\n return 'x'\r", ErrorKind::Syntax, 15..15, (3, 1)),
        (b"return '\xff\0', @", ErrorKind::Lexical, 13..14, (1, 14)),
        (b"local a<bad> = 2", ErrorKind::Syntax, 8..11, (1, 9)),
        (b"local a<bad>=2", ErrorKind::Syntax, 11..13, (1, 12)),
        (b"(a) = b", ErrorKind::Syntax, 0..3, (1, 1)),
    ] {
        let error = parse(101, input).unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(
            error.span,
            Span {
                source: 101,
                start: range.start,
                end: range.end
            },
            "{error}"
        );
        assert_eq!(error.line_column(input), Some(position));
        assert!(!error.message.is_empty());
    }
}

#[test]
fn node_and_input_limits_are_checked_separately() {
    let source = b"local a, a";
    let options = Options {
        max_nodes: 4,
        max_source_bytes: source.len(),
        ..Options::default()
    };
    parse_with_options(1, source, options).unwrap();
    let too_many = Options {
        max_nodes: 3,
        ..options
    };
    assert_eq!(
        parse_with_options(1, source, too_many).unwrap_err().kind,
        ErrorKind::Limit
    );
    let too_long = Options {
        max_source_bytes: 2,
        ..options
    };
    // 字句解析に入る前に、入力上限を超えた最初のバイトを報告する。
    let error = parse_with_options(1, b"'unfinished", too_long).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Limit);
    assert_eq!(
        error.span,
        Span {
            source: 1,
            start: 2,
            end: 3
        }
    );
}

#[test]
fn deep_blocks_fail_at_the_budget_instead_of_recursing_on_the_entire_input() {
    for (prefix, suffix) in [
        ("local function f() ", " end"),
        ("do ", " end"),
        ("while x do ", " end"),
        ("for k,v in t do ", " end"),
        ("if x then ", " end"),
    ] {
        let make = |depth: usize| format!("{}{}", prefix.repeat(depth), suffix.repeat(depth));
        let at_limit = make(Options::default().max_nesting);
        parse(1, at_limit.as_bytes()).unwrap();
        let deep = make(10_000);
        let error = parse(1, deep.as_bytes()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Limit, "{prefix}");
    }
    let extreme = Options {
        max_nesting: usize::MAX,
        ..Default::default()
    };
    let source = "do ".repeat(MAX_NESTING + 1);
    let error = parse_with_options(1, source.as_bytes(), extreme).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Limit);
}

#[test]
fn arbitrary_byte_inputs_and_truncated_prefixes_keep_diagnostics_in_bounds() {
    let mut state = 0xc0ffee_u32;
    let mut bytes = Vec::new();
    for i in 0..if cfg!(miri) { 16 } else { 4096 } {
        bytes.clear();
        bytes.extend_from_slice(match i % 4 {
            0 => b"return '".as_slice(),
            1 => b"--[=[",
            2 => b"return {x=",
            _ => b"",
        });
        for _ in 0..(i % 128) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            bytes.push(state as u8);
        }
        if let Err(e) = parse(7, &bytes) {
            assert_eq!(e.span.source, 7);
            assert!(e.span.start <= e.span.end && e.span.end as usize <= bytes.len());
            assert!(e.line_column(&bytes).is_some());
        }
    }
}
