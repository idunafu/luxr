use luxr_ast::{
    Ast,
    AttributeKind::{Close, Const},
    DeclScope::{Global, Local},
    ExprKind as E, Name, Span, StmtKind as S,
};
use luxr_parser::{ErrorKind, Options, parse, parse_with_options};

fn stmt(ast: &Ast, index: usize) -> &S {
    &ast.stmt(ast.root().statements[index]).kind
}

fn bytes(input: &[u8], span: Span) -> &[u8] {
    assert_eq!(span.source, 11);
    &input[span.start as usize..span.end as usize]
}

#[test]
fn declarations_keep_the_prefix_overrides_and_absence_of_initialization() {
    let input=b"global <const> *\nglobal x, y<const>\nglobal z = nil\nlocal <close> a<const>, b = f(), g()";
    let ast = parse(11, input).unwrap();
    let S::GlobalAll {
        attribute: Some(attr),
    } = stmt(&ast, 0)
    else {
        panic!()
    };
    assert_eq!(attr.kind, Const);
    assert_eq!(bytes(input, attr.span), b"<const>");
    let S::Declare {
        scope: Global,
        prefix: None,
        names,
        values,
    } = stmt(&ast, 1)
    else {
        panic!()
    };
    assert!(values.is_empty());
    assert_eq!(names.len(), 2);
    assert_eq!(ast.name(names[0].name.symbol), b"x");
    assert!(names[0].suffix.is_none());
    assert_eq!(names[1].suffix.unwrap().kind, Const);
    let S::Declare {
        scope: Global,
        values,
        ..
    } = stmt(&ast, 2)
    else {
        panic!()
    };
    assert_eq!(values.len(), 1);
    assert_eq!(ast.expr(values[0]).kind, E::Nil);
    let S::Declare {
        scope: Local,
        prefix,
        names,
        values,
    } = stmt(&ast, 3)
    else {
        panic!()
    };
    assert_eq!(prefix.unwrap().kind, Close);
    assert_eq!(names[0].attribute(*prefix).unwrap().kind, Const);
    assert_eq!(names[1].attribute(*prefix).unwrap().kind, Close);
    assert_eq!(values.len(), 2);
    assert!(ast.expr(values[1]).kind.is_multivalue());
}

#[test]
fn global_is_reserved_unless_compatibility_is_requested() {
    let compat = Options {
        compat_global: true,
        ..Options::default()
    };
    for source in [
        "global=1",
        "global()",
        "local global",
        "global global",
        "function global() end",
        "function t.global:global(global, ...global) end",
        "return {global=1}",
        "::global:: goto global",
        "global, x = y, z",
        "return global",
        "global[k] = 1",
        "global:m()",
    ] {
        assert!(parse(1, source.as_bytes()).is_err(), "{source}");
        parse_with_options(1, source.as_bytes(), compat).unwrap();
    }
    for decl in [
        "global *",
        "global function f() end",
        "global x, y",
        "global <const> *",
    ] {
        let strict = parse(1, decl.as_bytes()).unwrap();
        assert_eq!(
            strict,
            parse_with_options(1, decl.as_bytes(), compat).unwrap()
        );
    }
}

#[test]
fn named_functions_preserve_paths_and_vararg_bindings() {
    let input=b"local function f() end\nglobal function g(...) return ... end\nfunction t.a.b:m(x,...args) return x, args, (...) end";
    let ast = parse(11, input).unwrap();
    let S::Function {
        scope: Some(Local),
        function,
        ..
    } = stmt(&ast, 0)
    else {
        panic!()
    };
    let local = ast.function(*function);
    assert!(local.vararg.is_none());
    assert_eq!(bytes(input, local.span), b"function f() end");
    assert!(ast.block(local.body).statements.is_empty());
    let S::Function {
        scope: Some(Global),
        function,
        ..
    } = stmt(&ast, 1)
    else {
        panic!()
    };
    assert_eq!(ast.function(*function).vararg.unwrap().name, None);
    let S::Function {
        scope: None,
        name,
        function,
    } = stmt(&ast, 2)
    else {
        panic!()
    };
    let text = |n: Name| ast.name(n.symbol);
    assert_eq!(text(name.root), b"t");
    assert_eq!(text(name.fields[0]), b"a");
    assert_eq!(text(name.fields[1]), b"b");
    assert_eq!(text(name.method.unwrap()), b"m");
    let fun = ast.function(*function);
    assert_eq!(fun.params.len(), 1);
    assert_eq!(text(fun.params[0]), b"x");
    let vararg = fun.vararg.unwrap();
    assert_eq!(text(vararg.name.unwrap()), b"args");
    assert_eq!(bytes(input, vararg.dots), b"...");
    let block = ast.block(fun.body);
    assert_eq!(bytes(input, block.span), b"return x, args, (...)");
    let S::Return(values) = &ast.stmt(block.statements[0]).kind else {
        panic!()
    };
    let E::Name(args) = ast.expr(values[1]).kind else {
        panic!()
    };
    assert_eq!(args.symbol, vararg.name.unwrap().symbol);
    let E::Paren(inner) = ast.expr(values[2]).kind else {
        panic!()
    };
    assert!(!ast.expr(values[2]).kind.is_multivalue());
    assert_eq!(ast.expr(inner).kind, E::Vararg);
}

#[test]
fn assignment_and_calls_share_prefixes_but_only_variables_are_targets() {
    let input = b"i, t[i], (f()).x, g()[k] = i+1, f()\nt.a[i](x):m 'arg'";
    let ast = parse(11, input).unwrap();
    let S::Assign { targets, values } = stmt(&ast, 0) else {
        panic!()
    };
    let [i, t, field, key] = targets[..] else {
        panic!()
    };
    assert!(matches!(ast.expr(i).kind, E::Name(_)));
    assert!(matches!(ast.expr(t).kind, E::Index { .. }));
    assert!(matches!(ast.expr(field).kind, E::Field { .. }));
    assert_eq!(bytes(input, ast.expr(key).span), b"g()[k]");
    assert_eq!(values.len(), 2);
    assert!(matches!(ast.expr(values[1]).kind, E::Call(_)));
    let S::Call(call) = stmt(&ast, 1) else {
        panic!()
    };
    let E::Call(call) = &ast.expr(*call).kind else {
        panic!()
    };
    assert_eq!(ast.name(call.method.unwrap().symbol), b"m");
    assert_eq!(bytes(input, ast.expr(call.callee).span), b"t.a[i](x)");
}

#[test]
fn loops_conditions_labels_and_blocks_keep_their_structure() {
    let input = br#"
      ::again::
      for i = 3, 1, -1 do
        if i == 3 then break elseif i == 2 then do ; end else f() end
      end
      for key, value in iter(), state, nil, guard do
        while value do repeat value = f() until value == nil end
      end
      goto again
      return;
    "#;
    let ast = parse(11, input).unwrap();
    let S::Label(label) = stmt(&ast, 0) else {
        panic!()
    };
    let S::NumericFor {
        name,
        step: Some(step),
        body,
        ..
    } = stmt(&ast, 1)
    else {
        panic!()
    };
    assert_eq!(bytes(input, name.span), b"i");
    assert_eq!(bytes(input, ast.expr(*step).span), b"-1");
    let first = |id| &ast.stmt(ast.block(id).statements[0]).kind;
    let S::If {
        branches,
        otherwise: Some(last),
    } = first(*body)
    else {
        panic!()
    };
    assert_eq!(branches.len(), 2);
    assert!(matches!(first(branches[0].1), S::Break));
    let S::Do(id) = first(branches[1].1) else {
        panic!()
    };
    assert_eq!(first(*id), &S::Empty);
    assert!(matches!(first(*last), S::Call(_)));
    let S::GenericFor {
        names,
        values,
        body,
    } = stmt(&ast, 2)
    else {
        panic!()
    };
    assert_eq!(names.len(), 2);
    assert_eq!(values.len(), 4);
    let S::While { body, .. } = first(*body) else {
        panic!()
    };
    assert!(matches!(first(*body), S::Repeat { .. }));
    let S::Goto(target) = stmt(&ast, 3) else {
        panic!()
    };
    assert_eq!(target.symbol, label.symbol);
    assert_ne!(target.span, label.span);
    assert_eq!(stmt(&ast, 4), &S::Return(vec![]));
}

#[test]
fn function_boundaries_reset_and_restore_loop_and_vararg_context() {
    for source in [
        "while x do function f() while true do break end end break end",
        "for i = 1,2 do do if x then break end end end",
        "function f(...a) local function g() end return ... end return ...",
        "function f() return function(...args) return ... end end",
        "repeat if x then break end until false",
    ] {
        parse(0, source.as_bytes()).unwrap();
    }
    for source in [
        "break",
        "while x do local function f() break end end",
        "while true do x = function() break end end",
        "repeat break until true break",
        "for i = 1,2 do end break",
        "function f(...) return function() return ... end end",
        "function f() local function g(...) end return ... end",
    ] {
        assert_eq!(
            parse(0, source.as_bytes()).unwrap_err().kind,
            ErrorKind::Syntax,
            "{source}"
        );
    }
}

#[test]
fn malformed_statements_and_invalid_attributes_are_rejected() {
    for source in [
        "local *",
        "local <> a",
        "local x<unknown>",
        "local x<const>=0",
        "global<close> *",
        "global<close> x<const>",
        "global x<close>",
        "local <close> a,b",
        "local a<close>,b<close>",
        "global * = x",
        "global function t.f() end",
        "local function t:f() end",
        "global <const> function f() end",
        "function f(...a,b) end",
        "function f(a,) end",
        "function f(..) end",
        "x",
        "x.y",
        "a,b",
        "a=b,",
        "(x)=1",
        "f()=1",
        "a,t:m()=1,2",
        "(f())",
        "return 1; f()",
        "return;;",
        "do return x end end",
        "if t then else elseif y then end",
        "for i,j = 1,2 do end",
        "for i = 1 do end",
        "for i in do end",
        "repeat until",
        "goto",
        "::x:",
        "while t end",
        "do",
        "end",
        "until x",
        "else",
    ] {
        assert_eq!(
            parse(0, source.as_bytes()).unwrap_err().kind,
            ErrorKind::Syntax,
            "{source}"
        );
    }
}
