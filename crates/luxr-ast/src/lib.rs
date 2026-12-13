//! Lua の構文木。すべての ID はその ID を発行したコンパイル単位でのみ有効。
//! 参照は添字なので、深い式でも木の破棄や複製は Rust の再帰を必要としない。

#![forbid(unsafe_code)]

use std::{collections::HashMap, fmt};

/// ソース中のバイト範囲 [start, end)。行番号や UTF-8 への変換は表示側で行う。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub source: u32,
    pub start: u32,
    pub end: u32,
}

macro_rules! ids {
    ($($id:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $id(u32);

        impl $id {
            pub const fn index(self) -> usize { self.0 as usize }
        }
    )*};
}

ids!(Symbol, ExprId, StmtId, BlockId, FunctionId);

/// 同じ綴りの出現箇所は symbol だけを共有する。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    pub symbol: Symbol,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    BitNot,
    Len,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    Concat,
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(Vec<u8>),
    Vararg,
    Name(Name),
    /// 括弧は多値の調整と末尾呼び出しの判定に必要。
    Paren(ExprId),
    Unary {
        op: UnaryOp,
        operand: ExprId,
    },
    Binary {
        op: BinaryOp,
        left: ExprId,
        right: ExprId,
    },
    Function(FunctionId),
    Table(Vec<Field>),
    Index {
        table: ExprId,
        key: ExprId,
    },
    Field {
        table: ExprId,
        name: Name,
    },
    Call(Call),
}

impl ExprKind {
    pub fn is_assignable(&self) -> bool {
        matches!(
            self,
            Self::Name(_) | Self::Index { .. } | Self::Field { .. }
        )
    }

    /// 式列の末尾で複数個の値を渡せる式。
    pub fn is_multivalue(&self) -> bool {
        matches!(self, Self::Call(_) | Self::Vararg)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// method があればレシーバを一度評価し、暗黙の第 1 引数にも使う。
    pub callee: ExprId,
    pub method: Option<Name>,
    pub args: Vec<ExprId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    List(ExprId),
    Named(Name, ExprId),
    Keyed(ExprId, ExprId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    Empty,
    Assign {
        targets: Vec<ExprId>,
        values: Vec<ExprId>,
    },
    Call(ExprId),
    Label(Name),
    Break,
    Goto(Name),
    Do(BlockId),
    While {
        condition: ExprId,
        body: BlockId,
    },
    Repeat {
        body: BlockId,
        condition: ExprId,
    },
    If {
        branches: Vec<(ExprId, BlockId)>,
        otherwise: Option<BlockId>,
    },
    NumericFor {
        name: Name,
        initial: ExprId,
        limit: ExprId,
        step: Option<ExprId>,
        body: BlockId,
    },
    GenericFor {
        names: Vec<Name>,
        values: Vec<ExprId>,
        body: BlockId,
    },
    Function {
        /// 通常の function 文は既存の変数やフィールドへの代入。
        scope: Option<DeclScope>,
        name: FunctionName,
        function: FunctionId,
    },
    Declare {
        scope: DeclScope,
        prefix: Option<Attribute>,
        names: Vec<Binding>,
        /// 空なら初期化なし。global 宣言で nil を代入する場合と区別する。
        values: Vec<ExprId>,
    },
    GlobalAll {
        attribute: Option<Attribute>,
    },
    Return(Vec<ExprId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclScope {
    Local,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeKind {
    Const,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub kind: AttributeKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub name: Name,
    pub suffix: Option<Attribute>,
}

impl Binding {
    pub fn attribute(self, prefix: Option<Attribute>) -> Option<Attribute> {
        self.suffix.or(prefix)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionName {
    pub root: Name,
    pub fields: Vec<Name>,
    pub method: Option<Name>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vararg {
    pub dots: Span,
    pub name: Option<Name>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub span: Span,
    /// 明示的な引数。メソッドの暗黙の self は名前解決時に加える。
    pub params: Vec<Name>,
    pub vararg: Option<Vararg>,
    pub body: BlockId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub span: Span,
    pub statements: Vec<StmtId>,
}

/// 文字列リテラルと識別子の綴りを所有する。元のソースを解放しても参照できる。
#[derive(Clone, Debug, PartialEq)]
pub struct Ast {
    nodes: Nodes,
    root: BlockId,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Nodes {
    names: Vec<Vec<u8>>,
    expressions: Vec<Expr>,
    statements: Vec<Stmt>,
    blocks: Vec<Block>,
    functions: Vec<Function>,
}

impl Ast {
    pub fn root(&self) -> &Block {
        self.block(self.root)
    }
    pub fn root_id(&self) -> BlockId {
        self.root
    }
    pub fn name(&self, symbol: Symbol) -> &[u8] {
        &self.nodes.names[symbol.index()]
    }
    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.nodes.expressions[id.index()]
    }
    pub fn stmt(&self, id: StmtId) -> &Stmt {
        &self.nodes.statements[id.index()]
    }
    pub fn block(&self, id: BlockId) -> &Block {
        &self.nodes.blocks[id.index()]
    }
    pub fn function(&self, id: FunctionId) -> &Function {
        &self.nodes.functions[id.index()]
    }
    pub fn expressions(&self) -> &[Expr] {
        &self.nodes.expressions
    }
    pub fn statements(&self) -> &[Stmt] {
        &self.nodes.statements
    }
    pub fn blocks(&self) -> &[Block] {
        &self.nodes.blocks
    }
    pub fn functions(&self) -> &[Function] {
        &self.nodes.functions
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacityError;

impl fmt::Display for CapacityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AST capacity exceeded")
    }
}

impl std::error::Error for CapacityError {}

/// パーサが使う構築用アリーナ。完成した木には検索用のハッシュ表を残さない。
#[derive(Default)]
pub struct Builder {
    nodes: Nodes,
    symbols: HashMap<Vec<u8>, Symbol>,
}

fn push<T>(items: &mut Vec<T>, item: T) -> Result<u32, CapacityError> {
    let index = u32::try_from(items.len()).map_err(|_| CapacityError)?;
    items.try_reserve(1).map_err(|_| CapacityError)?;
    items.push(item);
    Ok(index)
}

impl Builder {
    pub fn intern(&mut self, bytes: &[u8]) -> Result<Symbol, CapacityError> {
        if let Some(&symbol) = self.symbols.get(bytes) {
            return Ok(symbol);
        }
        self.symbols.try_reserve(1).map_err(|_| CapacityError)?;
        // 構築中はハッシュ表のキーが綴りを所有し、完成時に発行順の位置へ移す。
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(bytes.len())
            .map_err(|_| CapacityError)?;
        owned.extend_from_slice(bytes);
        let symbol = Symbol(push(&mut self.nodes.names, Vec::new())?);
        self.symbols.insert(owned, symbol);
        Ok(symbol)
    }

    pub fn push_expr(&mut self, expr: Expr) -> Result<ExprId, CapacityError> {
        push(&mut self.nodes.expressions, expr).map(ExprId)
    }
    pub fn push_stmt(&mut self, stmt: Stmt) -> Result<StmtId, CapacityError> {
        push(&mut self.nodes.statements, stmt).map(StmtId)
    }
    pub fn push_block(&mut self, block: Block) -> Result<BlockId, CapacityError> {
        push(&mut self.nodes.blocks, block).map(BlockId)
    }
    pub fn push_function(&mut self, function: Function) -> Result<FunctionId, CapacityError> {
        push(&mut self.nodes.functions, function).map(FunctionId)
    }
    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.nodes.expressions[id.index()]
    }

    pub fn finish(mut self, root: BlockId) -> Ast {
        for (bytes, symbol) in self.symbols {
            self.nodes.names[symbol.index()] = bytes;
        }
        Ast {
            nodes: self.nodes,
            root,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_share_storage_and_keep_occurrence_spans() {
        let mut builder = Builder::default();
        let mut bytes = vec![b'x'];
        let id = builder.intern(&bytes).unwrap();
        assert_eq!(builder.intern(b"x").unwrap(), id);
        bytes[0] = b'y';
        assert_ne!(builder.intern(&bytes).unwrap(), id);
        let span = Span {
            source: 42,
            start: 0,
            end: 1,
        };
        let root = builder
            .push_block(Block {
                span,
                statements: vec![],
            })
            .unwrap();
        let ast = builder.finish(root);
        assert_eq!(ast.name(id), b"x");
        assert_eq!(ast.root().span, span);
        assert_eq!(size_of::<ExprId>(), 4);
        assert_eq!(size_of::<BlockId>(), 4);
    }
}
