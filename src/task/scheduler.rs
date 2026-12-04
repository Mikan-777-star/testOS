//! プリエンプティブ対応ラウンドロビン・スケジューラ

use crate::arch::x86_64::context::{switch_context, CpuContext};
use crate::arch::x86_64::interrupts::{disable, restore, save_and_disable, without_interrupts};
use crate::task::{Task, TaskState};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

struct SchedulerInner {
    current: Option<Box<Task>>,
    ready_queue: VecDeque<Box<Task>>,
    finished_queue: VecDeque<Box<Task>>,
}

impl SchedulerInner {
    const fn new() -> Self {
        Self {
            current: None,
            ready_queue: VecDeque::new(),
            finished_queue: VecDeque::new(),
        }
    }

    fn ensure_init(&mut self) {
        if self.current.is_none() {
            self.current = Some(Box::new(Task::new_bootstrap()));
        }
    }

    fn take_finished(&mut self) -> VecDeque<Box<Task>> {
        core::mem::take(&mut self.finished_queue)
    }

    fn rotate_next(&mut self) -> Option<(*mut CpuContext, *const CpuContext)> {
        let mut next = self.ready_queue.pop_front()?;
        let mut prev = match self.current.take() {
            Some(t) => t,
            None => {
                self.current = Some(next);
                return None;
            }
        };

        prev.state = TaskState::Ready;
        let old_ctx: *mut CpuContext = &mut prev.context;
        self.ready_queue.push_back(prev);

        next.state = TaskState::Running;
        let new_ctx: *const CpuContext = &next.context;
        self.current = Some(next);

        Some((old_ctx, new_ctx))
    }
}

struct LockedScheduler {
    locked: AtomicBool,
    inner: UnsafeCell<SchedulerInner>,
}

// SAFETY: 単一コア前提で `without_interrupts` / 割り込み禁止下での `AtomicBool` スピンロックにより排他保護されている。
unsafe impl Sync for LockedScheduler {}

impl LockedScheduler {
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            inner: UnsafeCell::new(SchedulerInner::new()),
        }
    }

    fn lock(&self) -> SchedulerGuard<'_> {
        while self.locked.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        SchedulerGuard {
            locked: &self.locked,
            data: &self.inner,
        }
    }

    fn try_lock(&self) -> Option<SchedulerGuard<'_>> {
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SchedulerGuard {
                locked: &self.locked,
                data: &self.inner,
            })
        } else {
            None
        }
    }
}

struct SchedulerGuard<'a> {
    locked: &'a AtomicBool,
    data: &'a UnsafeCell<SchedulerInner>,
}

impl<'a> core::ops::Deref for SchedulerGuard<'a> {
    type Target = SchedulerInner;
    fn deref(&self) -> &Self::Target {
        // SAFETY: スピンロック獲得済みのため排他アクセスが保証される。
        unsafe { &*self.data.get() }
    }
}

impl<'a> core::ops::DerefMut for SchedulerGuard<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: スピンロック獲得済みのため排他アクセスが保証される。
        unsafe { &mut *self.data.get() }
    }
}

impl<'a> Drop for SchedulerGuard<'a> {
    fn drop(&mut self) {
        self.locked.store(false, Ordering::Release);
    }
}

static SCHEDULER: LockedScheduler = LockedScheduler::new();

/// ブートストラップコンテキストを Task 0 として初期化する（冪等）。
pub fn init() {
    without_interrupts(|| {
        SCHEDULER.lock().ensure_init();
    });
}

/// 実行可能な別タスクがキューに存在すれば `true` を返す。
pub fn has_ready_tasks() -> bool {
    without_interrupts(|| {
        SCHEDULER
            .try_lock()
            .map_or(false, |s| !s.ready_queue.is_empty())
    })
}

/// 終了済みタスクのカーネルスタックをロック外で解放する。
pub fn reap_finished() {
    let finished = without_interrupts(|| SCHEDULER.lock().take_finished());
    drop(finished);
}

/// 新しいカーネルタスクを生成し、実行キューの末尾へ追加する。
pub fn spawn(entry: fn()) {
    let task = Box::new(Task::new(entry));
    let finished = without_interrupts(|| {
        let mut sched = SCHEDULER.lock();
        sched.ensure_init();
        sched.ready_queue.push_back(task);
        sched.take_finished()
    });
    drop(finished);
}

/// 実行権を次の `Ready` タスクへ譲る（ラウンドロビン）。
pub fn yield_now() {
    let was_enabled = save_and_disable();

    let (switch_pair, finished) = {
        let mut sched = SCHEDULER.lock();
        let finished = sched.take_finished();
        let pair = sched.rotate_next();
        (pair, finished)
    };

    drop(finished);

    if let Some((old_ctx, new_ctx)) = switch_pair {
        // SAFETY: 割り込み禁止下かつ `SCHEDULER` ロック解放済みであり、`Box<Task>` により
        // `old_ctx` / `new_ctx` のヒープアドレスは固定されている。
        unsafe {
            switch_context(old_ctx, new_ctx);
        }
    }

    restore(was_enabled);
}

/// タイマー割り込み (IRQ0) ハンドラから呼ばれるプリエンプティブ切り替え。
///
/// 呼び出し元は割り込み禁止状態 (`IF == 0`) かつ PIC EOI 送信済みであること。
pub fn on_timer_tick() {
    let switch_pair = {
        let Some(mut sched) = SCHEDULER.try_lock() else {
            return;
        };
        sched.rotate_next()
    };

    if let Some((old_ctx, new_ctx)) = switch_pair {
        // SAFETY: `IF == 0` かつ `SCHEDULER` ロック解放済みであり、`Box<Task>` により
        // `old_ctx` / `new_ctx` のヒープアドレスは固定されている。
        // 切り替え先は `iretq` / `yield_now` / `task_trampoline` のいずれかで適切に `IF` を復元する。
        unsafe {
            switch_context(old_ctx, new_ctx);
        }
    }
}

/// 現在のタスクを `Finished` にして退避し、次の `Ready` タスクへ切り替える。
pub fn exit_current() -> ! {
    disable();

    let switch_pair: Option<(*mut CpuContext, *const CpuContext)> = {
        let mut sched = SCHEDULER.lock();
        if let Some(mut next) = sched.ready_queue.pop_front() {
            if let Some(mut prev) = sched.current.take() {
                prev.state = TaskState::Finished;
                let old_ctx: *mut CpuContext = &mut prev.context;
                sched.finished_queue.push_back(prev);

                next.state = TaskState::Running;
                let new_ctx: *const CpuContext = &next.context;
                sched.current = Some(next);

                Some((old_ctx, new_ctx))
            } else {
                sched.current = Some(next);
                None
            }
        } else {
            None
        }
    };

    if let Some((old_ctx, new_ctx)) = switch_pair {
        // SAFETY: 割り込み禁止下かつ `SCHEDULER` ロック解放済みであり、`prev` は
        // `finished_queue` 上に生きているため `old_ctx` 書込と `new_ctx` への切り替えは安全。
        unsafe {
            switch_context(old_ctx, new_ctx);
        }
    }

    loop {
        core::hint::spin_loop();
    }
}
