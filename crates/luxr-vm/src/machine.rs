//! Rust の呼び出しスタックに継続を残さない。各ステップの出力を次の入力にする。

use crate::code::{Code, Function};
use crate::dispatch::{Lua, Pending};
use crate::frame::LuaFrame;
use crate::native::{self, Action, Continuation};
use crate::ops::Ops;
use crate::thread::Start;
use crate::{Limits, VmError, VmResult, thread_handle};
use luxr_bytecode::{Pc, SourceSpan};
use luxr_gc::{Collector, GcRef, Trace};
use luxr_runtime::{RuntimeError, Value};

// 通常の再帰上限でエラーを出した後にもハンドラと __close を呼べるようにする。
const RECOVERY_FRAMES: usize = 8;

pub(crate) enum Exit {
    Continue(usize),
    Return(Vec<Value>),
    /// 残すフレーム数。明示終了では境界が 0 で、エラーなしの場合もある。
    Unwind {
        boundary: usize,
        error: Option<VmError>,
    },
}

pub(crate) enum Task {
    Run,
    Call(Value, Vec<Value>),
    Tail(Value, Vec<Value>),
    Invoke(Continuation, Vec<Value>),
    Deliver(Vec<Value>),
    Raise(VmError),
    Close(Exit),
    Switch(GcRef, Start),
    Reply(VmResult<Vec<Value>>),
    Yield(Vec<Value>),
    Done(VmResult<Vec<Value>>),
}

enum Frame {
    Lua(Box<Lua>),
    Host(GcRef, Wait),
    /// ハンドラを呼び出す間は失敗したフレームを残す。
    Handler(usize),
}

enum Wait {
    None,
    Then(Continuation, bool),
    Protected(Option<Value>),
}

#[derive(Default)]
pub(crate) struct Machine {
    stack: Vec<Value>,
    frames: Vec<Frame>,
    /// 明示終了時、すでに存在している保護呼び出しには復帰しない。
    closing: bool,
    floor: usize,
}

fn values(items: &[Value], visit: &mut dyn FnMut(GcRef)) {
    for v in items {
        v.trace(visit);
    }
}

impl Trace for Exit {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        match self {
            Self::Return(items) => values(items, visit),
            Self::Unwind {
                error: Some(error), ..
            } => error.trace(visit),
            _ => {}
        }
    }
    fn external_bytes(&self) -> usize {
        match self {
            Self::Return(items) => items.capacity() * size_of::<Value>(),
            Self::Unwind {
                error: Some(error), ..
            } => error.external_bytes(),
            _ => 0,
        }
    }
}

impl Trace for Task {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        match self {
            Self::Call(f, args) | Self::Tail(f, args) => {
                f.trace(visit);
                values(args, visit);
            }
            Self::Invoke(then, args) => {
                values(&then.saved, visit);
                values(args, visit);
            }
            Self::Deliver(v) | Self::Reply(Ok(v)) | Self::Yield(v) | Self::Done(Ok(v)) => {
                values(v, visit)
            }
            Self::Raise(e) | Self::Reply(Err(e)) | Self::Done(Err(e)) => e.trace(visit),
            Self::Close(reason) => reason.trace(visit),
            Self::Switch(h, start) => {
                visit(*h);
                start.trace(visit);
            }
            Self::Run => {}
        }
    }
}

impl Trace for Machine {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        values(&self.stack, visit);
        for frame in &self.frames {
            match frame {
                Frame::Lua(lua) => lua.trace(visit),
                Frame::Host(f, wait) => {
                    visit(*f);
                    match wait {
                        Wait::Then(then, _) => values(&then.saved, visit),
                        Wait::Protected(Some(handler)) => handler.trace(visit),
                        _ => {}
                    }
                }
                Frame::Handler(_) => {}
            }
        }
    }

    fn external_bytes(&self) -> usize {
        self.stack.capacity() * size_of::<Value>()
            + self.frames.capacity() * size_of::<Frame>()
            + self
                .frames
                .iter()
                .map(|f| match f {
                    Frame::Lua(lua) => size_of::<Lua>() + lua.external_bytes(),
                    Frame::Host(_, Wait::Then(then, _)) => {
                        then.saved.capacity() * size_of::<Value>()
                    }
                    _ => 0,
                })
                .sum::<usize>()
    }
}

impl Machine {
    fn pop(&mut self) {
        if let Some(Frame::Lua(lua)) = self.frames.pop() {
            self.stack.truncate(lua.frame.bottom());
        }
        self.floor = self.floor.min(self.frames.len());
    }

    fn yieldable(&self, main: bool) -> bool {
        if main || self.closing {
            return false;
        }
        let mut depth = self.frames.len();
        while depth > 0 {
            depth -= 1;
            match &self.frames[depth] {
                Frame::Host(_, Wait::Then(_, false)) | Frame::Handler(_) => return false,
                Frame::Lua(lua) => {
                    // pcall が捕捉した時点で、失敗した区間のホスト境界は抜けている。
                    if let Pending::Closing(Exit::Unwind { boundary, .. }) = &lua.pending {
                        depth = *boundary;
                    }
                }
                _ => {}
            }
        }
        true
    }

    pub fn start_closing(&mut self) {
        self.closing = true;
        self.floor = self.frames.len();
    }

    pub fn finish(&mut self, error: Option<VmError>) -> Task {
        self.start_closing();
        Task::Close(Exit::Unwind { boundary: 0, error })
    }

    fn location<C: Collector>(&self, ops: &Ops<C>) -> VmResult<Option<(Pc, Option<SourceSpan>)>> {
        for frame in self.frames.iter().rev() {
            if let Frame::Lua(lua) = frame
                && let Some(pc) = lua.frame.pc.checked_sub(1)
            {
                let code = ops.scope.read::<Code>(lua.frame.code)?;
                return Ok(Some((
                    Pc(pc as u32),
                    code.source_map.get(pc).copied().flatten(),
                )));
            }
        }
        Ok(None)
    }

    fn can_push(&self, max: usize) -> bool {
        self.frames.len() < max
            || (self.frames.len() < max.saturating_add(RECOVERY_FRAMES)
                && self.frames.iter().any(|frame| match frame {
                    Frame::Lua(lua) => matches!(lua.pending, Pending::Closing(_)),
                    Frame::Handler(_) => true,
                    _ => false,
                }))
    }

    pub fn step<C: Collector>(
        &mut self,
        task: Task,
        ops: &mut Ops<C>,
        current: GcRef,
        main: bool,
        limits: Limits,
    ) -> VmResult<Task> {
        let tail = matches!(task, Task::Tail(..));
        match task {
            Task::Run => {
                let Some(Frame::Lua(lua)) = self.frames.last_mut() else {
                    unreachable!("Lua instruction")
                };
                lua.dispatch(&mut self.stack, ops)
            }
            Task::Tail(f, args) | Task::Call(f, args) => {
                // __call が解決するまでは失敗位置を持つ旧フレームを残す。
                let (function, args) = ops.callable(f, args)?;
                let site = if tail {
                    let site = self.location(ops)?;
                    self.pop();
                    site
                } else {
                    if !self.can_push(limits.max_frames) {
                        return Err(VmError::limit("call frames"));
                    }
                    None
                };
                self.frames
                    .try_reserve(1)
                    .map_err(|_| RuntimeError::AllocationFailed)?;
                match *ops.scope.read::<Function>(function)? {
                    Function::Lua { .. } => {
                        let frame = LuaFrame::push(
                            ops.scope,
                            &mut self.stack,
                            function,
                            args,
                            limits.max_stack,
                        )
                        .map_err(|mut e| {
                            if let Some((pc, span)) = site {
                                e.pc = Some(pc);
                                e.span = span;
                            }
                            e
                        })?;
                        self.frames.push(Frame::Lua(Box::new(Lua::new(frame))));
                        Ok(Task::Run)
                    }
                    Function::Native(callback) => {
                        self.frames.push(Frame::Host(function, Wait::None));
                        Ok(Task::Invoke(
                            Continuation {
                                callback,
                                saved: Vec::new(),
                            },
                            args,
                        ))
                    }
                }
            }
            Task::Invoke(then, args) => {
                let yieldable = self.yieldable(main);
                let action = native::invoke(
                    ops.scope,
                    then,
                    args,
                    Value::Thread(current),
                    main,
                    yieldable,
                    limits,
                )?;
                self.action(action, current, main, yieldable)
            }
            Task::Deliver(v) => self.deliver(ops, v, limits),
            Task::Reply(result) => reply(ops, result, limits.max_stack),
            Task::Close(reason) => self.close(ops, reason),
            Task::Raise(e) => self.raise(ops, e, main, limits.max_frames),
            Task::Switch(..) | Task::Yield(_) | Task::Done(_) => unreachable!("scheduler event"),
        }
    }

    fn action(
        &mut self,
        action: Action,
        current: GcRef,
        main: bool,
        yieldable: bool,
    ) -> VmResult<Task> {
        let Some(Frame::Host(_, wait)) = self.frames.last_mut() else {
            unreachable!("host call")
        };
        Ok(match action {
            Action::Return(v) => {
                self.pop();
                Task::Deliver(v)
            }
            Action::Raise(v) => Task::Raise(VmError::raised(v)),
            Action::Yield(v, then) => {
                if !yieldable {
                    return Err(VmError::message(if main {
                        "attempt to yield from outside a coroutine"
                    } else {
                        "attempt to yield across a non-yieldable boundary"
                    }));
                }
                if let Some(then) = then {
                    *wait = Wait::Then(then, true);
                } else {
                    self.pop();
                }
                Task::Yield(v)
            }
            Action::Call {
                function,
                args,
                then,
                yieldable,
            } => {
                *wait = Wait::Then(then, yieldable);
                Task::Call(function, args)
            }
            Action::Protected {
                function,
                args,
                handler,
            } => {
                *wait = Wait::Protected(handler);
                Task::Call(function, args)
            }
            Action::Resume(thread, args) => {
                self.pop();
                Task::Switch(thread_handle(thread)?, Start::Resume(args))
            }
            Action::Close(thread) => {
                let target = thread_handle(thread)?;
                if target == current {
                    if main {
                        return Err(VmError::message("cannot close main thread"));
                    }
                    self.finish(None)
                } else {
                    self.pop();
                    Task::Switch(target, Start::Close)
                }
            }
        })
    }

    fn deliver<C: Collector>(
        &mut self,
        ops: &mut Ops<C>,
        v: Vec<Value>,
        limits: Limits,
    ) -> VmResult<Task> {
        if v.len() > limits.max_stack {
            return Err(VmError::limit("results"));
        }
        match self.frames.last_mut() {
            None => Ok(Task::Done(Ok(v))),
            Some(Frame::Lua(lua)) => lua.deliver(&mut self.stack, v, limits.max_stack),
            Some(Frame::Host(_, wait)) => match std::mem::replace(wait, Wait::None) {
                Wait::Then(then, _) => Ok(Task::Invoke(then, v)),
                Wait::Protected(_) => {
                    self.pop();
                    Ok(Task::Reply(Ok(v)))
                }
                Wait::None => unreachable!("host continuation"),
            },
            Some(Frame::Handler(boundary)) => {
                let boundary = *boundary;
                self.pop();
                let mut e = VmError::raised(v.first().copied().unwrap_or_default());
                e.object(ops, true)?;
                Ok(Task::Close(Exit::Unwind {
                    boundary,
                    error: Some(e),
                }))
            }
        }
    }

    fn raise<C: Collector>(
        &mut self,
        ops: &mut Ops<C>,
        mut e: VmError,
        main: bool,
        max_frames: usize,
    ) -> VmResult<Task> {
        if e.pc.is_none()
            && let Some((pc, span)) = self.location(ops)?
        {
            e.pc = Some(pc);
            e.span = span;
        }

        let boundary = self
            .frames
            .iter()
            .enumerate()
            .skip(self.floor)
            .rev()
            .find_map(|(i, f)| match f {
                Frame::Handler(target) => Some(*target),
                Frame::Host(_, Wait::Protected(_)) => Some(i + 1),
                _ => None,
            })
            .unwrap_or(0);
        if boundary != 0
            && let Frame::Host(_, Wait::Protected(Some(handler))) = self.frames[boundary - 1]
        {
            // ハンドラ内のエラーにも同じハンドラを適用する。再帰はフレーム予算内に限る。
            if self.frames.len().saturating_add(2) > max_frames.saturating_add(RECOVERY_FRAMES)
                && !e.is_memory_error()
            {
                e = VmError::message("error in error handling");
            } else {
                let arg = e.object(ops, false)?;
                if !e.is_memory_error() {
                    self.frames.push(Frame::Handler(boundary));
                    return Ok(Task::Call(handler, vec![arg]));
                }
            }
        }
        e.object(ops, true)?;
        // resume 先で未捕捉のエラーが起きたら、明示終了までスタックを保持する。
        if boundary == 0 && !main && !self.closing {
            return Ok(Task::Done(Err(e)));
        }
        Ok(Task::Close(Exit::Unwind {
            boundary,
            error: Some(e),
        }))
    }

    fn close<C: Collector>(&mut self, ops: &mut Ops<C>, reason: Exit) -> VmResult<Task> {
        if let Exit::Unwind { boundary, .. } = &reason {
            while self.frames.len() > *boundary
                && !matches!(self.frames.last(), Some(Frame::Lua(_)))
            {
                self.pop();
            }
            if self.frames.len() == *boundary {
                let Exit::Unwind { error, .. } = reason else {
                    unreachable!()
                };
                let result = error.map_or_else(|| Ok(Vec::new()), Err);
                if self.frames.is_empty() {
                    return Ok(Task::Done(result));
                }
                self.pop();
                return Ok(Task::Reply(result));
            }
        }
        let Some(Frame::Lua(lua)) = self.frames.last_mut() else {
            unreachable!("closing Lua frame")
        };
        let lower = if let Exit::Continue(i) = reason { i } else { 0 };
        if let Some(&slot) = lua.guards.last()
            && slot >= lower
        {
            lua.guards.pop();
            let object = self.stack[slot];
            let method = ops.metas.method(ops.scope, object, b"__close")?;
            let err = match &reason {
                Exit::Unwind { error: Some(e), .. } => e.value().unwrap_or_default(),
                _ => Value::Nil,
            };
            lua.pending = Pending::Closing(reason);
            return Ok(Task::Call(method, vec![object, err]));
        }
        Ok(match reason {
            Exit::Continue(_) => Task::Run,
            Exit::Return(v) => {
                self.pop();
                Task::Deliver(v)
            }
            Exit::Unwind { .. } => {
                self.pop();
                Task::Close(reason)
            }
        })
    }
}

fn reply<C: Collector>(
    ops: &mut Ops<C>,
    result: VmResult<Vec<Value>>,
    max: usize,
) -> VmResult<Task> {
    let items = match result {
        Ok(mut v) => {
            if v.len() >= max {
                return Err(VmError::limit("results"));
            }
            v.try_reserve(1)
                .map_err(|_| RuntimeError::AllocationFailed)?;
            v.insert(0, Value::Boolean(true));
            v
        }
        Err(mut e) => vec![Value::Boolean(false), e.object(ops, true)?],
    };
    Ok(Task::Deliver(items))
}
