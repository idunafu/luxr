use crate::{RuntimeError, Table, numeric_cmp};
use luxr_gc::{Collector, GcRef, Scope, Trace};
use std::cmp::Ordering;
use std::rc::Rc;

/// Lua の型。整数と浮動小数点数は同じメタテーブルを使う。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ValueType {
    Nil,
    Boolean,
    Number,
    String,
    Table,
    Function,
    Thread,
    Userdata,
}

impl ValueType {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::String => "string",
            Self::Table => "table",
            Self::Function => "function",
            Self::Thread => "thread",
            Self::Userdata => "userdata",
        }
    }
}

/// コピーは参照先を保護しない。Rust の PartialEq はタグと格納値を比較する。
/// Lua の等値判定には、ヒープを使って文字列の内容も比較する raw_equal を使う。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(GcRef),
    Table(GcRef),
    Function(GcRef),
    Thread(GcRef),
    Userdata(GcRef),
    /// VM が捕捉変数用のスロットにだけ格納する。
    Cell(GcRef),
}

const _: () = assert!(size_of::<Value>() == 16);

impl Value {
    pub const fn handle(self) -> Option<GcRef> {
        match self {
            Self::String(h)
            | Self::Table(h)
            | Self::Function(h)
            | Self::Thread(h)
            | Self::Userdata(h)
            | Self::Cell(h) => Some(h),
            _ => None,
        }
    }

    pub const fn kind(self) -> Result<ValueType, RuntimeError> {
        Ok(match self {
            Self::Nil => ValueType::Nil,
            Self::Boolean(_) => ValueType::Boolean,
            Self::Integer(_) | Self::Float(_) => ValueType::Number,
            Self::String(_) => ValueType::String,
            Self::Table(_) => ValueType::Table,
            Self::Function(_) => ValueType::Function,
            Self::Thread(_) => ValueType::Thread,
            Self::Userdata(_) => ValueType::Userdata,
            Self::Cell(_) => return Err(RuntimeError::InternalCell),
        })
    }

    pub const fn truthy(self) -> bool {
        !matches!(self, Self::Nil | Self::Boolean(false))
    }

    /// Lua に渡せる値かを調べる。関数・スレッド等の本体型は所有する VM が照合する。
    pub fn validate<C: Collector>(self, scope: &Scope<'_, C>) -> Result<(), RuntimeError> {
        match self {
            Self::String(h) => {
                scope.read::<LuaString>(h)?;
            }
            Self::Table(h) => {
                scope.read::<Table>(h)?;
            }
            Self::Thread(h) | Self::Function(h) | Self::Userdata(h) => scope.validate(h)?,
            Self::Cell(_) => return Err(RuntimeError::InternalCell),
            _ => {}
        }
        Ok(())
    }

    pub fn raw_equal<C: Collector>(
        self,
        other: Self,
        scope: &Scope<'_, C>,
    ) -> Result<bool, RuntimeError> {
        self.validate(scope)?;
        other.validate(scope)?;
        Ok(match (self, other) {
            (Self::String(a), Self::String(b)) => {
                scope.read::<LuaString>(a)? == scope.read::<LuaString>(b)?
            }
            (Self::Integer(_) | Self::Float(_), _) => {
                numeric_cmp(self, other) == Some(Ordering::Equal)
            }
            _ => self == other,
        })
    }
}

impl Trace for Value {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        if let Some(h) = self.handle() {
            visit(h);
        }
    }
}

/// 文字列のキーと本体で不変バイト列を共有する。UTF-8 への変換は行わない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuaString(Rc<[u8]>);

impl LuaString {
    pub fn new(bytes: impl AsRef<[u8]>) -> Self {
        Self(Rc::from(bytes.as_ref()))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn shared(&self) -> Rc<[u8]> {
        Rc::clone(&self.0)
    }
}

impl Trace for LuaString {
    fn trace(&self, _: &mut dyn FnMut(GcRef)) {}

    fn is_immutable(&self) -> bool {
        true
    }

    fn external_bytes(&self) -> usize {
        self.0.len()
    }
}

/// 関数を抜けた後も、捕捉した複数のクロージャが同じ変数を読み書きする。
#[derive(Debug)]
pub struct SharedCell(Value);

impl SharedCell {
    pub fn alloc<C: Collector>(
        scope: &mut Scope<'_, C>,
        value: Value,
    ) -> Result<GcRef, RuntimeError> {
        value.validate(scope)?;
        Ok(scope.alloc(Self(value))?.handle())
    }

    pub fn get(&self) -> Value {
        self.0
    }

    pub fn set<C: Collector>(
        scope: &mut Scope<'_, C>,
        cell: GcRef,
        value: Value,
    ) -> Result<(), RuntimeError> {
        value.validate(scope)?;
        scope.scope(|inner| {
            let root = inner.protect::<Self>(cell)?;
            inner.replace(root, Self(value))?;
            Ok(())
        })
    }
}

impl Trace for SharedCell {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.0.trace(visit);
    }
}
