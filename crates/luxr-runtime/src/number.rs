//! Lua の数値演算。文字列の算術メタメソッドはここでは適用しない。

use crate::Value::{self, Float, Integer};
use luxr_gc::GcRef;
use std::cmp::Ordering;
use std::fmt;

// i64::MAX は f64 に変換すると 2^63 に切り上がる。上端を含めない。
const INTEGER_END: f64 = -(i64::MIN as f64);

/// 数学的に等しい Lua 整数が存在する場合に限り変換する。
pub fn exact_integer(value: f64) -> Option<i64> {
    let integer = value as i64;
    (value < INTEGER_END && integer as f64 == value).then_some(integer)
}

/// NaN または数値以外を含む場合は順序がない。
pub fn numeric_cmp(a: Value, b: Value) -> Option<Ordering> {
    match (a, b) {
        (Integer(x), Integer(y)) => Some(x.cmp(&y)),
        (Float(x), Float(y)) => x.partial_cmp(&y),
        (Integer(i), Float(f)) => compare_integer_float(i, f),
        (Float(f), Integer(i)) => compare_integer_float(i, f).map(Ordering::reverse),
        _ => None,
    }
}

fn compare_integer_float(integer: i64, float: f64) -> Option<Ordering> {
    if float >= INTEGER_END {
        Some(Ordering::Less)
    } else if let Some(other) = exact_integer(float) {
        Some(integer.cmp(&other))
    } else {
        // 小数部を持つ f64 の絶対値は 2^52 未満。その近傍の整数は丸めずに表せる。
        (integer as f64).partial_cmp(&float)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumberError {
    NotNumber,
    NotInteger,
    DivideByZero,
    ModuloByZero,
    ForInitial,
    ForLimit,
    ForStep,
    ZeroStep,
}

impl fmt::Display for NumberError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotNumber => "number expected",
            Self::NotInteger => "number has no integer representation",
            Self::DivideByZero => "attempt to divide by zero",
            Self::ModuloByZero => "attempt to perform 'n%0'",
            Self::ForInitial => "bad 'for' initial value",
            Self::ForLimit => "bad 'for' limit",
            Self::ForStep => "bad 'for' step",
            Self::ZeroStep => "'for' step is zero",
        })
    }
}

impl std::error::Error for NumberError {}

fn as_integer(value: Value) -> Result<i64, NumberError> {
    match value {
        Integer(i) => Ok(i),
        Float(f) => exact_integer(f).ok_or(NumberError::NotInteger),
        _ => Err(NumberError::NotNumber),
    }
}

fn as_float(value: Value) -> Result<f64, NumberError> {
    match value {
        Integer(i) => Ok(i as f64),
        Float(f) => Ok(f),
        _ => Err(NumberError::NotNumber),
    }
}

pub fn numeric_neg(value: Value) -> Result<Value, NumberError> {
    match value {
        Integer(i) => Ok(Integer(i.wrapping_neg())),
        Float(f) => Ok(Float(-f)),
        _ => Err(NumberError::NotNumber),
    }
}

pub fn numeric_bit_not(value: Value) -> Result<Value, NumberError> {
    Ok(Integer(!as_integer(value)?))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

/// メタメソッドを探索する前に適用する組み込み演算。
pub fn numeric_binary(op: NumericOp, a: Value, b: Value) -> Result<Value, NumberError> {
    use NumericOp::*;
    Ok(match (op, a, b) {
        (Add, Integer(x), Integer(y)) => Integer(x.wrapping_add(y)),
        (Sub, Integer(x), Integer(y)) => Integer(x.wrapping_sub(y)),
        (Mul, Integer(x), Integer(y)) => Integer(x.wrapping_mul(y)),
        (FloorDiv, Integer(_), Integer(0)) => return Err(NumberError::DivideByZero),
        (Mod, Integer(_), Integer(0)) => return Err(NumberError::ModuloByZero),
        (FloorDiv | Mod, Integer(x), Integer(y)) => {
            // 商を負の無限大へ丸め、余りの符号を除数に合わせる。
            // MIN / -1 と MIN % -1 もラップさせる。
            let remainder = x.wrapping_rem(y);
            let adjust = remainder != 0 && (x < 0) != (y < 0);
            if op == FloorDiv {
                Integer(x.wrapping_div(y) - i64::from(adjust))
            } else {
                Integer(if adjust { remainder + y } else { remainder })
            }
        }
        (Add, _, _) => Float(as_float(a)? + as_float(b)?),
        (Sub, _, _) => Float(as_float(a)? - as_float(b)?),
        (Mul, _, _) => Float(as_float(a)? * as_float(b)?),
        (Div, _, _) => Float(as_float(a)? / as_float(b)?),
        (FloorDiv, _, _) => Float((as_float(a)? / as_float(b)?).floor()),
        (Mod, _, _) => {
            let (x, y) = (as_float(a)?, as_float(b)?);
            let r = x % y;
            Float(if (r > 0.0 && y < 0.0) || (r < 0.0 && y > 0.0) {
                r + y
            } else {
                r
            })
        }
        (Pow, _, _) => {
            let (x, y) = (as_float(a)?, as_float(b)?);
            Float(if y == 2.0 { x * x } else { x.powf(y) })
        }
        (BitAnd, _, _) => Integer(as_integer(a)? & as_integer(b)?),
        (BitOr, _, _) => Integer(as_integer(a)? | as_integer(b)?),
        (BitXor, _, _) => Integer(as_integer(a)? ^ as_integer(b)?),
        (Shl, _, _) => Integer(shift(as_integer(a)?, as_integer(b)?)),
        (Shr, _, _) => Integer(shift(as_integer(a)?, as_integer(b)?.wrapping_neg())),
    })
}

fn shift(value: i64, count: i64) -> i64 {
    let width = count.unsigned_abs();
    if width >= 64 {
        0
    } else if count < 0 {
        ((value as u64) >> width) as i64
    } else {
        value << width
    }
}

/// Lua 5.5 の double 用の十進表記。15 桁で読み戻せなければ 17 桁を使う。
pub fn format_float(value: f64) -> String {
    if !value.is_finite() {
        let sign = if value.is_sign_negative() { "-" } else { "" };
        let name = if value.is_nan() { "nan" } else { "inf" };
        return format!("{sign}{name}");
    }
    let first = format!("{value:.14e}");
    let (scientific, precision) = if first.parse() == Ok(value) {
        (first, 15)
    } else {
        (format!("{value:.16e}"), 17)
    };
    let (digits, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    // %g は丸めた後の指数で固定小数点と指数表記を切り替える。
    if !(-4..precision).contains(&exponent) {
        let digits = digits.trim_end_matches('0').trim_end_matches('.');
        return format!("{digits}e{exponent:+03}");
    }
    let decimals = (precision - exponent - 1) as usize;
    let mut fixed = format!("{value:.decimals$}");
    if decimals == 0 {
        fixed.push_str(".0");
    } else {
        while fixed.ends_with('0') && !fixed.ends_with(".0") {
            fixed.pop();
        }
    }
    fixed
}

/// 数値 for や tonumber 用の変換。前後の空白を除く全バイトが数値であることを要求する。
pub fn parse_number(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_matches(|c| matches!(c, ' ' | '\t'..='\r'));
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if let Some(hex) = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        let value = parse_hex(hex)?;
        return if text.starts_with('-') {
            numeric_neg(value).ok()
        } else {
            Some(value)
        };
    }
    // Rust の浮動小数点パーサが受け付ける inf や NaN は Lua の数値ではない。
    if !matches!(unsigned.as_bytes().first(), Some(b'0'..=b'9' | b'.')) {
        return None;
    }
    if let Ok(integer) = text.parse() {
        return Some(Integer(integer));
    }
    text.parse().ok().map(Float)
}

fn parse_hex(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    if !text.contains(['.', 'p', 'P']) {
        // 十六進整数では 64 ビットを超えた桁を捨てる。
        let mut value = 0i64;
        for digit in text.chars() {
            value = (value << 4) | i64::from(digit.to_digit(16)?);
        }
        return Some(Integer(value));
    }

    let (digits, mut exponent) = if let Some((digits, power)) = text.split_once(['p', 'P']) {
        let magnitude = power.strip_prefix(['+', '-']).unwrap_or(power);
        if magnitude.is_empty() {
            return None;
        }
        let mut exponent = 0i64;
        for c in magnitude.chars() {
            exponent = exponent
                .saturating_mul(10)
                .saturating_add(i64::from(c.to_digit(10)?));
        }
        (
            digits,
            if power.starts_with('-') {
                -exponent
            } else {
                exponent
            },
        )
    } else {
        (text, 0)
    };
    if digits.is_empty() || digits == "." {
        return None;
    }
    let mut fraction = false;
    let mut significand = 0u64;
    let mut sticky = false;
    for digit in digits.chars() {
        if digit == '.' && !fraction {
            fraction = true;
            continue;
        }
        let nibble = u64::from(digit.to_digit(16)?);
        if fraction {
            exponent = exponent.saturating_sub(4);
        }
        // 仮数 53 ビットより数ビット余分に保持し、残りは非ゼロの有無だけを記録する。
        if significand < 1 << 56 {
            significand = (significand << 4) | nibble;
        } else {
            exponent = exponent.saturating_add(4);
            sticky |= nibble != 0;
        }
    }
    Some(Float(binary_float(significand, exponent, sticky)))
}

// significand × 2^exponent を、非正規化数も含めて一度だけ最近接偶数に丸める。
fn binary_float(significand: u64, exponent: i64, sticky: bool) -> f64 {
    let top = exponent.saturating_add(63 - i64::from(significand.leading_zeros()));
    if significand == 0 || top < -1075 {
        return 0.0;
    }
    if top > 1023 {
        return f64::INFINITY;
    }
    let shift = top.max(-1022) - 52 - exponent;
    let rounded = if shift > 0 {
        let truncated = significand >> shift;
        let halfway = 1 << (shift - 1);
        let remainder = significand & ((1 << shift) - 1);
        let round_up =
            remainder > halfway || (remainder == halfway && (sticky || truncated & 1 == 1));
        truncated + u64::from(round_up)
    } else {
        significand << -shift
    };
    // 仮数の先頭ビットと丸めの繰り上がりを指数に加算する。
    let bias = (top.max(-1022) + 1022) as u64;
    f64::from_bits((bias << 52) + rounded)
}

/// 数値 for の反復状態。初回の next で本体に渡す最初の制御値を返す。
/// 準備時にだけ文字列を参照し、反復中は GC 参照を保持しない。
#[derive(Clone, Debug)]
pub struct NumericFor(Option<ForState>);

#[derive(Clone, Copy, Debug)]
enum ForState {
    Integer { next: i64, limit: i64, step: i64 },
    Float { next: f64, limit: f64, step: f64 },
}

impl NumericFor {
    /// string_number は文字列の内容を parse_number で変換する。
    /// 整数ループかどうかは変換前の初期値とステップで決める。
    pub fn new(
        initial: Value,
        limit: Value,
        step: Value,
        mut string_number: impl FnMut(GcRef) -> Option<Value>,
    ) -> Result<Self, NumberError> {
        let mut convert = |value| match value {
            Value::String(handle) => string_number(handle),
            Integer(_) | Float(_) => Some(value),
            _ => None,
        };
        if let (Integer(next), Integer(step)) = (initial, step) {
            if step == 0 {
                return Err(NumberError::ZeroStep);
            }
            let limit = match convert(limit) {
                Some(Integer(i)) => i,
                Some(Float(f)) => {
                    let rounded = if step > 0 { f.floor() } else { f.ceil() };
                    match exact_integer(rounded) {
                        Some(i) => i,
                        None if f > 0.0 && step > 0 => i64::MAX,
                        None if (f < 0.0 || f.is_nan()) && step < 0 => i64::MIN,
                        None => return Ok(Self(None)),
                    }
                }
                _ => return Err(NumberError::ForLimit),
            };
            let run = if step > 0 {
                next <= limit
            } else {
                next >= limit
            };
            return Ok(Self(run.then_some(ForState::Integer { next, limit, step })));
        }

        // Lua 5.5.1 と同じ順で検査する。複数の値が不正な場合のエラー順序に影響する。
        let mut float = |value| as_float(convert(value)?).ok();
        let limit = float(limit).ok_or(NumberError::ForLimit)?;
        let step = float(step).ok_or(NumberError::ForStep)?;
        let next = float(initial).ok_or(NumberError::ForInitial)?;
        if step == 0.0 {
            return Err(NumberError::ZeroStep);
        }
        // NaN に対して初回は範囲外か、更新後は範囲内かを調べる点が異なる。
        let skip = if step > 0.0 {
            next > limit
        } else {
            next < limit
        };
        Ok(Self((!skip).then_some(ForState::Float {
            next,
            limit,
            step,
        })))
    }
}

impl Iterator for NumericFor {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        match self.0? {
            ForState::Integer { next, limit, step } => {
                self.0 = next
                    .checked_add(step)
                    .filter(|&i| if step > 0 { i <= limit } else { i >= limit })
                    .map(|next| ForState::Integer { next, limit, step });
                Some(Integer(next))
            }
            ForState::Float { next, limit, step } => {
                let value = next + step;
                let run = if step > 0.0 {
                    value <= limit
                } else {
                    value >= limit
                };
                self.0 = run.then_some(ForState::Float {
                    next: value,
                    limit,
                    step,
                });
                Some(Float(next))
            }
        }
    }
}
