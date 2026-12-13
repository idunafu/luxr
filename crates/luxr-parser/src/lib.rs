//! Lua 5.5 のテキストチャンクを逐次読み取る。

#![forbid(unsafe_code)]

mod diagnostic;
mod lexer;

pub use diagnostic::{Diagnostic, ErrorKind};
pub use lexer::{Lexer, Token, TokenKind};
pub use luxr_ast::Span;
