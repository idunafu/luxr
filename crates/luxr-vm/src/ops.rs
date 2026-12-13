//! 組み込み演算を試し、Lua の呼び出しが必要なら実行ループへ引き渡す。

use crate::{VmError, VmResult};
use luxr_bytecode::{BinaryOp, CompareOp, UnaryOp};
use luxr_gc::{Collector, GcRef, Persistent, Scope};
use luxr_runtime::{
    LuaString, NumberError, NumericOp, RuntimeError, Table, Value, ValueType, format_float,
    numeric_binary, numeric_bit_not, numeric_cmp, numeric_neg,
};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

pub(crate) enum Eval {
    Done(Value),
    Call(Value, Vec<Value>, Conversion),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Conversion {
    First,
    Discard,
    /// 先頭の結果を真偽値に変換し、~= の場合だけ反転する。
    Boolean(bool),
}

#[derive(Default)]
pub(crate) struct Metatables {
    types: HashMap<ValueType, Persistent<Table>>,
}

impl Metatables {
    pub(crate) fn set_type<C: Collector>(
        &mut self,
        scope: &mut Scope<'_, C>,
        kind: ValueType,
        mt: Option<GcRef>,
    ) -> VmResult<()> {
        if matches!(kind, ValueType::Table | ValueType::Userdata) {
            return Err(VmError::message(
                "metatable belongs to the individual object",
            ));
        }
        if let Some(h) = mt {
            let table = scope.protect::<Table>(h)?;
            self.types
                .try_reserve(1)
                .map_err(|_| RuntimeError::AllocationFailed)?;
            self.types.insert(kind, scope.persist(table)?);
        } else {
            self.types.remove(&kind);
        }
        Ok(())
    }

    pub(crate) fn method<C: Collector>(
        &self,
        scope: &Scope<'_, C>,
        value: Value,
        name: &[u8],
    ) -> VmResult<Value> {
        let mt = match value {
            Value::Table(h) => scope.read::<Table>(h)?.metatable(),
            _ => self.types.get(&value.kind()?).map(Persistent::handle),
        };
        // メタメソッド名の検索自体は __index を辿らない。
        match mt {
            Some(h) => Ok(scope.read::<Table>(h)?.get_bytes(name)),
            None => Ok(Value::Nil),
        }
    }
}

pub(crate) struct Ops<'a, 's, C: Collector> {
    pub scope: &'a mut Scope<'s, C>,
    pub metas: &'a Metatables,
    pub chain_limit: usize,
    pub value_limit: usize,
    pub byte_limit: usize,
    pub oom: GcRef,
}

fn type_error<T>(action: &str, value: Value) -> VmResult<T> {
    Err(VmError::message(format!(
        "attempt to {action} a {} value",
        value.kind()?.name()
    )))
}

impl<C: Collector> Ops<'_, '_, C> {
    fn method(&self, a: Value, b: Value, name: &[u8]) -> VmResult<Value> {
        let left = self.metas.method(self.scope, a, name)?;
        if left == Value::Nil {
            self.metas.method(self.scope, b, name)
        } else {
            Ok(left)
        }
    }

    pub(crate) fn unary(&mut self, op: UnaryOp, value: Value) -> VmResult<Eval> {
        let (result, name): (_, &[u8]) = match op {
            UnaryOp::Not => return Ok(Eval::Done(Value::Boolean(!value.truthy()))),
            UnaryOp::Len => return self.length(value),
            UnaryOp::Neg => (numeric_neg(value), b"__unm"),
            UnaryOp::BitNot => (numeric_bit_not(value), b"__bnot"),
        };
        // Lua 5.5.1 は単項演算でも第 2 引数に同じ値を渡す。
        self.arithmetic(result, name, value, value, op == UnaryOp::BitNot)
    }

    fn length(&self, value: Value) -> VmResult<Eval> {
        if let Value::String(h) = value {
            let len = self.scope.read::<LuaString>(h)?.bytes().len();
            return Ok(Eval::Done(Value::Integer(len as i64)));
        }
        let method = self.metas.method(self.scope, value, b"__len")?;
        if method != Value::Nil {
            return Ok(Eval::Call(method, vec![value, value], Conversion::First));
        }
        if let Value::Table(h) = value {
            let len = self.scope.read::<Table>(h)?.raw_len();
            return Ok(Eval::Done(Value::Integer(len as i64)));
        }
        type_error("get length of", value)
    }

    pub(crate) fn binary(&mut self, op: BinaryOp, a: Value, b: Value) -> VmResult<Eval> {
        use BinaryOp::*;
        let (numeric, name): (_, &[u8]) = match op {
            Add => (NumericOp::Add, b"__add"),
            Sub => (NumericOp::Sub, b"__sub"),
            Mul => (NumericOp::Mul, b"__mul"),
            Div => (NumericOp::Div, b"__div"),
            FloorDiv => (NumericOp::FloorDiv, b"__idiv"),
            Mod => (NumericOp::Mod, b"__mod"),
            Pow => (NumericOp::Pow, b"__pow"),
            BitAnd => (NumericOp::BitAnd, b"__band"),
            BitOr => (NumericOp::BitOr, b"__bor"),
            BitXor => (NumericOp::BitXor, b"__bxor"),
            Shl => (NumericOp::Shl, b"__shl"),
            Shr => (NumericOp::Shr, b"__shr"),
            Concat => return self.concat(a, b),
        };
        let bitwise = matches!(op, BitAnd | BitOr | BitXor | Shl | Shr);
        self.arithmetic(numeric_binary(numeric, a, b), name, a, b, bitwise)
    }

    fn arithmetic(
        &self,
        result: Result<Value, NumberError>,
        name: &[u8],
        a: Value,
        b: Value,
        bitwise: bool,
    ) -> VmResult<Eval> {
        match result {
            Ok(value) => return Ok(Eval::Done(value)),
            Err(NumberError::NotNumber | NumberError::NotInteger) => {}
            Err(e) => return Err(e.into()),
        }
        let method = self.method(a, b, name)?;
        if method != Value::Nil {
            return Ok(Eval::Call(method, vec![a, b], Conversion::First));
        }
        let action = if bitwise {
            "perform bitwise operation on"
        } else {
            "perform arithmetic on"
        };
        for value in [a, b] {
            if value.kind()? != ValueType::Number {
                return type_error(action, value);
            }
        }
        Err(NumberError::NotInteger.into())
    }

    fn concat_bytes(&self, value: Value) -> VmResult<Option<Cow<'_, [u8]>>> {
        Ok(Some(match value {
            Value::String(h) => Cow::Borrowed(self.scope.read::<LuaString>(h)?.bytes()),
            Value::Integer(i) => Cow::Owned(i.to_string().into_bytes()),
            Value::Float(f) => Cow::Owned(format_float(f).into_bytes()),
            _ => return Ok(None),
        }))
    }

    fn concat(&mut self, a: Value, b: Value) -> VmResult<Eval> {
        let left = self.concat_bytes(a)?;
        if let (Some(x), Some(y)) = (&left, self.concat_bytes(b)?) {
            let size = x
                .len()
                .checked_add(y.len())
                .filter(|&n| n <= self.byte_limit)
                .ok_or_else(|| VmError::limit("string bytes"))?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(size)
                .map_err(|_| RuntimeError::AllocationFailed)?;
            bytes.extend_from_slice(x);
            bytes.extend_from_slice(&y);
            let result = self.scope.alloc(LuaString::new(bytes))?;
            return Ok(Eval::Done(Value::String(result.handle())));
        }
        let method = self.method(a, b, b"__concat")?;
        if method != Value::Nil {
            return Ok(Eval::Call(method, vec![a, b], Conversion::First));
        }
        type_error("concatenate", if left.is_none() { a } else { b })
    }

    pub(crate) fn compare(&mut self, op: CompareOp, a: Value, b: Value) -> VmResult<Eval> {
        use CompareOp::*;
        let (a, b) = match op {
            Eq | Ne => return self.equal(a, b, op == Ne),
            Lt | Le => (a, b),
            Gt | Ge => (b, a),
        };
        let inclusive = matches!(op, Le | Ge);
        let order = match (a, b) {
            (Value::String(x), Value::String(y)) => {
                let x = self.scope.read::<LuaString>(x)?.bytes();
                let y = self.scope.read::<LuaString>(y)?.bytes();
                Some(x.cmp(y))
            }
            (Value::Integer(_) | Value::Float(_), Value::Integer(_) | Value::Float(_)) => {
                numeric_cmp(a, b)
            }
            _ => {
                let name = if inclusive { b"__le" } else { b"__lt" };
                let method = self.method(a, b, name)?;
                if method != Value::Nil {
                    return Ok(Eval::Call(method, vec![a, b], Conversion::Boolean(false)));
                }
                let (x, y) = (a.kind()?.name(), b.kind()?.name());
                return Err(VmError::message(if x == y {
                    format!("attempt to compare two {x} values")
                } else {
                    format!("attempt to compare {x} with {y}")
                }));
            }
        };
        // NaN は順序がなく、< と <= の結果がともに false になる。
        let yes = order == Some(Ordering::Less) || inclusive && order == Some(Ordering::Equal);
        Ok(Eval::Done(Value::Boolean(yes)))
    }

    fn equal(&self, a: Value, b: Value, invert: bool) -> VmResult<Eval> {
        let equal = a.raw_equal(b, self.scope)?;
        if !equal
            && matches!(
                (a, b),
                (Value::Table(_), Value::Table(_)) | (Value::Userdata(_), Value::Userdata(_))
            )
        {
            let method = self.method(a, b, b"__eq")?;
            if method != Value::Nil {
                return Ok(Eval::Call(method, vec![a, b], Conversion::Boolean(invert)));
            }
        }
        Ok(Eval::Done(Value::Boolean(equal != invert)))
    }

    pub(crate) fn get(&mut self, obj: Value, key: Value) -> VmResult<Eval> {
        self.index(obj, key, None)
    }

    pub(crate) fn set(&mut self, obj: Value, key: Value, value: Value) -> VmResult<Eval> {
        self.index(obj, key, Some(value))
    }

    // None は取得、Some(nil) も含む Some は代入。委譲先で毎回キーの有無を調べる。
    fn index(&mut self, mut obj: Value, key: Value, write: Option<Value>) -> VmResult<Eval> {
        let name: &[u8] = if write.is_some() {
            b"__newindex"
        } else {
            b"__index"
        };
        let mut depth = 0;
        loop {
            let current = match obj {
                Value::Table(h) => self.scope.read::<Table>(h)?.get(self.scope, key)?,
                _ => Value::Nil,
            };
            // 末尾の委譲先では既存のキーへの直接アクセスだけができる。
            if current == Value::Nil && depth > 0 && depth >= self.chain_limit {
                return Err(VmError::limit("metamethod chain"));
            }
            let method = if current == Value::Nil {
                self.metas.method(self.scope, obj, name)?
            } else {
                Value::Nil
            };
            if method == Value::Nil {
                let Value::Table(table) = obj else {
                    return type_error("index", obj);
                };
                if let Some(value) = write {
                    Table::set(self.scope, table, key, value)?;
                    return Ok(Eval::Done(Value::Nil));
                }
                return Ok(Eval::Done(current));
            }
            if depth >= self.chain_limit {
                return Err(VmError::limit("metamethod chain"));
            }
            depth += 1;
            // __call を持つテーブルも、関数以外なら次の探索先になる。
            if matches!(method, Value::Function(_)) {
                return Ok(if let Some(value) = write {
                    Eval::Call(method, vec![obj, key, value], Conversion::Discard)
                } else {
                    Eval::Call(method, vec![obj, key], Conversion::First)
                });
            }
            obj = method;
        }
    }

    pub(crate) fn callable(
        &mut self,
        mut callee: Value,
        mut args: Vec<Value>,
    ) -> VmResult<(GcRef, Vec<Value>)> {
        let original = args.len();
        if original > self.value_limit {
            return Err(VmError::limit("arguments"));
        }
        loop {
            let depth = args.len() - original;
            if let Value::Function(h) = callee {
                // 各段で先頭に挿入する代わりに、末尾に集めたレシーバを一度だけ移す。
                if depth > 0 {
                    args[original..].reverse();
                    args.rotate_right(depth);
                }
                return Ok((h, args));
            }
            let method = self.metas.method(self.scope, callee, b"__call")?;
            if method == Value::Nil {
                return type_error("call", callee);
            }
            // Lua 5.5.1 の __call はレシーバを最大 15 個追加する。
            if depth >= self.chain_limit.min(15) {
                return Err(VmError::limit("metamethod chain"));
            }
            if args.len() >= self.value_limit {
                return Err(VmError::limit("arguments"));
            }
            args.try_reserve(1)
                .map_err(|_| RuntimeError::AllocationFailed)?;
            args.push(callee);
            callee = method;
        }
    }
}
