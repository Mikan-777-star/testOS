//! 単一コア向けのスピンロック付き空きリストヒープ
//!
//! 外部クレートに依存せず、`AtomicBool` による最小限のスピンロックと `UnsafeCell` を用いて
//! `core::alloc::GlobalAlloc` を実装する。実際の割り当て管理は `FreeList` が行う。
//! ロック保持中は割り込みを無効化し、割り込みハンドラからのアロケーションによる
//! デッドロックを防ぐ。

use crate::arch::x86_64::interrupts::without_interrupts;
use crate::mm::free_list::FreeList;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// 単一コア前提で `AtomicBool` によるスピンロックと `UnsafeCell` で保護された空きリストヒープ
pub struct LockedHeap {
    locked: AtomicBool,
    inner: UnsafeCell<FreeList>,
}

// SAFETY: 単一コア環境において、割り込み無効化と `AtomicBool` による排他スピンロックで
// 保護されているため、複数コンテキストからの共有および転送は安全。
unsafe impl Sync for LockedHeap {}
// SAFETY: 内部データは排他的に保護されており、所有権の転送は安全。
unsafe impl Send for LockedHeap {}

impl LockedHeap {
    /// 空（未初期化）の `LockedHeap` を作成
    pub const fn empty() -> Self {
        Self {
            locked: AtomicBool::new(false),
            inner: UnsafeCell::new(FreeList::new()),
        }
    }

    /// スピンロックを獲得し、内部のヒープ状態への RAII ガードを取得
    ///
    /// 呼び出し元は割り込みを無効化した状態で呼ぶこと（`without_interrupts` 内）。
    fn lock(&self) -> LockedHeapGuard<'_, FreeList> {
        while self.locked.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        LockedHeapGuard {
            locked: &self.locked,
            data: &self.inner,
        }
    }

    /// ヒープ領域を初期化する
    ///
    /// # Safety
    /// 呼び出し元は、`heap_start` から `heap_size` バイトのメモリ領域が有効であり、
    /// 排他的に使用可能であることを保証しなければならない。一度だけ呼ぶこと。
    pub unsafe fn init(&self, heap_start: usize, heap_size: usize) {
        without_interrupts(|| {
            let mut heap = self.lock();
            // SAFETY: 割り込み無効化とスピンロックにより排他アクセスが保証されており、
            // 呼び出し元がヒープ領域の有効性を保証している。
            unsafe {
                heap.init(heap_start, heap_size);
            }
        });
    }

    /// 空きバイト数の合計
    pub fn free_bytes(&self) -> usize {
        without_interrupts(|| self.lock().free_bytes())
    }

    /// 空きブロックの個数
    pub fn block_count(&self) -> usize {
        without_interrupts(|| self.lock().block_count())
    }
}

/// スピンロック解放用の RAII ガード
struct LockedHeapGuard<'a, T> {
    locked: &'a AtomicBool,
    data: &'a UnsafeCell<T>,
}

impl<'a, T> core::ops::Deref for LockedHeapGuard<'a, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: ロックが獲得されているため、内部データへの不変参照は安全。
        unsafe { &*self.data.get() }
    }
}

impl<'a, T> core::ops::DerefMut for LockedHeapGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: ロックが獲得されているため、内部データへの可変参照は安全。
        unsafe { &mut *self.data.get() }
    }
}

impl<'a, T> Drop for LockedHeapGuard<'a, T> {
    fn drop(&mut self) {
        self.locked.store(false, Ordering::Release);
    }
}

// SAFETY: `LockedHeap` は `GlobalAlloc` の仕様に従い、`FreeList` が `layout` のサイズと
// アラインを満たす領域のみを返す。割り込み無効化とスピンロックにより排他アクセスを保証する。
unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let mut heap = self.lock();
            heap.allocate(layout)
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        without_interrupts(|| {
            let mut heap = self.lock();
            // SAFETY: GlobalAlloc の契約により、ptr は同じ layout で alloc から返されたもので、
            // 二重解放されない。
            unsafe {
                heap.deallocate(ptr, layout);
            }
        })
    }
}
