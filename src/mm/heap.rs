//! 単一コア向けのスピンロック付きバンプアロケータ
//!
//! 外部クレートに依存せず、`AtomicBool` による最小限のスピンロックと `UnsafeCell` を用いて
//! `core::alloc::GlobalAlloc` を実装する。ロック保持中は割り込みを無効化し、
//! 割り込みハンドラからのアロケーションによるデッドロックを防ぐ。

#![allow(dead_code)]

use crate::arch::x86_64::interrupts::without_interrupts;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

/// アドレスを指定されたアライメント（バイト単位）に切り上げるヘルパー関数
pub fn align_up(addr: usize, align: usize) -> usize {
    if align <= 1 {
        return addr;
    }
    let remainder = addr % align;
    if remainder == 0 {
        addr
    } else {
        match addr.checked_add(align - remainder) {
            Some(aligned) => aligned,
            None => usize::MAX,
        }
    }
}

/// バンプアロケータの内部状態
#[derive(Debug)]
pub struct BumpHeap {
    heap_start: usize,
    heap_end: usize,
    next: usize,
    allocations: usize,
}

impl BumpHeap {
    /// 空（未初期化）のヒープ状態を作成
    pub const fn empty() -> Self {
        Self {
            heap_start: 0,
            heap_end: 0,
            next: 0,
            allocations: 0,
        }
    }

    /// ヒープ領域を初期化
    ///
    /// # Safety
    /// 呼び出し元は、`heap_start` から `heap_size` バイトのメモリ領域が有効であり、
    /// 他の用途と競合しないことを保証しなければならない。
    pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
        self.heap_start = heap_start;
        self.heap_end = heap_start.saturating_add(heap_size);
        self.next = heap_start;
        self.allocations = 0;
    }

    /// メモリを割り当てる
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        if self.heap_start == 0 || self.heap_end == 0 {
            return ptr::null_mut();
        }

        let alloc_start = align_up(self.next, layout.align());
        let alloc_end = match alloc_start.checked_add(layout.size()) {
            Some(end) => end,
            None => return ptr::null_mut(),
        };

        if alloc_end <= self.heap_end {
            self.next = alloc_end;
            self.allocations += 1;
            alloc_start as *mut u8
        } else {
            ptr::null_mut()
        }
    }

    /// メモリを解放する
    ///
    /// すべての割り当てが解放された（allocations == 0）場合、ヒープ先頭にリセットされる。
    pub fn dealloc(&mut self, _ptr: *mut u8, _layout: Layout) {
        if self.allocations > 0 {
            self.allocations -= 1;
            if self.allocations == 0 {
                self.next = self.heap_start;
            }
        }
    }
}

/// 単一コア前提で `AtomicBool` によるスピンロックと `UnsafeCell` で保護されたバンプアロケータ
pub struct LockedBumpHeap {
    locked: AtomicBool,
    inner: UnsafeCell<BumpHeap>,
}

// SAFETY: 単一コア環境において、割り込み無効化と `AtomicBool` による排他スピンロックで
// 保護されているため、複数コンテキストからの共有および転送は安全。
unsafe impl Sync for LockedBumpHeap {}
// SAFETY: 内部データは排他的に保護されており、所有権の転送は安全。
unsafe impl Send for LockedBumpHeap {}

impl LockedBumpHeap {
    /// 空（未初期化）の `LockedBumpHeap` を作成
    pub const fn empty() -> Self {
        Self {
            locked: AtomicBool::new(false),
            inner: UnsafeCell::new(BumpHeap::empty()),
        }
    }

    /// 新規の `LockedBumpHeap` を作成（`empty` と同等）
    pub const fn new() -> Self {
        Self::empty()
    }

    /// スピンロックを獲得し、内部のヒープ状態への RAII ガードを取得
    ///
    /// 呼び出し元は割り込みを無効化した状態で呼ぶこと（`without_interrupts` 内）。
    fn lock(&self) -> LockedBumpHeapGuard<'_, BumpHeap> {
        while self.locked.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        LockedBumpHeapGuard {
            locked: &self.locked,
            data: &self.inner,
        }
    }

    /// ヒープ領域を初期化する
    ///
    /// # Safety
    /// 呼び出し元は、`heap_start` から `heap_size` バイトのメモリ領域が有効であり、
    /// 排他的に使用可能であることを保証しなければならない。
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
}

/// スピンロック解放用の RAII ガード
struct LockedBumpHeapGuard<'a, T> {
    locked: &'a AtomicBool,
    data: &'a UnsafeCell<T>,
}

impl<'a, T> core::ops::Deref for LockedBumpHeapGuard<'a, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: ロックが獲得されているため、内部データへの不変参照は安全。
        unsafe { &*self.data.get() }
    }
}

impl<'a, T> core::ops::DerefMut for LockedBumpHeapGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: ロックが獲得されているため、内部データへの可変参照は安全。
        unsafe { &mut *self.data.get() }
    }
}

impl<'a, T> Drop for LockedBumpHeapGuard<'a, T> {
    fn drop(&mut self) {
        self.locked.store(false, Ordering::Release);
    }
}

// SAFETY: `LockedBumpHeap` は `GlobalAlloc` の仕様に従い、アラインメントに適合したメモリを割り当て、
// 割り込み無効化とスピンロックにより排他アクセスを保証する。
unsafe impl GlobalAlloc for LockedBumpHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let mut heap = self.lock();
            heap.alloc(layout)
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        without_interrupts(|| {
            let mut heap = self.lock();
            heap.dealloc(ptr, layout);
        })
    }
}
