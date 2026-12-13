use crate::Span;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Lexical,
    Syntax,
    Limit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: ErrorKind,
    pub span: Span,
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn lexical(span: Span, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Lexical,
            span,
            message: message.into(),
        }
    }

    pub(crate) fn limit(span: Span, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Limit,
            span,
            message: message.into(),
        }
    }

    /// 入力中の行とバイト列番号を 1 から数える。CRLF と LFCR はそれぞれ 1 改行。
    pub fn line_column(&self, bytes: &[u8]) -> Option<(usize, usize)> {
        let mut input = bytes
            .get(..self.span.start as usize)?
            .iter()
            .copied()
            .peekable();
        let (mut line, mut col) = (1, 1);
        while let Some(c) = input.next() {
            if matches!(c, b'\r' | b'\n') {
                if matches!(
                    (c, input.peek()),
                    (b'\r', Some(b'\n')) | (b'\n', Some(b'\r'))
                ) {
                    input.next();
                }
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        Some((line, col))
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "source {} [{}..{}] {}",
            self.span.source, self.span.start, self.span.end, self.message
        )
    }
}

impl std::error::Error for Diagnostic {}
