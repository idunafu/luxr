use luxr_ast::{Ast, BinaryOp, Call, ExprId, ExprKind as E, Field, StmtKind, UnaryOp};
use luxr_parser::{ErrorKind, parse};

fn returned(ast: &Ast) -> &[ExprId] {
    let [stmt] = ast.root().statements[..] else {
        panic!("expected a single statement");
    };
    let StmtKind::Return(values) = &ast.stmt(stmt).kind else {
        panic!("expected return");
    };
    values
}

fn binary(ast: &Ast, id: ExprId, expected: BinaryOp) -> (ExprId, ExprId) {
    let E::Binary { op, left, right } = ast.expr(id).kind else {
        panic!("expected {expected:?}");
    };
    assert_eq!(op, expected);
    (left, right)
}

fn call(ast: &Ast, id: ExprId) -> &Call {
    let E::Call(call) = &ast.expr(id).kind else {
        panic!("expected a call");
    };
    call
}

#[test]
fn raw_bytes_and_exponentiation() {
    // docs/review.md のバイト列とべき乗。単項演算子は ^ より弱く * より強い。
    let ast = parse(8, b"return '\xff\0', -2^2, 2^3^2, 2^-3^2, not -#~x * 2").unwrap();
    let values = returned(&ast);
    assert_eq!(ast.expr(values[0]).kind, E::String(vec![255, 0]));
    let E::Unary {
        op: UnaryOp::Neg,
        operand,
    } = ast.expr(values[1]).kind
    else {
        panic!("expected -(2^2)");
    };
    binary(&ast, operand, BinaryOp::Pow);
    let (_, right) = binary(&ast, values[2], BinaryOp::Pow);
    let (base, exponent) = binary(&ast, right, BinaryOp::Pow);
    assert_eq!(ast.expr(base).kind, E::Integer(3));
    assert_eq!(ast.expr(exponent).kind, E::Integer(2));
    let (_, right) = binary(&ast, values[3], BinaryOp::Pow);
    let E::Unary {
        op: UnaryOp::Neg,
        operand,
    } = ast.expr(right).kind
    else {
        panic!("expected 2^(-(3^2))");
    };
    binary(&ast, operand, BinaryOp::Pow);

    let (mut expr, _) = binary(&ast, values[4], BinaryOp::Mul);
    for expected in [UnaryOp::Not, UnaryOp::Neg, UnaryOp::Len, UnaryOp::BitNot] {
        let E::Unary { op, operand } = ast.expr(expr).kind else {
            panic!("expected {expected:?}");
        };
        assert_eq!(op, expected);
        expr = operand;
    }
}

#[test]
fn binary_precedence_and_associativity() {
    use BinaryOp::*;
    // Lua 5.5 §3.4.8 の各行を低い順に並べ、同じ優先度の組み合わせも確かめる。
    let groups: &[&[(&str, BinaryOp)]] = &[
        &[("or", Or)],
        &[("and", And)],
        &[
            ("<", Lt),
            (">", Gt),
            ("<=", Le),
            (">=", Ge),
            ("~=", Ne),
            ("==", Eq),
        ],
        &[("|", BitOr)],
        &[("~", BitXor)],
        &[("&", BitAnd)],
        &[("<<", Shl), (">>", Shr)],
        &[("..", Concat)],
        &[("+", Add), ("-", Sub)],
        &[("*", Mul), ("/", Div), ("//", FloorDiv), ("%", Mod)],
        &[("^", Pow)],
    ];
    let ops = groups
        .iter()
        .enumerate()
        .flat_map(|(i, group)| group.iter().map(move |&(token, op)| (i, token, op)));
    for (i, a, first) in ops.clone() {
        for (j, b, second) in ops.clone() {
            let src = format!("return x {a} y {b} z");
            let ast = parse(0, src.as_bytes()).unwrap();
            let root = returned(&ast)[0];
            if i < j || (i == j && matches!(first, Concat | Pow)) {
                let (_, right) = binary(&ast, root, first);
                binary(&ast, right, second);
            } else {
                let (left, _) = binary(&ast, root, second);
                binary(&ast, left, first);
            }
        }
    }
}

#[test]
fn call_chain_keeps_receiver_arguments_and_byte_spans() {
    let source = b"return obj()[k].child:run\n(1, ...)'\xff' {}, (f())";
    let ast = parse(42, source).unwrap();
    let text = |id| {
        let span = ast.expr(id).span;
        assert_eq!(span.source, 42);
        &source[span.start as usize..span.end as usize]
    };
    let values = returned(&ast);
    let outer = call(&ast, values[0]);
    assert_eq!(outer.method, None);
    assert_eq!(ast.expr(outer.args[0]).kind, E::Table(vec![]));
    let string = call(&ast, outer.callee);
    assert_eq!(ast.expr(string.args[0]).kind, E::String(vec![255]));
    assert_eq!(text(string.callee), b"obj()[k].child:run\n(1, ...)");
    let method = call(&ast, string.callee);
    assert_eq!(ast.name(method.method.unwrap().symbol), b"run");
    assert_eq!(method.args.len(), 2);
    assert_eq!(ast.expr(method.args[0]).kind, E::Integer(1));
    assert_eq!(ast.expr(method.args[1]).kind, E::Vararg);
    let E::Field { table, name } = ast.expr(method.callee).kind else {
        panic!()
    };
    assert_eq!(ast.name(name.symbol), b"child");
    let E::Index { table, key } = ast.expr(table).kind else {
        panic!()
    };
    assert_eq!(text(key), b"k");
    assert_eq!(text(table), b"obj()");
    assert!(call(&ast, table).args.is_empty());

    let E::Paren(inner) = ast.expr(values[1]).kind else {
        panic!()
    };
    assert_eq!(text(values[1]), b"(f())");
    assert_eq!(text(inner), b"f()");
    assert!(ast.expr(inner).kind.is_multivalue());
    assert!(!ast.expr(values[1]).kind.is_multivalue());
}

#[test]
fn anonymous_function_keeps_its_own_span_and_vararg_context() {
    let source = b"return function() return nil, false end, ..., (...)";
    let ast = parse(4, source).unwrap();
    let [function, dots, paren] = returned(&ast)[..] else {
        panic!()
    };
    let E::Function(id) = ast.expr(function).kind else {
        panic!()
    };
    let body = ast.function(id);
    assert_eq!(body.span, ast.expr(function).span);
    assert_eq!(
        &source[body.span.start as usize..body.span.end as usize],
        b"function() return nil, false end"
    );
    assert!(body.vararg.is_none());
    let stmt = ast.stmt(ast.block(body.body).statements[0]);
    let StmtKind::Return(values) = &stmt.kind else {
        panic!()
    };
    assert_eq!(ast.expr(values[0]).kind, E::Nil);
    assert_eq!(ast.expr(values[1]).kind, E::Boolean(false));
    assert_eq!(ast.expr(dots).kind, E::Vararg);
    assert!(ast.expr(dots).kind.is_multivalue());
    assert!(!ast.expr(paren).kind.is_multivalue());
}

#[test]
fn fields_keep_source_order_and_distinguish_assignment_from_equality() {
    let ast = parse(1, b"return {x == y; x -- key\n = true, [f()] = 1.5, g();}").unwrap();
    let E::Table(fields) = &ast.expr(returned(&ast)[0]).kind else {
        panic!()
    };
    let [
        Field::List(eq),
        Field::Named(name, value),
        Field::Keyed(key, number),
        Field::List(last),
    ] = fields[..]
    else {
        panic!()
    };
    let (left, _) = binary(&ast, eq, BinaryOp::Eq);
    let E::Name(first) = ast.expr(left).kind else {
        panic!()
    };
    assert_eq!(name.symbol, first.symbol);
    assert_ne!(name.span, first.span);
    assert_eq!(ast.expr(value).kind, E::Boolean(true));
    assert_eq!(ast.expr(number).kind, E::Float(1.5));
    call(&ast, key);
    call(&ast, last);
}

#[test]
fn only_prefix_expressions_accept_suffixes() {
    for expr in [
        "({})[1]",
        "('x'):f{}",
        "(function() end)()",
        "(...)[1]",
        "f:run [[x]]",
    ] {
        parse(1, format!("return {expr}").as_bytes()).unwrap();
    }
    for expr in [
        "{}[1]",
        "'x':f{}",
        "function() end()",
        "...[1]",
        "f:run",
        "f(1,)",
        "f[1,2]",
        "f(,)",
        "x.",
        "x[]",
        "x +",
        "(x,y)",
        "{x.y=1}",
        "{[1],2}",
        "{1,;}",
        "{x y}",
        "function() return ... end",
    ] {
        let err = parse(1, format!("return {expr}").as_bytes()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Syntax, "{expr}");
    }
}

#[test]
fn deep_recursion_reports_a_limit() {
    for (prefix, suffix) in [
        ("(", ")"),
        ("x^", ""),
        ("x..", ""),
        ("not ", ""),
        ("f(", ")"),
        ("f{", "}"),
        ("f:m{[", "] = x}"),
        ("a[", "]"),
        ("function() return ", " end"),
    ] {
        let source = format!("return {}x{}", prefix.repeat(10_000), suffix.repeat(10_000));
        let err = parse(1, source.as_bytes()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Limit, "{prefix}");
    }
}

#[test]
fn long_left_associative_and_suffix_chains_are_iterative() {
    let count = if cfg!(miri) { 128 } else { 20_000 };
    let source = format!("return x{}, f{}", "-x".repeat(count), "()".repeat(count));
    let ast = parse(0, source.as_bytes()).unwrap();
    let [mut expr, mut suffix] = returned(&ast)[..] else {
        panic!()
    };
    for _ in 0..count {
        expr = binary(&ast, expr, BinaryOp::Sub).0;
        suffix = call(&ast, suffix).callee;
    }
    assert!(matches!(ast.expr(expr).kind, E::Name(_)));
    assert!(matches!(ast.expr(suffix).kind, E::Name(_)));
}
