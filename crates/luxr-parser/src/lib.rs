//! Lua 5.5 のテキストチャンクをバイト列から構文木へ変換する。
//!
//! [`parse`] は構文と関数・ループの文脈を検査する。識別子の可視性、読み取り専用
//! 変数への代入、ラベルや goto の解決は、構文木を使う後続の処理に委ねる。
//!
//! ```
//! use luxr_ast::StmtKind;
//! use luxr_parser::parse;
//!
//! let ast = parse(7, b"global log\nreturn log(...)")?;
//! let stmt = ast.stmt(ast.root().statements[1]);
//! let StmtKind::Return(values) = &stmt.kind else { panic!() };
//! assert!(ast.expr(values[0]).kind.is_multivalue());
//! # Ok::<(), luxr_parser::Diagnostic>(())
//! ```

#![forbid(unsafe_code)]

mod diagnostic;
mod expr;
mod lexer;
mod stmt;

pub use diagnostic::{Diagnostic, ErrorKind};
pub use lexer::{Lexer, Token, TokenKind};
pub use luxr_ast::{Ast, Span};

use TokenKind as T;
use luxr_ast::{Builder, Expr, ExprId, ExprKind, Name};

type Result<T> = std::result::Result<T, Diagnostic>;

/// Rust の再帰を制限する。左右の結合方向が異なる演算子や、関数を含むブロックで共有する。
pub const MAX_NESTING: usize = 128;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Lua の LUA_COMPAT_GLOBAL と同様に、宣言以外の位置で global を識別子として扱う。
    pub compat_global: bool,
    /// 同時に解析する部分式と内側ブロックの数。既定は 64、上限は `MAX_NESTING`。
    /// 反復で処理する接尾辞の個数や構文木の深さは含めない。
    /// スタックが小さいスレッドでは明示的に下げる。
    pub max_nesting: usize,
    /// 式・文・ブロック・関数と識別子の出現数の合計。
    pub max_nodes: usize,
    /// 最初のトークンを読む前に検査する。構文木のヒープ使用量の上限とは異なる。
    pub max_source_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            compat_global: false,
            max_nesting: 64,
            max_nodes: 1 << 20,
            max_source_bytes: u32::MAX as usize,
        }
    }
}

/// source は呼び出し側が割り当てるソース ID。global は予約語として扱う。
pub fn parse(source: u32, bytes: &[u8]) -> Result<Ast> {
    parse_with_options(source, bytes, Options::default())
}

pub fn parse_with_options(source: u32, bytes: &[u8], options: Options) -> Result<Ast> {
    let mut lexer = Lexer::new(source, bytes)?;
    if bytes.len() > options.max_source_bytes {
        let start = options.max_source_bytes as u32; // Lexer::new が入力長を検査済み。
        return Err(Diagnostic::limit(
            Span {
                source,
                start,
                end: start + 1,
            },
            "source byte limit exceeded",
        ));
    }
    let current = read(&mut lexer, options.compat_global)?;
    let mut parser = Parser {
        lexer,
        current,
        lookahead: None,
        last_end: 0,
        builder: Builder::default(),
        depth: 0,
        in_loop: false,
        allow_vararg: true,
        options,
    };
    let root = parser.block()?;
    parser.expect(T::Eof)?;
    Ok(parser.builder.finish(root))
}

fn read<'src>(lexer: &mut Lexer<'src>, compat: bool) -> Result<Token<'src>> {
    let mut token = lexer.next_token()?;
    if compat && token.kind == T::Global {
        token.kind = T::Name(b"global");
    }
    Ok(token)
}

struct Parser<'src> {
    lexer: Lexer<'src>,
    current: Token<'src>,
    lookahead: Option<Token<'src>>,
    last_end: u32,
    builder: Builder,
    depth: usize,
    in_loop: bool,
    allow_vararg: bool,
    options: Options,
}

impl<'src> Parser<'src> {
    fn kind(&self) -> &T<'src> {
        &self.current.kind
    }

    fn peek(&mut self) -> Result<&T<'src>> {
        if self.lookahead.is_none() {
            self.lookahead = Some(read(&mut self.lexer, self.options.compat_global)?);
        }
        Ok(&self.lookahead.as_ref().unwrap().kind)
    }

    fn span(&self) -> Span {
        self.current.span
    }

    /// 現在位置の直前の空白とコメントをノードに含めない。
    fn through_last(&self, start: Span) -> Span {
        Span {
            end: self.last_end.max(start.start),
            ..start
        }
    }

    fn bump(&mut self) -> Result<Token<'src>> {
        let next = match self.lookahead.take() {
            Some(next) => next,
            None => read(&mut self.lexer, self.options.compat_global)?,
        };
        self.last_end = self.span().end;
        Ok(std::mem::replace(&mut self.current, next))
    }

    fn eat(&mut self, kind: T<'src>) -> Result<bool> {
        if self.current.kind != kind {
            return Ok(false);
        }
        self.bump()?;
        Ok(true)
    }

    fn expect(&mut self, kind: T<'src>) -> Result<()> {
        if self.current.kind != kind {
            return Err(self.error(format!("expected {}", kind.expected())));
        }
        self.bump()?;
        Ok(())
    }

    fn name(&mut self) -> Result<Name> {
        let T::Name(bytes) = *self.kind() else {
            return Err(self.error("expected name"));
        };
        let span = self.bump()?.span;
        self.charge(span)?;
        let symbol = self
            .builder
            .intern(bytes)
            .map_err(|e| Diagnostic::limit(span, e.to_string()))?;
        Ok(Name { symbol, span })
    }

    fn error(&self, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::syntax(self.span(), msg)
    }

    fn nest<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        if self.depth >= self.options.max_nesting.min(MAX_NESTING) {
            return Err(Diagnostic::limit(
                self.span(),
                "syntax nesting limit exceeded",
            ));
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn charge(&mut self, span: Span) -> Result<()> {
        self.options.max_nodes = self
            .options
            .max_nodes
            .checked_sub(1)
            .ok_or_else(|| Diagnostic::limit(span, "AST node limit exceeded"))?;
        Ok(())
    }

    fn add_expr(&mut self, start: Span, kind: ExprKind) -> Result<ExprId> {
        let span = self.through_last(start);
        self.charge(span)?;
        self.builder
            .push_expr(Expr { kind, span })
            .map_err(|e| Diagnostic::limit(span, e.to_string()))
    }
}
