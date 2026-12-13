use luxr_gc::{GlobalHeap, StressMoving};
use luxr_runtime::NumericOp::*;
use luxr_runtime::Value::{Float, Integer, Nil};
use luxr_runtime::{
    LuaString, NumberError, NumericFor, Value, exact_integer, format_float, numeric_binary,
    numeric_bit_not, numeric_cmp, numeric_neg, parse_number,
};
use std::cmp::Ordering::{Equal, Greater, Less};

const TWO_TO_63: f64 = (1u64 << 63) as f64;

#[test]
fn mixed_comparisons_do_not_round_integers_to_float() {
    let high = TWO_TO_63;
    let exact = (1u64 << 53) as f64;
    assert_eq!(exact_integer(high), None);
    assert_eq!(exact_integer(-high), Some(i64::MIN));
    assert_eq!(exact_integer(high.next_down()), Some(i64::MAX - 1023));
    assert_eq!(exact_integer((-high).next_down()), None);
    assert_eq!(exact_integer(-0.0), Some(0));
    for f in [1.5, -0.5, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert_eq!(exact_integer(f), None);
    }
    for (i, f, expected) in [
        (0, -0.0, Equal),
        (0, -0.1, Greater),
        (0, f64::from_bits(1), Less),
        (i64::MAX, high, Less),
        (i64::MAX, high.next_down(), Greater),
        (i64::MIN, -high, Equal),
        (i64::MIN, (-high).next_down(), Greater),
        ((1 << 53) + 1, exact, Greater),
        (-(1 << 53) - 1, -exact, Less),
        (i64::MAX, f64::INFINITY, Less),
        (i64::MIN, f64::NEG_INFINITY, Greater),
    ] {
        assert_eq!(numeric_cmp(Integer(i), Float(f)), Some(expected));
        assert_eq!(numeric_cmp(Float(f), Integer(i)), Some(expected.reverse()));
    }
    for other in [Integer(0), Float(0.0), Float(f64::NAN), Nil] {
        assert_eq!(numeric_cmp(Float(f64::NAN), other), None);
        assert_eq!(numeric_cmp(other, Nil), None);
    }
}

#[test]
fn integer_arithmetic_wraps_and_division_rounds_down() {
    let (min, max) = (i64::MIN, i64::MAX);
    assert_eq!(numeric_neg(Integer(min)), Ok(Integer(min)));
    assert_eq!(
        numeric_binary(Add, Integer(max), Integer(1)),
        Ok(Integer(min))
    );
    assert_eq!(
        numeric_binary(Sub, Integer(min), Integer(1)),
        Ok(Integer(max))
    );
    assert_eq!(
        numeric_binary(Mul, Integer(max), Integer(2)),
        Ok(Integer(-2))
    );
    for (a, b, quotient, remainder) in [
        (3, 2, 1, 1),
        (-3, 2, -2, 1),
        (3, -2, -2, -1),
        (-3, -2, 1, -1),
        (-4, 2, -2, 0),
        (min, -1, min, 0),
        (1, min, -1, min + 1),
        (min, max, -2, max - 1),
    ] {
        let (x, y) = (Integer(a), Integer(b));
        assert_eq!(numeric_binary(FloorDiv, x, y), Ok(Integer(quotient)));
        assert_eq!(numeric_binary(Mod, x, y), Ok(Integer(remainder)));
    }
    for (op, error) in [
        (FloorDiv, NumberError::DivideByZero),
        (Mod, NumberError::ModuloByZero),
    ] {
        assert_eq!(numeric_binary(op, Integer(1), Integer(0)), Err(error));
    }
}

#[test]
fn bitwise_operations_use_exact_integers_and_logical_shifts() {
    assert_eq!(numeric_bit_not(Float(1.0)), Ok(Integer(-2)));
    for (op, a, b, expected) in [
        (BitAnd, -1, 42, 42),
        (BitOr, 10, 12, 14),
        (BitXor, 10, 12, 6),
        (Shl, 1, 63, i64::MIN),
        (Shr, -1, 1, i64::MAX),
        (Shl, -1, -1, i64::MAX),
        (Shr, 1, -1, 2),
    ] {
        assert_eq!(
            numeric_binary(op, Float(a as f64), Integer(b)),
            Ok(Integer(expected))
        );
    }
    for count in [i64::MIN, -65, -64, 64, 65, i64::MAX] {
        for op in [Shl, Shr] {
            assert_eq!(
                numeric_binary(op, Integer(-1), Integer(count)),
                Ok(Integer(0))
            );
        }
    }
    for number in [1.5, TWO_TO_63, f64::INFINITY, f64::NAN] {
        assert_eq!(numeric_bit_not(Float(number)), Err(NumberError::NotInteger));
    }
}

#[test]
fn float_results_keep_their_type_and_ieee_zero_behavior() {
    for (op, x, y, expected) in [
        (Add, Float(2.0), Integer(1), 3.0),
        (Div, Integer(4), Integer(2), 2.0),
        (Pow, Integer(-2), Integer(2), 4.0),
        (FloorDiv, Float(-3.25), Integer(2), -2.0),
        (Mod, Float(-3.25), Integer(2), 0.75),
        (Mod, Integer(3), Float(-2.0), -1.0),
        (Mod, Float(-4.0), Integer(2), -0.0),
        (Div, Integer(1), Integer(0), f64::INFINITY),
        (FloorDiv, Integer(1), Float(-0.0), f64::NEG_INFINITY),
    ] {
        let Float(value) = numeric_binary(op, x, y).unwrap() else {
            panic!()
        };
        assert_eq!(value.to_bits(), expected.to_bits());
    }
    assert!(matches!(numeric_binary(Mod, Float(1.0), Integer(0)), Ok(Float(x)) if x.is_nan()));
    // powf の精度はプラットフォーム依存。
    let reciprocal = numeric_binary(Pow, Integer(2), Integer(-1)).unwrap();
    assert!(matches!(reciprocal, Float(x) if (x - 0.5).abs() < 1e-14));
}

#[test]
fn decimal_output_round_trips_with_lua_55_precision() {
    for (value, text) in [
        (-0.0, "-0.0"),
        (1.1, "1.1"),
        (1.0 / 3.0, "0.33333333333333331"),
        (std::f64::consts::PI, "3.1415926535897931"),
        (1e-4, "0.0001"),
        (1e-5, "1e-05"),
        (1e14, "100000000000000.0"),
        (1e15, "1e+15"),
        (TWO_TO_63, "9.2233720368547758e+18"),
        (f64::from_bits(1), "4.94065645841247e-324"),
        (f64::MAX, "1.7976931348623157e+308"),
    ] {
        assert_eq!(format_float(value), text);
        let Some(Float(parsed)) = parse_number(text.as_bytes()) else {
            panic!()
        };
        assert_eq!(parsed.to_bits(), value.to_bits());
    }
    assert_eq!(format_float(f64::NEG_INFINITY), "-inf");
    assert_eq!(format_float(f64::NAN), "nan");
}

#[test]
fn string_conversion_preserves_number_tags_and_rounds_hex_once() {
    for (input, expected) in [
        (" \x0b-9223372036854775808\t", Integer(i64::MIN)),
        ("9223372036854775808", Float(TWO_TO_63)),
        ("+1.e-2", Float(0.01)),
        ("0xffffffffffffffff", Integer(-1)),
        ("-0X10000000000000001", Integer(-1)),
        ("0x1e2", Integer(482)),
        ("-0xA.8p+1", Float(-21.0)),
        ("0x.1", Float(0.0625)),
        ("0x1.00000000000008p0", Float(1.0)),
        ("0x1.00000000000008000001p0", Float(1.0f64.next_up())),
        ("0x1.fffffffffffff8p1023", Float(f64::INFINITY)),
        ("0x1p-1075", Float(0.0)),
        ("0x1.0000000000000001p-1075", Float(f64::from_bits(1))),
        ("0x1.fffffffffffffp-1023", Float(f64::MIN_POSITIVE)),
        ("0x1p-99999999999999999999999999", Float(0.0)),
    ] {
        assert_eq!(parse_number(input.as_bytes()), Some(expected), "{input:?}");
    }
    for input in [
        "",
        " ",
        "1\0",
        "1 2",
        "NaN",
        "inf",
        "-Infinity",
        "0x",
        "0x.p0",
        "0xp+1",
        "0x1p-",
        "0x1.2.3",
        ".e4",
        "1_2",
        "1e2e3",
        "++1",
        "\u{a0}1",
    ] {
        assert_eq!(parse_number(input.as_bytes()), None, "{input:?}");
    }
    assert_eq!(parse_number(b"2\xff"), None);
}

fn sequence(initial: Value, limit: Value, step: Value) -> Vec<Value> {
    NumericFor::new(initial, limit, step, |_| unreachable!())
        .unwrap()
        .take(5)
        .collect()
}

#[test]
fn integer_loops_stop_before_overflow_in_both_directions() {
    let (min, max) = (i64::MIN, i64::MAX);
    assert_eq!(
        sequence(Integer(max - 1), Float(f64::INFINITY), Integer(1)),
        [Integer(max - 1), Integer(max)]
    );
    assert_eq!(
        sequence(Integer(min + 1), Float(f64::NEG_INFINITY), Integer(-1)),
        [Integer(min + 1), Integer(min)]
    );
    assert_eq!(
        sequence(Integer(0), Integer(min), Integer(min)),
        [Integer(0), Integer(min)]
    );
    assert_eq!(
        sequence(Integer(min), Integer(max), Integer(max)),
        [Integer(min), Integer(-1), Integer(max - 1)]
    );
    assert!(sequence(Integer(max), Float(TWO_TO_63), Integer(-1)).is_empty());
    assert!(sequence(Integer(min), Float(f64::NEG_INFINITY), Integer(1)).is_empty());
    assert_eq!(
        sequence(Integer(-3), Float(-1.5), Integer(1)),
        [Integer(-3), Integer(-2)]
    );
    assert_eq!(
        sequence(Integer(3), Float(1.5), Integer(-1)),
        [Integer(3), Integer(2)]
    );
}

#[test]
fn loop_preparation_follows_lua_error_order_and_float_bounds() {
    let one = Integer(1);
    for (initial, limit, step, error) in [
        (one, Nil, Integer(0), NumberError::ZeroStep),
        (one, one, Float(-0.0), NumberError::ZeroStep),
        (Nil, Nil, Nil, NumberError::ForLimit),
        (one, Nil, one, NumberError::ForLimit),
        (Nil, one, Nil, NumberError::ForStep),
        (Nil, one, one, NumberError::ForInitial),
    ] {
        assert_eq!(
            NumericFor::new(initial, limit, step, |_| None).unwrap_err(),
            error
        );
    }
    assert_eq!(
        sequence(one, Integer(2), Float(0.5)),
        [Float(1.0), Float(1.5), Float(2.0)]
    );
    assert_eq!(
        sequence(Float(2.0), one, Integer(-1)),
        [Float(2.0), Float(1.0)]
    );
    assert!(sequence(one, Float(f64::NAN), one).is_empty());
    assert_eq!(sequence(Float(1.0), Float(f64::NAN), one), [Float(1.0)]);
}

#[test]
fn only_for_converts_strings_without_a_metamethod() {
    let mut heap = GlobalHeap::new(StressMoving::default()).unwrap();
    heap.mutator().scope(|scope| {
        let one = Value::String(scope.alloc(LuaString::new(b"1")).unwrap().handle());
        let two = Value::String(scope.alloc(LuaString::new(b"0x1p+1")).unwrap().handle());
        let convert = |handle| parse_number(scope.read::<LuaString>(handle).unwrap().bytes());
        let integers = NumericFor::new(Integer(1), two, Integer(1), convert).unwrap();
        let floats = NumericFor::new(one, two, Integer(1), convert).unwrap();
        let float_step = NumericFor::new(Integer(1), two, one, convert).unwrap();
        assert_eq!(integers.collect::<Vec<_>>(), [Integer(1), Integer(2)]);
        assert_eq!(floats.collect::<Vec<_>>(), [Float(1.0), Float(2.0)]);
        assert_eq!(float_step.collect::<Vec<_>>(), [Float(1.0), Float(2.0)]);
        assert_eq!(
            numeric_binary(Add, one, Integer(1)),
            Err(NumberError::NotNumber)
        );
        assert_eq!(numeric_neg(one), Err(NumberError::NotNumber));
    });
}

fn reference_lua(script: &str) -> String {
    let output = std::process::Command::new("lua")
        .args([
            "-E",
            "-e",
            r#"assert(_VERSION == "Lua 5.5"); math.randomseed(55, 1)"#,
            "-e",
            script,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "PATH 上に Lua 5.5 の参照実装が必要"]
fn compare_float_text_with_reference_lua() {
    let text = reference_lua(
        r#"
        for i = 1, 10000 do
            local bits = math.random(0)
            local x = string.unpack(">d", string.pack(">i8", bits))
            if math.abs(x) < math.huge then
                print(string.format("%016x", bits), tostring(x), string.format("%a", x))
            end
        end
    "#,
    );
    assert!(text.lines().count() > 9900);
    for row in text.lines() {
        let mut columns = row.split('\t');
        let bits = u64::from_str_radix(columns.next().unwrap(), 16).unwrap();
        let decimal = columns.next().unwrap();
        let hex = columns.next().unwrap();
        assert_eq!(format_float(f64::from_bits(bits)), decimal, "{row}");
        for number in [decimal, hex] {
            let Some(Float(parsed)) = parse_number(number.as_bytes()) else {
                panic!("{row}")
            };
            assert_eq!(parsed.to_bits(), bits, "{row}");
        }
    }
}

#[test]
#[ignore = "PATH 上に Lua 5.5 の参照実装が必要"]
fn compare_integer_arithmetic_with_reference_lua() {
    let text = reference_lua(
        r#"
        for i = 1, 1000 do
            local a, b = math.random(0), math.random(0)
            if b == 0 then b = -1 end
            local n = math.random(-70, 70)
            print(a, b, n, a+b, a-b, a*b, a//b, a%b, a&b, a|b, a~b, a<<n, a>>n)
        end
    "#,
    );
    assert_eq!(text.lines().count(), 1000);
    for row in text.lines() {
        let mut values = row.split('\t').map(|s| Integer(s.parse().unwrap()));
        let a = values.next().unwrap();
        let b = values.next().unwrap();
        let count = values.next().unwrap();
        for op in [
            Add, Sub, Mul, FloorDiv, Mod, BitAnd, BitOr, BitXor, Shl, Shr,
        ] {
            let rhs = if matches!(op, Shl | Shr) { count } else { b };
            assert_eq!(
                numeric_binary(op, a, rhs),
                Ok(values.next().unwrap()),
                "{op:?} {row}"
            );
        }
    }
}
