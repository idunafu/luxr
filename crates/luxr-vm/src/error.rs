use crate::ops::Ops;
use luxr_bytecode::{Pc, SourceSpan};
use luxr_gc::{Collector, GcRef, HandleError, Trace};
use luxr_runtime::{LuaString, NumberError, RuntimeError, Value};
use std::fmt;

pub type VmResult<T> = Result<T, VmError>;

/// Rust 側の診断と Lua に渡すエラーオブジェクトを分けて保持する。
#[derive(Debug, Clone)]
pub struct VmError {
    message: Vec<u8>,
    value: Option<Value>,
    memory: bool,
    pub pc: Option<Pc>,
    pub span: Option<SourceSpan>,
}

impl VmError {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into().into_bytes(),
            value: None,
            memory: false,
            pc: None,
            span: None,
        }
    }

    pub(crate) fn limit(resource: &'static str) -> Self {
        Self::message(format!("{resource} limit exceeded"))
    }

    pub(crate) fn raised(value: Value) -> Self {
        Self {
            value: Some(value),
            ..Self::message(format!("Lua error ({value:?})"))
        }
    }

    pub fn value(&self) -> Option<Value> {
        self.value
    }

    pub fn is_memory_error(&self) -> bool {
        self.memory
    }

    pub(crate) fn global(name: &[u8]) -> Self {
        Self {
            message: [b"global '".as_slice(), name, b"' already defined"].concat(),
            ..Self::message("")
        }
    }

    /// ハンドラ入口では nil も元のまま渡す。捕捉・伝播時にエラー値を確定する。
    pub(crate) fn object<C: Collector>(
        &mut self,
        ops: &mut Ops<C>,
        caught: bool,
    ) -> VmResult<Value> {
        if self.value == Some(Value::Nil) && caught {
            self.message = b"<no error object>".to_vec();
            self.value = None;
        }
        if let Some(value) = self.value {
            if let Value::String(h) = value {
                self.message = ops.scope.read::<LuaString>(h)?.bytes().to_vec();
            }
            return Ok(value);
        }
        // 文字列の確保に失敗しても pcall と __close を通せるようにする。
        let mut h = ops.oom;
        if !self.memory {
            let bytes = &self.message[..self.message.len().min(ops.byte_limit)];
            match ops.scope.alloc(LuaString::new(bytes)) {
                Ok(root) => h = root.handle(),
                Err(HandleError::AllocationFailed) => {
                    self.memory = true;
                    self.message = b"not enough memory".to_vec();
                }
                Err(e) => return Err(e.into()),
            }
        }
        let value = Value::String(h);
        self.value = Some(value);
        Ok(value)
    }
}

impl Trace for VmError {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        if let Some(v) = self.value {
            v.trace(visit);
        }
    }

    fn external_bytes(&self) -> usize {
        self.message.capacity()
    }
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.message))
    }
}

impl std::error::Error for VmError {}

impl From<HandleError> for VmError {
    fn from(error: HandleError) -> Self {
        Self {
            memory: error == HandleError::AllocationFailed,
            ..Self::message(error.to_string())
        }
    }
}

impl From<RuntimeError> for VmError {
    fn from(error: RuntimeError) -> Self {
        if let RuntimeError::Gc(e) = error {
            return e.into();
        }
        Self {
            memory: error == RuntimeError::AllocationFailed,
            ..Self::message(error.to_string())
        }
    }
}

impl From<NumberError> for VmError {
    fn from(error: NumberError) -> Self {
        Self::message(error.to_string())
    }
}
