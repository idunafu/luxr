//! 字句解析と実行時の文字列変換で共有する Lua の数値変換。

#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    Integer(i64),
    Float(f64),
}

use Number::{Float, Integer};

/// 数値 for や tonumber 用の変換。前後の空白を除く全バイトが数値であることを要求する。
pub fn parse(bytes: &[u8]) -> Option<Number> {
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
            Some(match value {
                Integer(i) => Integer(i.wrapping_neg()),
                Float(n) => Float(-n),
            })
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
    // 巨大な指数と仮数の桁数が打ち消し合うとき、標準の変換で指数が先に
    // 飽和しないようにする。通常の長さのリテラルは直接変換できる。
    if unsigned.len() > 1024
        && let Some((digits, power)) = unsigned.split_once(['e', 'E'])
    {
        let n = long_decimal(digits, exponent(power)?)?;
        return Some(Float(if text.starts_with('-') { -n } else { n }));
    }
    text.parse().ok().map(Float)
}

fn exponent(power: &str) -> Option<i64> {
    let magnitude = power.strip_prefix(['+', '-']).unwrap_or(power);
    if magnitude.is_empty() {
        return None;
    }
    let mut value = 0i64;
    for c in magnitude.chars() {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(c.to_digit(10)?));
    }
    Some(if power.starts_with('-') {
        -value
    } else {
        value
    })
}

fn long_decimal(digits: &str, power: i64) -> Option<f64> {
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    // 隣り合う binary64 の中点は十進の有効数字 768 桁以内で表せる
    // (最大 54 ビットの整数 × 5^1075)。以降は非ゼロの有無だけが丸めに効く。
    let mut kept = String::with_capacity(769);
    let mut before = whole.len() as i64;
    let mut sticky = false;
    for b in whole.bytes().chain(fraction.bytes()) {
        if !b.is_ascii_digit() {
            return None;
        }
        if kept.is_empty() && b == b'0' {
            before -= 1;
        } else if kept.len() < 768 {
            kept.push(char::from(b));
        } else {
            sticky |= b != b'0';
        }
    }
    if kept.is_empty() {
        return Some(0.0);
    }
    if sticky {
        kept.push('1');
    }
    let exp = power.saturating_add(before - kept.len() as i64);
    format!("{kept}e{exp}").parse().ok()
}

fn parse_hex(text: &str) -> Option<Number> {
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
        (digits, exponent(power)?)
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

#[cfg(test)]
mod tests {
    use super::{Number::*, parse};

    #[test]
    fn cancelling_exponents_are_scaled_before_conversion() {
        let zeros = "0".repeat(if cfg!(miri) { 1100 } else { 655_360 });
        let n = zeros.len();
        for (input, result) in [
            (format!("1{zeros}e-{n}"), 1.0),
            (format!("-.{zeros}1E+{}", n + 1), -1.0),
            (format!("25.{zeros}e-1"), 2.5),
            (format!("0.{zeros}1e-1"), 0.0),
            (format!("1{zeros}e+99999999999999999999999"), f64::INFINITY),
        ] {
            assert_eq!(parse(input.as_bytes()), Some(Float(result)));
        }
        let half = "1.00000000000000011102230246251565404236316680908203125";
        assert_eq!(
            parse(format!("{half}{zeros}e0").as_bytes()),
            Some(Float(1.0))
        );
        assert_eq!(
            parse(format!("{half}{zeros}1e0").as_bytes()),
            Some(Float(1.0f64.next_up()))
        );
        for tail in ["e", "e+", ".3.4e0", "e0e2", "ze1"] {
            assert_eq!(parse(format!("1{zeros}{tail}").as_bytes()), None);
        }
    }
}
