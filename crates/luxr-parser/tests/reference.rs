//! `cargo test -p luxr-parser --test reference -- --ignored` で Lua 5.5.1 と照合する。
//! チャンクは実行しない。名前解決や代入先の可変性で失敗する例は比較から外す。

use luxr_parser::{Options, parse, parse_with_options};
use std::io::Write;
use std::process::{Command, Stdio};

// 出力前に全入力を読み、親子が互いにパイプの空きを待つのを防ぐ。
const LUA: &str = r#"
local input = io.read("a")
local function accepts(source)
    return load(source, "=reference", "t") ~= nil
end
print(accepts("local global"))
local pos = 1
while pos <= #input do
    local source
    source, pos = string.unpack(">s4", input, pos)
    print(accepts(source))
end
"#;

fn declarations(cases: &mut Vec<String>) {
    for scope in ["local", "global"] {
        // 前置属性は各変数の既定値。個別の属性で上書きできる。
        for attr in ["", "<const>", "<close>", "<unknown>"] {
            for names in [
                "x",
                "x, y",
                "x<const>, y",
                "x<close>, y<const>",
                "x<close>, y<close>",
                "x<unknown>",
                "x<const><close>",
                "*",
                "*, x",
                "function f() end",
            ] {
                cases.push(format!("{scope} {attr} {names}"));
            }
        }
        for tail in [
            "x, y = 1, 2",
            "x<const> = 1",
            "x<const>=1",
            "x, *",
            "* = 1",
            "function t.f() end",
            "function t:f() end",
            "function f<const>() end",
        ] {
            cases.push(format!("{scope} {tail}"));
        }
    }
    for params in [
        "",
        "x",
        "x, y",
        "...",
        "...args",
        "x,... args",
        "...global",
        "x,",
        "x y",
        "x<const>",
        "...args<const>",
        "..., x",
        "...args, ...",
        "...end",
    ] {
        for head in [
            "local function f",
            "global function f",
            "function a.b:c",
            "return function",
        ] {
            cases.push(format!("{head}({params}) end"));
        }
    }
}

fn expressions(cases: &mut Vec<String>) {
    let binary = [
        "+", "-", "*", "/", "//", "%", "^", "&", "|", "~", "<<", ">>", "..", "==", "~=", "<", "<=",
        ">", ">=", "and", "or",
    ];
    for op in binary {
        cases.push(format!("return x {op}"));
        for next in binary {
            cases.push(format!("return x {op} y {next} z"));
        }
        for unary in ["-", "~", "#", "not"] {
            cases.push(format!("return {unary} x {op} {unary} y"));
        }
    }
    // 同じ接尾辞列を式、文、代入先として試す。
    for base in ["x", "(x)", "f()", "(a + b)", "({})", "{}", "global"] {
        for suffix in [
            "", ".k", "[i]", "()", "(1, 2)", "{}", "'s'", ":m()", ":m{}", ":m", "().k[i]",
        ] {
            cases.push(format!("return {base}{suffix}"));
            cases.push(format!("{base}{suffix}"));
            cases.push(format!("{base}{suffix}, t.k = 1, 2"));
        }
    }
    for field in ["x", "x=2", "[f()]=3", "g()", "...", "[x]", "x="] {
        for separator in [",", ";", "", ",,"] {
            cases.push(format!("return {{1{separator} {field}{separator}}}"));
        }
    }
}

fn statement_prefixes(chunks: &mut Vec<Vec<u8>>) {
    // 各バイト境界で打ち切り、途中までしか入力されなかった場合も比較する。
    for statement in [
        ";;",
        "::again:: do goto again end",
        "if a then f() elseif b then g() else h() end",
        "while true do if x then break end end",
        "repeat local x = f() until x",
        "for i=1,10 do end",
        "for i=10,1,-1 do break end",
        "for k,v in f(),x,y do end",
        "do return; end",
        "return 1, ...",
        "function f(...args) return args[1], ... end",
        "global --x\n<const> *",
        "return {1, x=2; [f()]=3, g(), ...;}",
        "f()[k]:m 's' [[str]] {} ()",
        "--[==[\n]=]\n]==] return true, false, nil",
    ] {
        for end in 1..=statement.len() {
            chunks.push(statement.as_bytes()[..end].to_vec());
        }
    }
}

fn literals(cases: &mut Vec<String>) {
    for base in [".5", "1", "1.", "0x", "0Xf.", "0x.8", "0x1e"] {
        for tail in [
            "", "e999", "E+", "p+1", "P-", ".3", "_2", "abc", "..2", " .. 2",
        ] {
            cases.push(format!("return {base}{tail}"));
        }
    }
    for literal in [
        "[==[\r\na]=]b]==]",
        "[=[a]]",
        "[=x",
        "'abc",
        "\"a\\\r\nb\"",
        "'\\z \n\t b'",
        r"'\2550'",
        r"'\256'",
        r"'\xA0'",
        r"'\x0'",
        r"'\u{}'",
        r"'\u{d800}'",
        r"'\u{7fffffff}'",
        r"'\u{80000000}'",
        r"'\u{0'",
    ] {
        cases.push(format!("return {literal}"));
    }
}

fn chunks() -> Vec<Vec<u8>> {
    let mut cases: Vec<_> = [
        "",
        "goto done; ::done::",
        "for i=1 do end",
        "for x,y=1,2 do end",
        "for k in do end",
        "break",
        "while x do local function f() break end end",
        "return; f()",
        "return 1;;",
        "function f() return ... end",
        "function f(...) return function() return ... end end",
        "global = 1",
        "global global",
        "local global",
        "function global() end",
        "f(a,)",
        "a, f() = 1, 2",
        "(a) = 1",
        "--[=broken",
        "--[=[",
        "#!/bin/lua\nreturn 1",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    declarations(&mut cases);
    expressions(&mut cases);
    literals(&mut cases);
    let mut chunks: Vec<_> = cases.into_iter().map(String::into_bytes).collect();
    statement_prefixes(&mut chunks);
    for byte in 0..=u8::MAX {
        for (prefix, suffix) in [
            (b"return ".as_slice(), b"0".as_slice()),
            (b"return '", b"'"),
            (b"return '\\", b"'"),
            (b"return [=[", b"]=]"),
            (b"--", b"\r\nreturn 1"),
        ] {
            chunks.push([prefix, &[byte], suffix].concat());
        }
    }
    chunks.sort_unstable();
    chunks.dedup();
    chunks
}

#[test]
#[ignore = "PATH 上の lua に Lua 5.5.1 が必要"]
fn compare_chunk_acceptance() -> Result<(), Box<dyn std::error::Error>> {
    let chunks = chunks();
    // 長さを先に渡し、改行、NUL、UTF-8 でないバイト列もそのまま比較する。
    let mut input = Vec::new();
    for chunk in &chunks {
        input.extend(u32::try_from(chunk.len())?.to_be_bytes());
        input.extend_from_slice(chunk);
    }
    let mut child = Command::new("lua")
        .args(["-E", "-v", "-e", LUA])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let sent = child.stdin.take().unwrap().write_all(&input);
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    sent?;
    let mut lines = std::str::from_utf8(&output.stdout)?.lines();
    let version = lines.next().unwrap();
    assert!(version.starts_with("Lua 5.5.1 "), "{version}");
    // 参照実装をビルドしたときの LUA_COMPAT_GLOBAL に合わせる。
    let options = Options {
        compat_global: lines.next().unwrap().parse()?,
        ..Default::default()
    };
    eprintln!(
        "{} 件を比較 (LUA_COMPAT_GLOBAL={})",
        chunks.len(),
        options.compat_global
    );
    for chunk in chunks {
        let expected = lines.next().unwrap().parse::<bool>()?;
        let result = if options.compat_global {
            parse_with_options(0, &chunk, options)
        } else {
            parse(0, &chunk)
        };
        assert_eq!(
            result.is_ok(),
            expected,
            "{} {:?}",
            chunk.escape_ascii(),
            result.err()
        );
    }
    assert_eq!(lines.next(), None);
    Ok(())
}
