use luxr_parser::{ErrorKind, Lexer, Span, TokenKind as T};

fn kinds(bytes: &[u8]) -> Vec<T<'_>> {
    let mut lexer = Lexer::new(42, bytes).unwrap();
    let mut kinds = Vec::new();
    loop {
        let token = lexer.next_token().unwrap();
        if token.kind == T::Eof {
            assert_eq!(token.span, span(bytes.len(), bytes.len()));
            assert_eq!(lexer.next_token().unwrap(), token);
            return kinds;
        }
        kinds.push(token.kind);
    }
}

fn span(start: usize, end: usize) -> Span {
    Span {
        source: 42,
        start: start as u32,
        end: end as u32,
    }
}

#[test]
fn keywords_and_ascii_names() {
    use T::*;
    assert_eq!(
        kinds(b"and break do else elseif end"),
        [And, Break, Do, Else, ElseIf, End]
    );
    assert_eq!(
        kinds(b"false for function global goto"),
        [False, For, Function, Global, Goto]
    );
    assert_eq!(
        kinds(b"if in local nil not or repeat"),
        [If, In, Local, Nil, Not, Or, Repeat]
    );
    assert_eq!(
        kinds(b"return then true until while"),
        [Return, Then, True, Until, While]
    );
    assert_eq!(kinds(b"_ _a1 Z9"), [Name(b"_"), Name(b"_a1"), Name(b"Z9")]);
    assert_eq!(
        kinds(b"Global global2"),
        [Name(b"Global"), Name(b"global2")]
    );
    assert_eq!(kinds(b"const close"), [Name(b"const"), Name(b"close")]);
}

#[test]
fn symbols_take_the_longest_match() {
    use T::*;
    assert_eq!(
        kinds(b"+-* / // %^#"),
        [Plus, Minus, Star, Slash, FloorDiv, Percent, Caret, Hash]
    );
    assert_eq!(kinds(b"&|~ << >>"), [Amp, Pipe, Tilde, Shl, Shr]);
    assert_eq!(
        kinds(b"== ~= <= >= < > ="),
        [EqEq, NotEq, Le, Ge, Lt, Gt, Assign]
    );
    assert_eq!(
        kinds(b"(){}[]"),
        [LParen, RParen, LBrace, RBrace, LBracket, RBracket]
    );
    assert_eq!(kinds(b":: ;:,"), [DoubleColon, Semicolon, Colon, Comma]);
    assert_eq!(kinds(b". .. ... ...."), [Dot, Concat, Dots, Dots, Dot]);
    assert_eq!(kinds(b"/// :::"), [FloorDiv, Slash, DoubleColon, Colon]);
}

#[test]
fn token_spans_refer_to_original_bytes_and_errors_are_lazy() {
    let mut lexer = Lexer::new(42, b"--\xff\0\r\n x '\0\xff\\x41'\x80").unwrap();
    let name = lexer.next_token().unwrap();
    assert_eq!(name.kind, T::Name(b"x"));
    assert_eq!(name.span, span(7, 8));
    let string = lexer.next_token().unwrap();
    assert_eq!(string.kind, T::String(b"\0\xffA".to_vec()));
    assert_eq!(string.span, span(9, 17));
    assert_eq!(lexer.next_token().unwrap_err().span, span(17, 18));

    for source in [b"\0".as_slice(), b"\xef\xbb\xbf", b"@", "あ".as_bytes()] {
        let err = Lexer::new(42, source).unwrap().next_token().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Lexical);
        assert_eq!(err.span, span(0, 1));
    }
}

#[test]
fn numeral_types_signs_and_dots() {
    use T::*;
    assert_eq!(
        kinds(b"-42 0x1E+1"),
        [Minus, Integer(42), Integer(30), Plus, Integer(1)]
    );
    assert_eq!(
        kinds(b"0Xffffffffffffffff 9223372036854775808"),
        [Integer(-1), Float(9_223_372_036_854_775_808.0)]
    );
    assert_eq!(
        kinds(b"5. .25 1e-1 1.E+2"),
        [Float(5.0), Float(0.25), Float(0.1), Float(100.0)]
    );
    assert_eq!(
        kinds(b"0x.8p+2 0X1.8P-1 0x1."),
        [Float(2.0), Float(0.75), Float(1.0)]
    );
    assert_eq!(kinds(b"1 .. .5"), [Integer(1), Concat, Float(0.5)]);
}

#[test]
fn malformed_numerals_follow_lua_token_boundaries() {
    for (source, bad) in [
        ("1..2", "1..2"),
        ("1_abc", "1_"),
        ("2xB", "2x"),
        ("1efoo", "1efo"),
        ("1e+-1", "1e+"),
        ("1e3e+2", "1e3e+2"),
        ("0b0101", "0b0101"),
        ("0x--", "0x"),
        ("0x.g", "0x.g"),
        ("0x1p-2P+3", "0x1p-2P+3"),
        (".0xFp+11", ".0xFp+11"),
    ] {
        let bytes = format!(" {source}");
        let err = Lexer::new(42, bytes.as_bytes())
            .unwrap()
            .next_token()
            .unwrap_err();
        assert_eq!(err.message, "malformed number", "{source}");
        assert_eq!(err.kind, ErrorKind::Lexical);
        assert_eq!(err.span, span(1, bad.len() + 1), "{source}");
    }
}

#[test]
fn escapes_and_whitespace() {
    assert_eq!(
        kinds(br#""\a\b\f\n\r\t\v\\\"\'\xAf0\0\13\2551" '\0012'"#),
        [
            T::String(b"\x07\x08\x0c\n\r\t\x0b\\\"'\xaf0\0\r\xff1".to_vec()),
            T::String(b"\x012".to_vec()),
        ]
    );
    assert_eq!(
        kinds(b"\x0b\x0c'a\\z \r\n\x0b\x0c\t b\\\r\nc\\\n\rd\\\ne\\\rf'"),
        [T::String(b"ab\nc\nd\ne\nf".to_vec())]
    );
}

#[test]
fn lua_utf8_escapes_allow_surrogates_and_31_bit_values() {
    assert_eq!(
        kinds(br"'\u{00000000000}\u{80}\u{3042}\u{D800}\u{110000}\u{200000}\u{7fffffff}'"),
        [T::String(
            b"\0\xc2\x80\xe3\x81\x82\xed\xa0\x80\xf4\x90\x80\x80\xf8\x88\x80\x80\x80\xfd\xbf\xbf\xbf\xbf\xbf".to_vec()
        )]
    );
}

#[test]
fn long_strings_and_comments_use_matching_levels() {
    assert_eq!(
        kinds(
            b"--[= line\r\n--[==[\xff\0\n]]=]===]==] [[\n\r\xff\0\\n\r\nx\n\ry\rz]] [=[]===]=] --"
        ),
        [
            T::String(b"\xff\0\\n\nx\ny\nz".to_vec()),
            T::String(b"]===".to_vec())
        ]
    );
    assert_eq!(
        kinds(b"[==[\r\n\n\n]==] --[[a]]b -- [=[\rc"),
        [T::String(b"\n\n".to_vec()), T::Name(b"b"), T::Name(b"c")]
    );
}

#[test]
fn malformed_strings_and_comments_report_the_offending_bytes() {
    for (source, start, end) in [
        ("'abc", 0, 4),
        ("'a\nb'", 0, 3),
        ("'\\", 1, 2),
        (r"'ab\q'", 3, 5),
        (r"'\256'", 1, 5),
        (r"'\xFz'", 1, 5),
        (r"'\u7'", 1, 3),
        (r"'\u{}'", 1, 5),
        (r"'\u{80'", 1, 6),
        (r"'\u{80000000}'", 1, 12),
        (" [==x", 1, 4),
        (" [=[abc]]", 1, 9),
        (" --[=[abc]]", 1, 11),
    ] {
        let err = Lexer::new(42, source.as_bytes())
            .unwrap()
            .next_token()
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Lexical);
        assert_eq!(err.span, span(start, end), "{source}");
    }
}

#[test]
#[ignore = "PATH 上の lua に Lua 5.5.1 が必要"]
fn compare_string_bytes_with_lua_load() {
    use std::fmt::Write;
    use std::process::Command;

    // 生の 1 バイト、エスケープ、長括弧を NUL や不正な UTF-8 も含めて調べる。
    let mut inputs = Vec::new();
    for b in 0..=255 {
        inputs.push(vec![b'\'', b, b'\'']);
        inputs.push(vec![b'\'', b'\\', b, b'\'']);
        inputs.push(vec![b'[', b'[', b, b']', b']']);
    }
    for n in [
        0,
        0x7f,
        0x80,
        0x7ff,
        0x800,
        0xd800,
        0xffff,
        0x10000,
        0x10ffff,
        0x110000,
        0x1fffff,
        0x200000,
        0x3ffffff,
        0x4000000,
        0x7fffffff,
        0x80000000u32,
    ] {
        inputs.push(format!(r"'\u{{{n:x}}}'").into_bytes());
    }
    let mut script = String::from(
        r#"
        local function check(src)
            local f = load("return " .. src, "=lexer", "t")
            if not f then print("error") return end
            print((string.gsub(f(), ".", function(c) return string.format("%02x", c:byte()) end)))
        end
    "#,
    );
    for input in &inputs {
        script.push_str("check('");
        for b in input {
            write!(script, "\\x{b:02x}").unwrap();
        }
        script.push_str("')\n");
    }
    let output = Command::new("lua")
        .args(["-E", "-v", "-e", &script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut lines = std::str::from_utf8(&output.stdout).unwrap().lines();
    assert!(lines.next().unwrap().starts_with("Lua 5.5.1 "));
    for input in &inputs {
        let mut lexer = Lexer::new(42, input).unwrap();
        let actual = match lexer.next_token().map(|token| token.kind) {
            Ok(T::String(bytes)) if lexer.next_token().is_ok_and(|token| token.kind == T::Eof) => {
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            }
            _ => String::from("error"),
        };
        assert_eq!(actual, lines.next().unwrap(), "{input:?}");
    }
    assert_eq!(lines.next(), None);
}
