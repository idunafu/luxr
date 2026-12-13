//! 文頭で種類を選択し、代入と呼び出しだけは共通の prefixexp を読んでから判別する。

use super::{Diagnostic, Parser, Result, T};
use luxr_ast::*;

impl Parser<'_> {
    fn at_block_end(&self) -> bool {
        matches!(
            self.kind(),
            T::Eof | T::End | T::Until | T::Else | T::ElseIf
        )
    }

    /// 終端トークンは、このブロックを開始した側で検査し消費する。
    pub(super) fn block(&mut self) -> Result<BlockId> {
        let start = self.span();
        let mut statements = Vec::new();
        while !self.at_block_end() {
            let first = self.span();
            let kind = self.statement()?;
            let last = matches!(kind, StmtKind::Return(_));
            let span = self.through_last(first);
            self.charge(span)?;
            statements.push(
                self.builder
                    .push_stmt(Stmt { kind, span })
                    .map_err(|e| Diagnostic::limit(span, e.to_string()))?,
            );
            if last {
                break;
            }
        }
        let span = self.through_last(start);
        self.charge(span)?;
        self.builder
            .push_block(Block { span, statements })
            .map_err(|e| Diagnostic::limit(span, e.to_string()))
    }

    fn inner_block(&mut self, is_loop: bool) -> Result<BlockId> {
        let outer = self.in_loop;
        self.in_loop |= is_loop;
        let result = self.nest(Self::block);
        self.in_loop = outer;
        result
    }

    fn statement(&mut self) -> Result<StmtKind> {
        use StmtKind as S;
        let scope = match self.kind() {
            T::Local => Some(DeclScope::Local),
            T::Global => Some(DeclScope::Global),
            T::Name(b"global") if self.options.compat_global => {
                matches!(self.peek()?, T::Name(_) | T::Function | T::Lt | T::Star)
                    .then_some(DeclScope::Global)
            }
            _ => None,
        };
        if let Some(scope) = scope {
            self.bump()?;
            return if matches!(self.kind(), T::Function) {
                self.function_statement(Some(scope))
            } else {
                self.declaration(scope)
            };
        }
        match self.kind() {
            T::Semicolon => {
                self.bump()?;
                Ok(S::Empty)
            }
            T::DoubleColon => {
                self.bump()?;
                let name = self.name()?;
                self.expect(T::DoubleColon)?;
                Ok(S::Label(name))
            }
            T::Goto => {
                self.bump()?;
                Ok(S::Goto(self.name()?))
            }
            T::Break => {
                if !self.in_loop {
                    return Err(self.error("break outside loop"));
                }
                self.bump()?;
                Ok(S::Break)
            }
            T::Return => {
                self.bump()?;
                let values = if self.at_block_end() || matches!(self.kind(), T::Semicolon) {
                    Vec::new()
                } else {
                    self.expression_list()?
                };
                self.eat(T::Semicolon)?;
                Ok(S::Return(values))
            }
            T::Do => {
                self.bump()?;
                let body = self.inner_block(false)?;
                self.expect(T::End)?;
                Ok(S::Do(body))
            }
            T::While => {
                self.bump()?;
                let condition = self.expression()?;
                let body = self.loop_body()?;
                Ok(S::While { condition, body })
            }
            T::Repeat => {
                self.bump()?;
                let body = self.inner_block(true)?;
                self.expect(T::Until)?;
                let condition = self.expression()?;
                Ok(S::Repeat { body, condition })
            }
            T::If => self.if_statement(),
            T::For => self.for_statement(),
            T::Function => self.function_statement(None),
            T::Name(_) | T::LParen => self.assign_or_call(),
            _ => Err(self.error("expected statement")),
        }
    }

    fn if_statement(&mut self) -> Result<StmtKind> {
        let mut branches = Vec::new();
        loop {
            self.bump()?; // if または elseif
            let condition = self.expression()?;
            self.expect(T::Then)?;
            branches.push((condition, self.inner_block(false)?));
            if !matches!(self.kind(), T::ElseIf) {
                break;
            }
        }
        let otherwise = if self.eat(T::Else)? {
            Some(self.inner_block(false)?)
        } else {
            None
        };
        self.expect(T::End)?;
        Ok(StmtKind::If {
            branches,
            otherwise,
        })
    }

    fn loop_body(&mut self) -> Result<BlockId> {
        self.expect(T::Do)?;
        let body = self.inner_block(true)?;
        self.expect(T::End)?;
        Ok(body)
    }

    fn for_statement(&mut self) -> Result<StmtKind> {
        self.bump()?;
        let name = self.name()?;
        if self.eat(T::Assign)? {
            let initial = self.expression()?;
            self.expect(T::Comma)?;
            let limit = self.expression()?;
            let step = if self.eat(T::Comma)? {
                Some(self.expression()?)
            } else {
                None
            };
            let body = self.loop_body()?;
            Ok(StmtKind::NumericFor {
                name,
                initial,
                limit,
                step,
                body,
            })
        } else {
            let mut names = vec![name];
            while self.eat(T::Comma)? {
                names.push(self.name()?);
            }
            self.expect(T::In)?;
            let values = self.expression_list()?;
            let body = self.loop_body()?;
            Ok(StmtKind::GenericFor {
                names,
                values,
                body,
            })
        }
    }

    fn assign_or_call(&mut self) -> Result<StmtKind> {
        let first = self.prefix_expression()?;
        if matches!(self.builder.expr(first).kind, ExprKind::Call(_))
            && !matches!(self.kind(), T::Assign | T::Comma)
        {
            return Ok(StmtKind::Call(first));
        }

        let mut targets = Vec::new();
        let mut target = first;
        loop {
            let node = self.builder.expr(target);
            if !node.kind.is_assignable() {
                return Err(Diagnostic::syntax(node.span, "invalid assignment target"));
            }
            targets.push(target);
            if !self.eat(T::Comma)? {
                break;
            }
            target = self.prefix_expression()?;
        }
        self.expect(T::Assign)?;
        Ok(StmtKind::Assign {
            targets,
            values: self.expression_list()?,
        })
    }

    fn attribute(&mut self, scope: DeclScope) -> Result<Option<Attribute>> {
        let start = self.span();
        if !self.eat(T::Lt)? {
            return Ok(None);
        }
        let T::Name(name) = *self.kind() else {
            return Err(self.error("expected attribute name"));
        };
        let at = self.bump()?.span;
        self.expect(T::Gt)?;
        let kind = match name {
            b"const" => AttributeKind::Const,
            b"close" if scope == DeclScope::Local => AttributeKind::Close,
            b"close" => {
                return Err(Diagnostic::syntax(
                    at,
                    "global variables cannot be to-be-closed",
                ));
            }
            _ => return Err(Diagnostic::syntax(at, "unknown attribute")),
        };
        Ok(Some(Attribute {
            kind,
            span: self.through_last(start),
        }))
    }

    fn declaration(&mut self, scope: DeclScope) -> Result<StmtKind> {
        let prefix = self.attribute(scope)?;
        if scope == DeclScope::Global && self.eat(T::Star)? {
            return Ok(StmtKind::GlobalAll { attribute: prefix });
        }
        let mut names = Vec::new();
        let mut has_close = false;
        loop {
            let binding = Binding {
                name: self.name()?,
                suffix: self.attribute(scope)?,
            };
            if binding
                .attribute(prefix)
                .is_some_and(|attr| attr.kind == AttributeKind::Close)
            {
                if has_close {
                    return Err(Diagnostic::syntax(
                        binding.name.span,
                        "multiple to-be-closed variables in local list",
                    ));
                }
                has_close = true;
            }
            names.push(binding);
            if !self.eat(T::Comma)? {
                break;
            }
        }
        let values = if self.eat(T::Assign)? {
            self.expression_list()?
        } else {
            Vec::new()
        };
        Ok(StmtKind::Declare {
            scope,
            prefix,
            names,
            values,
        })
    }

    fn function_statement(&mut self, scope: Option<DeclScope>) -> Result<StmtKind> {
        let start = self.bump()?.span;
        let root = self.name()?;
        let mut fields = Vec::new();
        let mut method = None;
        // local function と global function に指定できる名前は単一の識別子。
        if scope.is_none() {
            while self.eat(T::Dot)? {
                fields.push(self.name()?);
            }
            if self.eat(T::Colon)? {
                method = Some(self.name()?);
            }
        }
        let name = FunctionName {
            root,
            fields,
            method,
        };
        let function = self.function_body(start)?;
        Ok(StmtKind::Function {
            scope,
            name,
            function,
        })
    }

    pub(super) fn function_body(&mut self, start: Span) -> Result<FunctionId> {
        self.expect(T::LParen)?;
        let mut params = Vec::new();
        let mut vararg = None;
        if !matches!(self.kind(), T::RParen) {
            loop {
                if matches!(self.kind(), T::Dots) {
                    let dots = self.bump()?.span;
                    let name = if matches!(self.kind(), T::Name(_)) {
                        Some(self.name()?)
                    } else {
                        None
                    };
                    vararg = Some(Vararg { dots, name });
                    break;
                }
                params.push(self.name()?);
                if !self.eat(T::Comma)? {
                    break;
                }
            }
        }
        self.expect(T::RParen)?;
        // 外側のループと可変長引数は関数境界を越えない。
        let outer = (self.in_loop, self.allow_vararg);
        self.in_loop = false;
        self.allow_vararg = vararg.is_some();
        let body = self.nest(Self::block);
        (self.in_loop, self.allow_vararg) = outer;
        let body = body?;
        self.expect(T::End)?;
        let span = self.through_last(start);
        self.charge(span)?;
        self.builder
            .push_function(Function {
                span,
                params,
                vararg,
                body,
            })
            .map_err(|e| Diagnostic::limit(span, e.to_string()))
    }
}
