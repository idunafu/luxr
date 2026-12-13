//! 検証済み関数木をヒープごとにロードし、同じ関数のクロージャ間で共有する。

use crate::{VmError, VmResult};
use luxr_bytecode::{Capture, Constant, Instruction, Proto, SourceSpan, Vararg, VerifiedChunk};
use luxr_gc::{Collector, GcRef, Scope, Trace};
use luxr_host::Native;
use luxr_runtime::{LuaString, SharedCell, Value};

#[derive(Debug)]
pub(crate) enum Function {
    Lua { code: GcRef, upvalues: Vec<GcRef> },
    Native(Native),
}

impl Trace for Function {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        if let Self::Lua { code, upvalues } = self {
            visit(*code);
            upvalues.iter().copied().for_each(visit);
        }
    }

    fn is_immutable(&self) -> bool {
        true
    }

    fn external_bytes(&self) -> usize {
        match self {
            Self::Lua { upvalues, .. } => upvalues.capacity() * size_of::<GcRef>(),
            Self::Native(_) => 0,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Code {
    pub registers: usize,
    pub params: usize,
    pub vararg: Vararg,
    pub instructions: Box<[Instruction]>,
    pub constants: Vec<Value>,
    pub children: Vec<GcRef>,
    pub captures: Box<[Capture]>,
    pub source_map: Box<[Option<SourceSpan>]>,
}

impl Trace for Code {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        for value in &self.constants {
            value.trace(visit);
        }
        self.children.iter().copied().for_each(visit);
    }

    fn is_immutable(&self) -> bool {
        true
    }

    fn external_bytes(&self) -> usize {
        size_of_val(&*self.instructions)
            + self.constants.capacity() * size_of::<Value>()
            + self.children.capacity() * size_of::<GcRef>()
            + size_of_val(&*self.captures)
            + size_of_val(&*self.source_map)
    }
}

pub(crate) fn load<C: Collector>(
    s: &mut Scope<'_, C>,
    chunk: &VerifiedChunk,
    env: Value,
    byte_limit: usize,
) -> VmResult<Value> {
    let root = chunk.root();
    // 検証済みのルートの捕捉元は空または [_ENV]。コードの割り当て前に保護する。
    let upvalues = if root.captures.is_empty() {
        Vec::new()
    } else {
        vec![SharedCell::alloc(s, env)?]
    };
    let code = load_code(s, root, byte_limit)?;
    Ok(Value::Function(
        s.alloc(Function::Lua { code, upvalues })?.handle(),
    ))
}

// 関数木の深さは検証時に制限済み。生成した定数と子関数は s が保護する。
fn load_code<C: Collector>(
    s: &mut Scope<'_, C>,
    proto: &Proto,
    byte_limit: usize,
) -> VmResult<GcRef> {
    let mut constants = Vec::with_capacity(proto.constants.len());
    for constant in &proto.constants {
        constants.push(match constant {
            Constant::Nil => Value::Nil,
            Constant::Boolean(b) => Value::Boolean(*b),
            Constant::Integer(i) => Value::Integer(*i),
            Constant::Float(f) => Value::Float(*f),
            Constant::String(bytes) => {
                if bytes.len() > byte_limit {
                    return Err(VmError::limit("string bytes"));
                }
                Value::String(s.alloc(LuaString::new(bytes))?.handle())
            }
        });
    }
    let mut children = Vec::with_capacity(proto.children.len());
    for child in &proto.children {
        children.push(load_code(s, child, byte_limit)?);
    }
    let code = Code {
        registers: usize::from(proto.registers),
        params: usize::from(proto.params),
        vararg: proto.vararg,
        instructions: proto.code.as_slice().into(),
        constants,
        children,
        captures: proto.captures.as_slice().into(),
        source_map: proto.source_map.as_slice().into(),
    };
    Ok(s.alloc(code)?.handle())
}
