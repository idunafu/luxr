//! Lua のソースをバイト列のまま、要求されたトークンまで読む。

use crate::{Diagnostic, Span};
use luxr_numeral::{Number, parse};

#[derive(Debug, Clone, PartialEq)]
pub struct Token<'src> {
    pub kind: TokenKind<'src>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind<'src> {
    Eof,
    Name(&'src [u8]),
    String(Vec<u8>),
    Integer(i64),
    Float(f64),

    And,
    Break,
    Do,
    Else,
    ElseIf,
    End,
    False,
    For,
    Function,
    Global,
    Goto,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,

    Plus,
    Minus,
    Star,
    Slash,
    FloorDiv,
    Percent,
    Caret,
    Hash,
    Amp,
    Pipe,
    Tilde,
    Shl,
    Shr,
    EqEq,
    NotEq,
    Le,
    Ge,
    Lt,
    Gt,
    Assign,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    DoubleColon,
    Semicolon,
    Colon,
    Comma,
    Dot,
    Concat,
    Dots,
}

/// 識別子は入力から借用し、文字列リテラルだけを復号して保持する。
#[derive(Debug)]
pub struct Lexer<'src> {
    source: u32,
    bytes: &'src [u8],
    pos: usize,
}

impl<'src> Lexer<'src> {
    /// 入力は Lua の load に渡すテキストと同様に扱う。ファイル固有の前処理は行わない。
    pub fn new(source: u32, bytes: &'src [u8]) -> Result<Self, Diagnostic> {
        if bytes.len() > u32::MAX as usize {
            return Err(Diagnostic::limit(
                Span {
                    source,
                    start: u32::MAX,
                    end: u32::MAX,
                },
                "source too large",
            ));
        }
        Ok(Self {
            source,
            bytes,
            pos: 0,
        })
    }

    /// 空白とコメントを読み飛ばす。入力末尾では何度呼んでも同じ EOF を返す。
    pub fn next_token(&mut self) -> Result<Token<'src>, Diagnostic> {
        use TokenKind::*;

        loop {
            self.skip_space();
            let start = self.pos;
            let Some(c) = self.bump() else {
                return Ok(Token {
                    kind: Eof,
                    span: self.span(start),
                });
            };
            let kind = match c {
                b'-' if self.eat(b'-') => {
                    self.comment(start)?;
                    continue;
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    while self
                        .peek()
                        .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        self.pos += 1;
                    }
                    word(&self.bytes[start..self.pos])
                }
                b'"' | b'\'' => String(self.quoted(start, c)?),
                b'[' => {
                    let level = self.equals();
                    if self.eat(b'[') {
                        let mut value = Vec::new();
                        self.long_bracket(start, level, Some(&mut value))?;
                        String(value)
                    } else if level == 0 {
                        LBracket
                    } else {
                        return Err(self.error(start, "invalid long string delimiter"));
                    }
                }
                b'.' if self.eat(b'.') => {
                    if self.eat(b'.') {
                        Dots
                    } else {
                        Concat
                    }
                }
                b'.' if !matches!(self.peek(), Some(b'0'..=b'9')) => Dot,
                b'.' | b'0'..=b'9' => self.numeral(start)?,
                b'+' => Plus,
                b'-' => Minus,
                b'*' => Star,
                b'/' if self.eat(b'/') => FloorDiv,
                b'/' => Slash,
                b'%' => Percent,
                b'^' => Caret,
                b'#' => Hash,
                b'&' => Amp,
                b'|' => Pipe,
                b'~' if self.eat(b'=') => NotEq,
                b'~' => Tilde,
                b'<' if self.eat(b'<') => Shl,
                b'<' if self.eat(b'=') => Le,
                b'<' => Lt,
                b'>' if self.eat(b'>') => Shr,
                b'>' if self.eat(b'=') => Ge,
                b'>' => Gt,
                b'=' if self.eat(b'=') => EqEq,
                b'=' => Assign,
                b'(' => LParen,
                b')' => RParen,
                b'{' => LBrace,
                b'}' => RBrace,
                b']' => RBracket,
                b':' if self.eat(b':') => DoubleColon,
                b':' => Colon,
                b';' => Semicolon,
                b',' => Comma,
                _ => {
                    return Err(Diagnostic::lexical(
                        self.span(start),
                        format!("unexpected byte 0x{c:02x}"),
                    ));
                }
            };
            return Ok(Token {
                kind,
                span: self.span(start),
            });
        }
    }

    fn span(&self, start: usize) -> Span {
        // new で入力長を検査済み。
        Span {
            source: self.source,
            start: start as u32,
            end: self.pos as u32,
        }
    }

    fn error(&self, start: usize, message: &str) -> Diagnostic {
        Diagnostic::lexical(self.span(start), message)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() != Some(b) {
            return false;
        }
        self.pos += 1;
        true
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t'..=b'\r')) {
            self.pos += 1;
        }
    }

    fn numeral(&mut self, start: usize) -> Result<TokenKind<'src>, Diagnostic> {
        // 先頭が小数点なら、直後にある最初の数字まで進める。
        if self.bytes[start] == b'.' {
            self.pos += 1;
        }
        let exponent = if self.bytes[self.pos - 1] == b'0' && (self.eat(b'x') || self.eat(b'X')) {
            b'p'
        } else {
            b'e'
        };
        // Lua は十進表記でも十六進数字と小数点を貪欲に読み、さらに名前の先頭に
        // なれる 1 バイトを含めてから数値変換する。例えば 1..2 全体がエラーになる。
        while let Some(b) = self.peek() {
            if b.to_ascii_lowercase() == exponent {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
            } else if b.is_ascii_hexdigit() || b == b'.' {
                self.pos += 1;
            } else {
                if b.is_ascii_alphabetic() || b == b'_' {
                    self.pos += 1;
                }
                break;
            }
        }
        match parse(&self.bytes[start..self.pos]) {
            Some(Number::Integer(i)) => Ok(TokenKind::Integer(i)),
            Some(Number::Float(f)) => Ok(TokenKind::Float(f)),
            None => Err(self.error(start, "malformed number")),
        }
    }

    fn equals(&mut self) -> usize {
        let start = self.pos;
        while self.eat(b'=') {}
        self.pos - start
    }

    fn comment(&mut self, start: usize) -> Result<(), Diagnostic> {
        if self.eat(b'[') {
            let level = self.equals();
            if self.eat(b'[') {
                return self.long_bracket(start, level, None);
            }
        }
        // コメントでは長括弧にならなかった [= も行末まで無視する。
        while !matches!(self.peek(), Some(b'\r' | b'\n') | None) {
            self.pos += 1;
        }
        Ok(())
    }

    // CRLF と LFCR はそれぞれ 1 改行と数える。
    fn newline(&mut self) -> bool {
        if self.eat(b'\r') {
            self.eat(b'\n');
        } else if self.eat(b'\n') {
            self.eat(b'\r');
        } else {
            return false;
        }
        true
    }

    fn long_bracket(
        &mut self,
        start: usize,
        level: usize,
        mut value: Option<&mut Vec<u8>>,
    ) -> Result<(), Diagnostic> {
        self.newline();
        let mut run = self.pos;
        while self.pos < self.bytes.len() {
            let at = self.pos;
            if self.eat(b']') {
                // 深さが違うときは次の ] を残す。そこから閉じ括弧が始まることがある。
                if self.equals() == level && self.eat(b']') {
                    if let Some(out) = value {
                        self.append_run(out, run, at, 0)?;
                    }
                    return Ok(());
                }
            } else if self.newline() {
                if let Some(out) = &mut value {
                    self.append_run(out, run, at, 1)?;
                    out.push(b'\n');
                }
                run = self.pos;
            } else {
                self.pos += 1;
            }
        }
        let message = if value.is_some() {
            "unfinished long string"
        } else {
            "unfinished long comment"
        };
        Err(self.error(start, message))
    }

    // 大きなリテラルの確保に失敗した場合も位置を付けて報告する。
    // 後続する改行やエスケープの復号先もここで確保する。
    fn append_run(
        &self,
        out: &mut Vec<u8>,
        from: usize,
        to: usize,
        extra: usize,
    ) -> Result<(), Diagnostic> {
        out.try_reserve(to - from + extra)
            .map_err(|_| Diagnostic::limit(self.span(from), "string capacity exceeded"))?;
        out.extend_from_slice(&self.bytes[from..to]);
        Ok(())
    }

    fn quoted(&mut self, start: usize, quote: u8) -> Result<Vec<u8>, Diagnostic> {
        let mut value = Vec::new();
        let mut run = self.pos;
        while let Some(b) = self.bump() {
            match b {
                b'\r' | b'\n' => break,
                b'\\' => {
                    // Lua の拡張 UTF-8 エスケープは最大 6 バイト。
                    self.append_run(&mut value, run, self.pos - 1, 6)?;
                    self.escape(&mut value)?;
                    run = self.pos;
                }
                _ if b == quote => {
                    self.append_run(&mut value, run, self.pos - 1, 0)?;
                    return Ok(value);
                }
                _ => {}
            }
        }
        Err(self.error(start, "unfinished string"))
    }

    fn escape(&mut self, out: &mut Vec<u8>) -> Result<(), Diagnostic> {
        let start = self.pos - 1;
        if self.newline() {
            out.push(b'\n');
            return Ok(());
        }
        let Some(b) = self.bump() else {
            return Err(self.error(start, "unfinished string"));
        };
        let byte = match b {
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 11,
            b'\\' | b'\'' | b'"' => b,
            b'z' => {
                self.skip_space();
                return Ok(());
            }
            b'x' => (self.hex_digit(start)? << 4) | self.hex_digit(start)?,
            b'u' => {
                if !self.eat(b'{') {
                    return Err(self.error(start, "missing '{' in UTF-8 escape"));
                }
                let mut n = u32::from(self.hex_digit(start)?);
                while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                    let digit = self.hex_digit(start)?;
                    if n > 0x07ff_ffff {
                        return Err(self.error(start, "UTF-8 value too large"));
                    }
                    n = (n << 4) | u32::from(digit);
                }
                if !self.eat(b'}') {
                    return Err(self.error(start, "missing '}' in UTF-8 escape"));
                }
                push_utf8(out, n);
                return Ok(());
            }
            b'0'..=b'9' => {
                let mut n = u16::from(b - b'0');
                for _ in 0..2 {
                    let Some(digit @ b'0'..=b'9') = self.peek() else {
                        break;
                    };
                    self.pos += 1;
                    n = n * 10 + u16::from(digit - b'0');
                }
                u8::try_from(n).map_err(|_| self.error(start, "decimal escape too large"))?
            }
            _ => return Err(self.error(start, "invalid escape sequence")),
        };
        out.push(byte);
        Ok(())
    }

    fn hex_digit(&mut self, start: usize) -> Result<u8, Diagnostic> {
        self.bump()
            .and_then(|b| char::from(b).to_digit(16))
            .map(|d| d as u8)
            .ok_or_else(|| self.error(start, "hexadecimal digit expected"))
    }
}

// Lua の \u はサロゲートや 5～6 バイトの符号化も許すため、Rust の char を経由しない。
fn push_utf8(out: &mut Vec<u8>, n: u32) {
    let tails = match n {
        0..=0x7f => return out.push(n as u8),
        0x80..=0x7ff => 1,
        0x800..=0xffff => 2,
        0x10000..=0x1f_ffff => 3,
        0x20_0000..=0x3ff_ffff => 4,
        _ => 5,
    };
    out.push((0xff << (7 - tails)) | (n >> (6 * tails)) as u8);
    for i in (0..tails).rev() {
        out.push(0x80 | ((n >> (6 * i)) & 0x3f) as u8);
    }
}

fn word(bytes: &[u8]) -> TokenKind<'_> {
    use TokenKind::*;
    match bytes {
        b"and" => And,
        b"break" => Break,
        b"do" => Do,
        b"else" => Else,
        b"elseif" => ElseIf,
        b"end" => End,
        b"false" => False,
        b"for" => For,
        b"function" => Function,
        b"global" => Global,
        b"goto" => Goto,
        b"if" => If,
        b"in" => In,
        b"local" => Local,
        b"nil" => Nil,
        b"not" => Not,
        b"or" => Or,
        b"repeat" => Repeat,
        b"return" => Return,
        b"then" => Then,
        b"true" => True,
        b"until" => Until,
        b"while" => While,
        _ => Name(bytes),
    }
}
