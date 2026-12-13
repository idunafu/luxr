//! メタメソッドを呼び出さないテーブル操作。

use crate::{LuaString, RuntimeError, Value, ValueType, exact_integer};
use luxr_gc::{Collector, GcRef, Scope, Trace};
use std::collections::{HashMap, TryReserveError};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Key {
    Boolean(bool),
    Integer(i64),
    Float(u64),
    Object(ValueType, GcRef),
}

// 文字列の索引を分けることで、GC への問い合わせや一時文字列の生成なしに
// バイト列からメタメソッドや可変長引数の n を引ける。
enum Field<'a> {
    String(&'a LuaString),
    Other(Key),
}

fn normalize(key: Value) -> Value {
    if let Value::Float(f) = key
        && let Some(i) = exact_integer(f)
    {
        return Value::Integer(i);
    }
    key
}

impl<'a> Field<'a> {
    fn new<C: Collector>(scope: &'a Scope<'_, C>, key: Value) -> Result<Self, RuntimeError> {
        Ok(Self::Other(match key {
            Value::Nil => return Err(RuntimeError::NilKey),
            Value::Boolean(b) => Key::Boolean(b),
            Value::Integer(i) => Key::Integer(i),
            Value::Float(f) if f.is_nan() => return Err(RuntimeError::NaNKey),
            Value::Float(f) => Key::Float(f.to_bits()),
            Value::String(h) => return Ok(Self::String(scope.read::<LuaString>(h)?)),
            Value::Table(h) | Value::Function(h) | Value::Thread(h) | Value::Userdata(h) => {
                key.validate(scope)?;
                Key::Object(key.kind()?, h)
            }
            Value::Cell(_) => return Err(RuntimeError::InternalCell),
        }))
    }

    fn position(&self, table: &Table) -> Option<usize> {
        match self {
            Self::String(s) => table.strings.get(s.bytes()),
            Self::Other(k) => table.index.get(k),
        }
        .copied()
    }
}

/// 1 からの連続した整数キーを配列に置き、疎な整数と他のキーをハッシュ部に置く。
/// ハッシュ部の列挙位置は索引の再構築に依存しない。
#[derive(Debug, Default)]
pub struct Table {
    array: Vec<Value>,
    entries: Vec<(Value, Value)>,
    index: HashMap<Key, usize>,
    strings: HashMap<Rc<[u8]>, usize>,
    metatable: Option<GcRef>,
}

fn allocation_failed(_: TryReserveError) -> RuntimeError {
    RuntimeError::AllocationFailed
}

impl Table {
    /// 配列部のスロットとハッシュ部の有効な要素の合計に対する初期実装の上限。
    pub const MAX_ENTRIES: usize = 1 << 20;

    /// seq と rec はそれぞれ配列部とハッシュ部の予約容量。要素は作らない。
    pub fn new(seq: usize, rec: usize) -> Result<Self, RuntimeError> {
        if seq.saturating_add(rec) > Self::MAX_ENTRIES {
            return Err(RuntimeError::TableOverflow);
        }
        let mut table = Self::default();
        table
            .array
            .try_reserve_exact(seq)
            .map_err(allocation_failed)?;
        table
            .entries
            .try_reserve_exact(rec)
            .map_err(allocation_failed)?;
        Ok(table)
    }

    /// 内部の nil も位置を消費する。引数の個数を示す n などは init で追加する。
    pub fn from_list<C: Collector>(
        scope: &Scope<'_, C>,
        values: &[Value],
    ) -> Result<Self, RuntimeError> {
        let mut table = Self::new(values.len(), 0)?;
        for &value in values {
            value.validate(scope)?;
            table.array.push(value);
        }
        Ok(table)
    }

    pub fn metatable(&self) -> Option<GcRef> {
        self.metatable
    }

    /// 配列部の直後のキーは必ず空き。途中に穴がある場合も有効な境界を一つ返す。
    pub fn raw_len(&self) -> usize {
        let mut lo = 0;
        let mut hi = self.array.len() + 1;
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.array[mid - 1] == Value::Nil {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    }

    fn array_index(&self, key: Value) -> Option<usize> {
        match key {
            Value::Integer(i) if i > 0 && i <= self.array.len() as i64 => Some(i as usize - 1),
            _ => None,
        }
    }

    pub fn get<C: Collector>(
        &self,
        scope: &Scope<'_, C>,
        key: Value,
    ) -> Result<Value, RuntimeError> {
        let key = normalize(key);
        if let Some(i) = self.array_index(key) {
            return Ok(self.array[i]);
        }
        let field = match Field::new(scope, key) {
            Ok(field) => field,
            Err(RuntimeError::NilKey | RuntimeError::NaNKey) => return Ok(Value::Nil),
            Err(error) => return Err(error),
        };
        Ok(field
            .position(self)
            .map_or(Value::Nil, |i| self.entries[i].1))
    }

    pub fn get_bytes(&self, key: &[u8]) -> Value {
        self.strings
            .get(key)
            .map_or(Value::Nil, |&i| self.entries[i].1)
    }

    /// nil から列挙を開始する。現在のキーを削除しても次の位置を計算できる。
    /// キーの新規挿入後は、それまでの列挙位置を保証しない。
    pub fn next<C: Collector>(
        &self,
        scope: &Scope<'_, C>,
        key: Value,
    ) -> Result<Option<(Value, Value)>, RuntimeError> {
        // 反復位置には next が返した型のキーを使う。5.5.1 では整数キーに
        // 対する 1.0 などは rawget と違って反復位置として受理されない。
        if matches!(key, Value::Float(n) if exact_integer(n).is_some()) {
            return Err(RuntimeError::InvalidKey);
        }
        let start = if key == Value::Nil {
            Some(0)
        } else {
            self.array_index(key).map(|i| i + 1)
        };
        let hash_start = if let Some(start) = start {
            for (i, &value) in self.array.iter().enumerate().skip(start) {
                if value != Value::Nil {
                    return Ok(Some((Value::Integer(i as i64 + 1), value)));
                }
            }
            0
        } else {
            let field = Field::new(scope, key).map_err(|error| match error {
                RuntimeError::NaNKey => RuntimeError::InvalidKey,
                other => other,
            })?;
            let position = field.position(self).or_else(|| {
                self.entries.iter().position(|&(old, value)| {
                    if value != Value::Nil {
                        return false;
                    }
                    match (&field, old) {
                        // 削除済み文字列のハンドルは未保護。回収済みなら一致しない。
                        (Field::String(s), Value::String(h)) => {
                            scope.read::<LuaString>(h).is_ok_and(|old| old == *s)
                        }
                        _ => old == key,
                    }
                })
            });
            position.ok_or(RuntimeError::InvalidKey)? + 1
        };
        Ok(self.entries[hash_start..]
            .iter()
            .copied()
            .find(|&(_, value)| value != Value::Nil))
    }

    /// 公開前の初期化用。GC に登録したテーブルは set を使って変更する。
    pub fn init<C: Collector>(
        &mut self,
        scope: &Scope<'_, C>,
        key: Value,
        value: Value,
    ) -> Result<(), RuntimeError> {
        let key = normalize(key);
        value.validate(scope)?;
        if let Some(i) = self.array_index(key) {
            self.array[i] = value;
            return Ok(());
        }
        let field = Field::new(scope, key)?;
        if let Some(i) = field.position(self) {
            // 等しい別の文字列で上書きしても元のキーと共有バイト列を保つ。
            self.entries[i].1 = value;
            if value == Value::Nil {
                match field {
                    Field::String(s) => {
                        self.strings.remove(s.bytes());
                    }
                    Field::Other(k) => {
                        self.index.remove(&k);
                    }
                }
            }
            return Ok(());
        }
        if value == Value::Nil {
            return Ok(());
        }
        let live = self.index.len() + self.strings.len();
        if self.array.len() + live >= Self::MAX_ENTRIES {
            return Err(RuntimeError::TableOverflow);
        }
        if key == Value::Integer(self.array.len() as i64 + 1) {
            return self.append(value);
        }
        // 新しいキーの挿入時にだけ、削除済みの位置を再利用してよい。
        let i = if live == self.entries.len() {
            self.entries.try_reserve(1).map_err(allocation_failed)?;
            live
        } else {
            self.entries
                .iter()
                .position(|&(_, v)| v == Value::Nil)
                .unwrap()
        };
        match field {
            Field::String(s) => {
                self.strings.try_reserve(1).map_err(allocation_failed)?;
                self.strings.insert(s.shared(), i);
            }
            Field::Other(k) => {
                self.index.try_reserve(1).map_err(allocation_failed)?;
                self.index.insert(k, i);
            }
        }
        if i == self.entries.len() {
            self.entries.push((key, value));
        } else {
            self.entries[i] = (key, value);
        }
        Ok(())
    }

    // 連続区間が伸びる場合、後続の整数キーもまとめて配列部へ移す。
    fn append(&mut self, value: Value) -> Result<(), RuntimeError> {
        let mut end = self.array.len() + 1;
        while self.index.contains_key(&Key::Integer(end as i64 + 1)) {
            end += 1;
        }
        self.array
            .try_reserve(end - self.array.len())
            .map_err(allocation_failed)?;
        self.array.push(value);
        while self.array.len() < end {
            let key = Key::Integer(self.array.len() as i64 + 1);
            let i = self.index.remove(&key).unwrap();
            self.array.push(std::mem::take(&mut self.entries[i]).1);
        }
        Ok(())
    }

    fn try_clone(&self) -> Result<Self, RuntimeError> {
        let mut new = Self::default();
        new.array
            .try_reserve_exact(self.array.capacity())
            .map_err(allocation_failed)?;
        new.entries
            .try_reserve_exact(self.entries.capacity())
            .map_err(allocation_failed)?;
        new.index
            .try_reserve(self.index.capacity())
            .map_err(allocation_failed)?;
        new.strings
            .try_reserve(self.strings.capacity())
            .map_err(allocation_failed)?;
        new.array.extend_from_slice(&self.array);
        new.entries.extend_from_slice(&self.entries);
        new.index.extend(&self.index);
        new.strings
            .extend(self.strings.iter().map(|(s, &i)| (s.clone(), i)));
        new.metatable = self.metatable;
        Ok(new)
    }

    // change は外部バッファだけを確保し、GC は起動できない。全検査と変更に
    // 成功してから replace でバリアを通し、保護した本体と交換する。
    fn update<C: Collector>(
        scope: &mut Scope<'_, C>,
        table: GcRef,
        change: impl FnOnce(&mut Self, &Scope<'_, C>) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        scope.scope(|scope| {
            let root = scope.protect::<Self>(table)?;
            let mut new = scope.get(root)?.try_clone()?;
            change(&mut new, scope)?;
            scope.replace(root, new)?;
            Ok(())
        })
    }

    pub fn set<C: Collector>(
        scope: &mut Scope<'_, C>,
        table: GcRef,
        key: Value,
        value: Value,
    ) -> Result<(), RuntimeError> {
        Self::update(scope, table, |new, s| new.init(s, key, value))
    }

    /// SETLIST の開始キーは 1 以上。途中の失敗時にも一部だけを書き込まない。
    pub fn set_list<C: Collector>(
        scope: &mut Scope<'_, C>,
        table: GcRef,
        first: i64,
        values: &[Value],
    ) -> Result<(), RuntimeError> {
        if first < 1
            || values.len() > Self::MAX_ENTRIES
            || first.checked_add(values.len() as i64 - 1).is_none()
        {
            return Err(RuntimeError::TableOverflow);
        }
        if values.is_empty() {
            scope.read::<Self>(table)?;
            return Ok(());
        }
        Self::update(scope, table, |new, s| {
            for (offset, &value) in values.iter().enumerate() {
                new.init(s, Value::Integer(first + offset as i64), value)?;
            }
            Ok(())
        })
    }

    pub fn set_metatable<C: Collector>(
        scope: &mut Scope<'_, C>,
        table: GcRef,
        metatable: Option<GcRef>,
    ) -> Result<(), RuntimeError> {
        if let Some(h) = metatable {
            scope.read::<Self>(h)?;
        }
        Self::update(scope, table, |new, _| {
            new.metatable = metatable;
            Ok(())
        })
    }
}

impl Trace for Table {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        if let Some(mt) = self.metatable {
            visit(mt);
        }
        for value in &self.array {
            value.trace(visit);
        }
        for (key, value) in &self.entries {
            if *value != Value::Nil {
                key.trace(visit);
                value.trace(visit);
            }
        }
    }

    /// HashMap は予約できる組数からの推定値。文字列のバイト列は LuaString が計上する。
    fn external_bytes(&self) -> usize {
        self.array.capacity() * size_of::<Value>()
            + self.entries.capacity() * size_of::<(Value, Value)>()
            + self.index.capacity() * size_of::<(Key, usize)>()
            + self.strings.capacity() * size_of::<(Rc<[u8]>, usize)>()
    }
}
