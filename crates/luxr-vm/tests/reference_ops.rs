//! `cargo test -p luxr-vm --test reference_ops -- --ignored` で Lua 5.5.1 と照合する。

use luxr_bytecode::Count::Fixed;
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{BinaryOp::*, CompareOp::*, Proto, Reg as R, UnaryOp::*, verify};
use luxr_gc::MarkSweep;
use luxr_vm::{
    Session, Value,
    Value::{Boolean, Float, Integer, Nil},
    Vm, VmResult,
};
use std::fmt::Write;
use std::process::Command;

// 組み込み演算だけを比較するので文字列ライブラリの算術メタメソッドを外す。
// 文字列は任意のバイト列、浮動小数点数は NaN を除いてビット単位で比較する。
const LUA: &str = r#"
debug.setmetatable("", nil)
local nan = string.unpack(">d", "\x7f\xf8\0\0\0\0\0\0")
local v = table.pack(nil, true, false, math.mininteger, math.maxinteger,
    2.0^63, -0.0, math.huge, -math.huge, -nan, nan,
    -65,-64,-63,-3,-2,-1,0,1,2,3,10,63,64,65,
    -3.5,-3.0,-1.25,0.0,0.5,1.0,1.25,1234.56, "", "2", "a", "zz", "12345", "a\0\255")
local function hex(s)
    return (string.gsub(s, ".", function(c) return string.format("%02x", string.byte(c)) end))
end
local function encode(ok, x)
    if not ok then return "error" end
    if type(x) == "string" then return "s" .. hex(x) end
    if math.type(x) ~= "float" then return tostring(x) end
    if x ~= x then return "nan" end
    return "f" .. hex(string.pack(">d", x))
end
local function run(f, unary)
    for i = 1, v.n do
        for j = 1, unary and 1 or v.n do
            print(encode(pcall(f, v[i], v[j])))
        end
    end
end
"#;

fn inputs(cx: &mut Session<'_, '_, MarkSweep>) -> VmResult<Vec<Value>> {
    let mut values = vec![
        Nil,
        Boolean(true),
        Boolean(false),
        Integer(i64::MIN),
        Integer(i64::MAX),
        Float(2f64.powi(63)),
        Float(-0.0),
        Float(f64::INFINITY),
        Float(f64::NEG_INFINITY),
        Float(-f64::NAN),
        Float(f64::NAN),
    ];
    values.extend([-65, -64, -63, -3, -2, -1, 0, 1, 2, 3, 10, 63, 64, 65].map(Integer));
    values.extend([-3.5, -3.0, -1.25, 0.0, 0.5, 1.0, 1.25, 1234.56].map(Float));
    for bytes in [b"".as_slice(), b"2", b"a", b"zz", b"12345", b"a\0\xff"] {
        values.push(cx.string(bytes)?);
    }
    Ok(values)
}

fn encode(cx: &Session<'_, '_, MarkSweep>, result: VmResult<Vec<Value>>) -> String {
    let Ok(values) = result else {
        return "error".into();
    };
    match values.as_slice() {
        [Nil] => "nil".into(),
        [Boolean(b)] => b.to_string(),
        [Integer(i)] => i.to_string(),
        [Float(f)] if f.is_nan() => "nan".into(),
        [Float(f)] => format!("f{:016x}", f.to_bits()),
        [v @ Value::String(_)] => {
            let mut text = String::from("s");
            for byte in cx.bytes(*v).unwrap() {
                write!(text, "{byte:02x}").unwrap();
            }
            text
        }
        _ => panic!("unexpected results: {values:?}"),
    }
}

#[test]
#[ignore = "requires Lua 5.5.1 as lua on PATH"]
fn compare_all_builtin_operators() -> Result<(), Box<dyn std::error::Error>> {
    let (a, b) = (R(0), R(1));
    let ops = [
        ("-x", Unary(Neg, a, a)),
        ("~x", Unary(BitNot, a, a)),
        ("#x", Unary(Len, a, a)),
        ("not x", Unary(Not, a, a)),
        ("x+y", Binary(Add, a, a, b)),
        ("x-y", Binary(Sub, a, a, b)),
        ("x*y", Binary(Mul, a, a, b)),
        ("x/y", Binary(Div, a, a, b)),
        ("x//y", Binary(FloorDiv, a, a, b)),
        ("x%y", Binary(Mod, a, a, b)),
        ("x^y", Binary(Pow, a, a, b)),
        ("x&y", Binary(BitAnd, a, a, b)),
        ("x|y", Binary(BitOr, a, a, b)),
        ("x~y", Binary(BitXor, a, a, b)),
        ("x<<y", Binary(Shl, a, a, b)),
        ("x>>y", Binary(Shr, a, a, b)),
        ("x..y", Binary(Concat, a, a, b)),
        ("x==y", Compare(Eq, a, a, b)),
        ("x~=y", Compare(Ne, a, a, b)),
        ("x<y", Compare(Lt, a, a, b)),
        ("x<=y", Compare(Le, a, a, b)),
        ("x>y", Compare(Gt, a, a, b)),
        ("x>=y", Compare(Ge, a, a, b)),
    ];
    let mut script = String::from(LUA);
    for (expr, op) in ops {
        writeln!(
            script,
            "run(function(x,y) return {expr} end, {})",
            matches!(op, Unary(..))
        )?;
    }
    let output = Command::new("lua")
        .args(["-E", "-v", "-e", &script])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut lines = std::str::from_utf8(&output.stdout)?.lines();
    let version = lines.next().unwrap();
    assert!(version.starts_with("Lua 5.5.1 "), "{version}");
    let mut vm = Vm::new(MarkSweep::default())?;
    for (expr, op) in ops {
        let mut p = Proto::new(2, vec![op, Return(a, Fixed(1))]);
        p.params = 2;
        let chunk = verify(p)?;
        vm.scope(|cx| -> VmResult<()> {
            let f = cx.load(&chunk)?;
            let values = inputs(cx)?;
            let rhs = if matches!(op, Unary(..)) {
                &values[..1]
            } else {
                &values
            };
            for &x in &values {
                for &y in rhs {
                    let result = cx.call(f, &[x, y]);
                    assert_eq!(
                        encode(cx, result),
                        lines.next().unwrap(),
                        "{expr} x={x:?} y={y:?}"
                    );
                }
            }
            Ok(())
        })?;
    }
    assert_eq!(lines.next(), None);
    Ok(())
}
