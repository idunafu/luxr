//! 休止中のフレームはヒープの Thread、実行中と待機中のフレームはスケジューラが所有する。
//! 実行中はステップごとのルートに切り替え、GC 中も Thread の本体を借用しない。

use crate::machine::{Machine, Task};
use crate::ops::{Metatables, Ops};
use crate::{Limits, VmError, VmResult};
use luxr_gc::{Collector, GcRef, Scope, Trace};
use luxr_runtime::Value;
use std::cell::Cell;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Status {
    New,
    Running,
    Waiting,
    Suspended,
    Returned,
    Failed,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Returned(Vec<Value>),
    Yielded(Vec<Value>),
}

pub(crate) enum Start {
    Main(Value, Vec<Value>),
    Resume(Vec<Value>),
    Close,
}

impl Trace for Start {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        let args = match self {
            Self::Main(f, args) => {
                f.trace(visit);
                args
            }
            Self::Resume(args) => args,
            Self::Close => return,
        };
        for v in args {
            v.trace(visit);
        }
    }
}

pub(crate) struct Thread {
    // Running / Waiting / Returned 間の遷移はヒープの参照を変更しない。
    pub status: Cell<Status>,
    entry: Value,
    machine: Machine,
    error: Option<VmError>,
}

impl Trace for Thread {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.entry.trace(visit);
        self.machine.trace(visit);
        if let Some(e) = &self.error {
            e.trace(visit);
        }
    }

    fn external_bytes(&self) -> usize {
        self.machine.external_bytes() + self.error.as_ref().map_or(0, Trace::external_bytes)
    }
}

impl Thread {
    fn empty(status: Status) -> Self {
        Self {
            status: Cell::new(status),
            entry: Value::Nil,
            machine: Machine::default(),
            error: None,
        }
    }

    pub fn main() -> Self {
        Self::empty(Status::Running)
    }

    pub fn new(entry: Value) -> Self {
        Self {
            entry,
            ..Self::empty(Status::New)
        }
    }

    fn swap<C: Collector>(&mut self, scope: &mut Scope<C>, h: GcRef) -> VmResult<()> {
        let root = scope.protect::<Self>(h)?;
        Ok(scope.swap(root, self)?)
    }
}

struct Active {
    handle: GcRef,
    machine: Machine,
    // close の呼び出し元にエラーを一度だけ返す。
    explicit_close: bool,
}

impl Active {
    fn enter<C: Collector>(
        s: &mut Scope<C>,
        handle: GcRef,
        start: Start,
        main: GcRef,
    ) -> VmResult<(Self, Task)> {
        let status = s.read::<Thread>(handle)?.status.get();
        match start {
            Start::Resume(_) if !matches!(status, Status::New | Status::Suspended) => {
                return Err(VmError::message(match status {
                    Status::Failed | Status::Returned => "cannot resume dead coroutine",
                    _ => "cannot resume non-suspended coroutine",
                }));
            }
            Start::Close if handle == main => {
                return Err(VmError::message("cannot close main thread"));
            }
            Start::Close if matches!(status, Status::Running | Status::Waiting) => {
                return Err(VmError::message(
                    "cannot close a running or normal coroutine",
                ));
            }
            _ => {}
        }
        let explicit_close = matches!(start, Start::Close);
        let mut old = Thread::empty(Status::Running);
        if handle != main {
            old.swap(s, handle)?;
        }
        let mut machine = old.machine;
        let task = match start {
            Start::Main(f, args) => Task::Call(f, args),
            Start::Resume(args) if status == Status::New => Task::Call(old.entry, args),
            Start::Resume(args) => Task::Deliver(args),
            Start::Close => machine.finish(old.error),
        };
        Ok((
            Self {
                handle,
                machine,
                explicit_close,
            },
            task,
        ))
    }

    fn leave<C: Collector>(
        &mut self,
        s: &mut Scope<C>,
        main: GcRef,
        result: &VmResult<Outcome>,
    ) -> VmResult<()> {
        if self.handle == main {
            return Ok(());
        }
        let mut thread = match result {
            Ok(Outcome::Yielded(_)) => Thread::empty(Status::Suspended),
            Err(e) if !self.explicit_close => Thread {
                error: Some(e.clone()),
                ..Thread::empty(Status::Failed)
            },
            _ => {
                // 実行開始時にヒープ側は空にしてある。参照の追加なしに終了できる。
                s.read::<Thread>(self.handle)?.status.set(Status::Returned);
                return Ok(());
            }
        };
        thread.machine = std::mem::take(&mut self.machine);
        if let Err(e) = thread.swap(s, self.handle) {
            self.machine = thread.machine;
            return Err(e);
        }
        Ok(())
    }
}

pub(crate) fn run<C: Collector>(
    scope: &mut Scope<C>,
    metas: &Metatables,
    limits: Limits,
    main: GcRef,
    oom: GcRef,
    thread: GcRef,
    start: Start,
) -> VmResult<Outcome> {
    if limits.max_threads == 0 {
        return Err(VmError::limit("threads"));
    }
    let (mut active, mut task) = scope.scope(|s| Active::enter(s, thread, start, main))?;
    let mut waiting: Vec<Active> = Vec::new();
    let mut roots = Vec::new();
    loop {
        // 切り替え時の参照の変更にはバリア付きの swap を使う。途中に割り当てや
        // safepoint はなく、次のステップで転送値を含む全ルートを登録する。
        let outcome = match task {
            Task::Switch(target, start) => {
                let close = matches!(start, Start::Close);
                let next = if waiting.len() + 1 >= limits.max_threads {
                    Err(VmError::limit("threads"))
                } else {
                    scope.scope(|s| Active::enter(s, target, start, main))
                };
                match next {
                    Err(error) => {
                        task = if close {
                            Task::Raise(error)
                        } else {
                            Task::Reply(Err(error))
                        };
                    }
                    Ok((child, first)) => {
                        scope
                            .read::<Thread>(active.handle)?
                            .status
                            .set(Status::Waiting);
                        waiting.push(active);
                        active = child;
                        task = first;
                    }
                }
                continue;
            }
            Task::Yield(values) => Ok(Outcome::Yielded(values)),
            Task::Done(result) => result.map(Outcome::Returned),
            _ => {
                roots.clear();
                for parent in &waiting {
                    roots.push(parent.handle);
                    parent.machine.trace(&mut |h| roots.push(h));
                }
                roots.push(active.handle);
                active.machine.trace(&mut |h| roots.push(h));
                task.trace(&mut |h| roots.push(h));
                let raising = matches!(task, Task::Raise(_));
                task = scope
                    .scope(|s| -> VmResult<Task> {
                        s.add_roots(&roots)?;
                        let mut ops = Ops {
                            scope: s,
                            metas,
                            chain_limit: limits.max_chain,
                            value_limit: limits.max_stack,
                            byte_limit: limits.max_bytes,
                            oom,
                        };
                        active.machine.step(
                            task,
                            &mut ops,
                            active.handle,
                            active.handle == main,
                            limits,
                        )
                    })
                    .unwrap_or_else(|error| {
                        // エラーオブジェクト自体を作れない場合も無限に再試行しない。
                        if raising {
                            Task::Done(Err(error))
                        } else {
                            Task::Raise(error)
                        }
                    });
                continue;
            }
        };
        if let Err(error) = scope.scope(|s| active.leave(s, main, &outcome)) {
            // 休止状態を書き戻せないときは回収前にローカルのフレームから
            // 残りのガードを閉じる。実行済み部分の再試行や古い親への復帰を防ぐ。
            active.explicit_close = true;
            active.machine.start_closing();
            task = Task::Raise(error);
            continue;
        }
        let Some(parent) = waiting.pop() else {
            return outcome;
        };
        active = parent;
        scope
            .read::<Thread>(active.handle)?
            .status
            .set(Status::Running);
        task = Task::Reply(outcome.map(|result| match result {
            Outcome::Yielded(v) | Outcome::Returned(v) => v,
        }));
    }
}
