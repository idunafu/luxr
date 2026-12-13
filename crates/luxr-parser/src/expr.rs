use super::{Parser, Result, TokenKind as T};
use luxr_ast::*;

const UNARY_PRIORITY: u8 = 11;

fn unary(token: &T<'_>) -> Option<UnaryOp> {
    Some(match token {
        T::Minus => UnaryOp::Neg,
        T::Tilde => UnaryOp::BitNot,
        T::Hash => UnaryOp::Len,
        T::Not => UnaryOp::Not,
        _ => return None,
    })
}

// (演算子, 左結合力, 右結合力)。右辺では右結合力を超える演算子を読む。
// 同じ優先度の演算子も右辺に入るよう、.. と ^ だけ右結合力を一つ下げる。
fn binary(token: &T<'_>) -> Option<(BinaryOp, u8, u8)> {
    use BinaryOp::*;
    Some(match token {
        T::Or => (Or, 1, 1),
        T::And => (And, 2, 2),
        T::EqEq => (Eq, 3, 3),
        T::NotEq => (Ne, 3, 3),
        T::Lt => (Lt, 3, 3),
        T::Le => (Le, 3, 3),
        T::Gt => (Gt, 3, 3),
        T::Ge => (Ge, 3, 3),
        T::Pipe => (BitOr, 4, 4),
        T::Tilde => (BitXor, 5, 5),
        T::Amp => (BitAnd, 6, 6),
        T::Shl => (Shl, 7, 7),
        T::Shr => (Shr, 7, 7),
        T::Concat => (Concat, 8, 7),
        T::Plus => (Add, 9, 9),
        T::Minus => (Sub, 9, 9),
        T::Star => (Mul, 10, 10),
        T::Slash => (Div, 10, 10),
        T::FloorDiv => (FloorDiv, 10, 10),
        T::Percent => (Mod, 10, 10),
        T::Caret => (Pow, 12, 11),
        _ => return None,
    })
}

impl Parser<'_> {
    pub(super) fn expression_list(&mut self) -> Result<Vec<ExprId>> {
        let mut expressions = vec![self.expression()?];
        while self.eat(T::Comma)? {
            expressions.push(self.expression()?);
        }
        Ok(expressions)
    }

    pub(super) fn expression(&mut self) -> Result<ExprId> {
        self.subexpression(0)
    }

    fn subexpression(&mut self, limit: u8) -> Result<ExprId> {
        self.nest(|p| {
            let start = p.span();
            let mut left = if let Some(op) = unary(p.kind()) {
                p.bump()?;
                let operand = p.subexpression(UNARY_PRIORITY)?;
                p.add_expr(start, ExprKind::Unary { op, operand })?
            } else {
                p.simple_expression()?
            };
            while let Some((op, left_bp, right_bp)) = binary(p.kind()) {
                if left_bp <= limit {
                    break;
                }
                p.bump()?;
                let right = p.subexpression(right_bp)?;
                left = p.add_expr(start, ExprKind::Binary { op, left, right })?;
            }
            Ok(left)
        })
    }

    fn simple_expression(&mut self) -> Result<ExprId> {
        match self.kind() {
            T::Name(_) | T::LParen => self.prefix_expression(),
            T::LBrace => self.table(),
            T::Function => {
                let start = self.bump()?.span;
                let function = self.function_body(start)?;
                self.add_expr(start, ExprKind::Function(function))
            }
            _ => self.literal(),
        }
    }

    fn literal(&mut self) -> Result<ExprId> {
        let kind = match &mut self.current.kind {
            T::String(bytes) => ExprKind::String(std::mem::take(bytes)),
            T::Nil => ExprKind::Nil,
            T::True => ExprKind::Boolean(true),
            T::False => ExprKind::Boolean(false),
            T::Integer(value) => ExprKind::Integer(*value),
            T::Float(value) => ExprKind::Float(*value),
            T::Dots if !self.allow_vararg => {
                return Err(self.error("cannot use '...' outside a vararg function"));
            }
            T::Dots => ExprKind::Vararg,
            _ => return Err(self.error("expected expression")),
        };
        let start = self.bump()?.span;
        self.add_expr(start, kind)
    }

    // 文頭でも同じ接尾辞列を読み、最後のノードで代入先と呼び出しを区別する。
    pub(super) fn prefix_expression(&mut self) -> Result<ExprId> {
        let start = self.span();
        let base = if self.eat(T::LParen)? {
            let expr = self.expression()?;
            self.expect(T::RParen)?;
            ExprKind::Paren(expr)
        } else {
            ExprKind::Name(self.name()?)
        };
        let mut expr = self.add_expr(start, base)?;
        loop {
            let suffix = match self.kind() {
                T::Dot => {
                    self.bump()?;
                    ExprKind::Field {
                        table: expr,
                        name: self.name()?,
                    }
                }
                T::LBracket => ExprKind::Index {
                    table: expr,
                    key: self.bracketed_key()?,
                },
                T::Colon | T::LParen | T::LBrace | T::String(_) => {
                    let method = if self.eat(T::Colon)? {
                        Some(self.name()?)
                    } else {
                        None
                    };
                    ExprKind::Call(Call {
                        callee: expr,
                        method,
                        args: self.arguments()?,
                    })
                }
                _ => break,
            };
            expr = self.add_expr(start, suffix)?;
        }
        Ok(expr)
    }

    fn arguments(&mut self) -> Result<Vec<ExprId>> {
        match self.kind() {
            T::LParen => {
                self.bump()?;
                if self.eat(T::RParen)? {
                    return Ok(Vec::new());
                }
                let args = self.expression_list()?;
                self.expect(T::RParen)?;
                Ok(args)
            }
            T::LBrace => Ok(vec![self.table()?]),
            T::String(_) => Ok(vec![self.literal()?]),
            _ => Err(self.error("expected function arguments")),
        }
    }

    fn bracketed_key(&mut self) -> Result<ExprId> {
        self.expect(T::LBracket)?;
        let key = self.expression()?;
        self.expect(T::RBracket)?;
        Ok(key)
    }

    fn table(&mut self) -> Result<ExprId> {
        let start = self.bump()?.span;
        let mut fields = Vec::new();
        while !matches!(self.kind(), T::RBrace) {
            let field = if matches!(self.kind(), T::LBracket) {
                let key = self.bracketed_key()?;
                self.expect(T::Assign)?;
                Field::Keyed(key, self.expression()?)
            } else if matches!(self.kind(), T::Name(_)) && matches!(self.peek()?, T::Assign) {
                let name = self.name()?;
                self.expect(T::Assign)?;
                Field::Named(name, self.expression()?)
            } else {
                Field::List(self.expression()?)
            };
            fields.push(field);
            if !self.eat(T::Comma)? && !self.eat(T::Semicolon)? {
                break;
            }
        }
        self.expect(T::RBrace)?;
        self.add_expr(start, ExprKind::Table(fields))
    }
}
