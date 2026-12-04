//! タスク表現とカーネルスタック管理 (unsafe なし)

pub mod scheduler;

use crate::arch::x86_64::context::{init_context, CpuContext};
use alloc::boxed::Box;
use alloc::vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// 各タスクに割り当てるカーネルスタックサイズ (16 KiB)
pub const KERNEL_STACK_SIZE: usize = 16 * 1024;

/// 一意なタスク識別子
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaskId(pub u64);

impl TaskId {
    fn next() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// タスクのスケジューリング状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Ready,
    Running,
    Finished,
}

/// 独立した実行コンテキストとカーネルスタックを持つタスク
pub struct Task {
    #[allow(dead_code)]
    pub id: TaskId,
    pub state: TaskState,
    pub context: CpuContext,
    _stack: Box<[u8]>,
}

impl Task {
    /// 指定したエントリ関数を実行する新規タスク (`Ready`) を作成する。
    pub fn new(entry: fn()) -> Self {
        let mut stack = vec![0u8; KERNEL_STACK_SIZE].into_boxed_slice();
        let context = init_context(&mut stack, entry, scheduler::exit_current);
        Self {
            id: TaskId::next(),
            state: TaskState::Ready,
            context,
            _stack: stack,
        }
    }

    /// 起動直後のブートストラップコンテキスト (`_start`) を Task 0 (`Running`) として表現する。
    pub fn new_bootstrap() -> Self {
        Self {
            id: TaskId::next(),
            state: TaskState::Running,
            context: CpuContext::default(),
            _stack: Box::new([]),
        }
    }
}
