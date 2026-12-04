//! 単一コア向けのスピンロック付き空きリストヒープ（動的拡張対応）
//!
//! 外部クレートに依存せず、`AtomicBool` による最小限のスピンロックと `UnsafeCell` を用いて
//! `core::alloc::GlobalAlloc` を実装する。実際の割り当て管理は `FreeList` が行う。
//! ロック保持中は割り込みを無効化し、割り込みハンドラからのアロケーションによる
//! デッドロックを防ぐ。枯渇時は同一ロック内で `OffsetPageTable` と `BumpFrameAllocator`
//! を用いて追加ページをマッピングし、ヒープを動的に拡張する。

use crate::arch::x86_64::interrupts::without_interrupts;
use crate::mm::frame::{BumpFrameAllocator, FrameAllocator, PAGE_SIZE};
use crate::mm::free_list::{align_up, size_align, FreeList};
use crate::mm::paging::{OffsetPageTable, PageTableFlags, VirtAddr};
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

/// ヒープ枯渇時に追加ページをマップするためのコンテキスト
struct GrowContext {
    mapper: OffsetPageTable,
    frame_alloc: BumpFrameAllocator,
    heap_max_end: usize,
}

/// 単一ロックで保護されるヒープ内部状態
struct HeapState {
    free_list: FreeList,
    heap_start: usize,
    heap_end: usize,
    grow: Option<GrowContext>,
}

impl HeapState {
    const fn new() -> Self {
        Self {
            free_list: FreeList::new(),
            heap_start: 0,
            heap_end: 0,
            grow: None,
        }
    }

    /// `layout` を満たせるまでヒープ末尾に 4 KiB ページを追加マッピングする。
    fn grow_for(&mut self, layout: Layout) -> bool {
        let Some(grow) = self.grow.as_mut() else {
            return false;
        };

        let (size, align) = size_align(layout);
        let page_size = PAGE_SIZE as usize;
        // ページサイズを超えるアライン要求でも先頭調整分を含めて収まるよう余裕を見込む
        let needed_bytes = match size.checked_add(align.saturating_sub(page_size)) {
            Some(n) => n,
            None => return false,
        };
        let needed_pages = align_up(needed_bytes, page_size) / page_size;
        if needed_pages == 0 {
            return false;
        }

        let remaining_bytes = grow.heap_max_end.saturating_sub(self.heap_end);
        let remaining_pages = remaining_bytes / page_size;
        if needed_pages > remaining_pages {
            return false;
        }

        // 小さな枯渇で頻繁にページテーブル操作を行わないよう最小 64 KiB (16 ページ) 単位で拡張
        const MIN_GROW_PAGES: usize = 16;
        let pages_to_map = needed_pages.max(MIN_GROW_PAGES).min(remaining_pages);

        let old_end = self.heap_end;
        let mut mapped_pages = 0usize;
        for i in 0..pages_to_map {
            let page_virt = VirtAddr((old_end + i * page_size) as u64);
            let Some(frame) = grow.frame_alloc.allocate_frame() else {
                break;
            };
            // SAFETY: page_virt は予約済みヒープ仮想空間内の未マップページであり、
            // frame は BumpFrameAllocator から排他的に切り出した未使用物理フレーム。
            let res = unsafe {
                grow.mapper.map_to(
                    page_virt,
                    frame.start_address(),
                    PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                    &mut grow.frame_alloc,
                )
            };
            if res.is_err() {
                break;
            }
            mapped_pages += 1;
        }

        if mapped_pages == 0 {
            return false;
        }

        let added_bytes = mapped_pages * page_size;
        self.heap_end = old_end + added_bytes;
        // SAFETY: [old_end, self.heap_end) は直前に有効な物理フレームへマップされた
        // 連続仮想領域であり、既存の空きブロックとは重ならない。
        unsafe {
            self.free_list.add_free_region(old_end, added_bytes);
        }

        mapped_pages >= needed_pages
    }
}

/// 単一コア前提で `AtomicBool` によるスピンロックと `UnsafeCell` で保護された空きリストヒープ
pub struct LockedHeap {
    locked: AtomicBool,
    inner: UnsafeCell<HeapState>,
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
            inner: UnsafeCell::new(HeapState::new()),
        }
    }

    /// スピンロックを獲得し、内部のヒープ状態への RAII ガードを取得
    ///
    /// 呼び出し元は割り込みを無効化した状態で呼ぶこと（`without_interrupts` 内）。
    fn lock(&self) -> LockedHeapGuard<'_, HeapState> {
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
            let mut state = self.lock();
            state.heap_start = heap_start;
            state.heap_end = heap_start + heap_size;
            // SAFETY: 割り込み無効化とスピンロックにより排他アクセスが保証されており、
            // 呼び出し元がヒープ領域の有効性を保証している。
            unsafe {
                state.free_list.init(heap_start, heap_size);
            }
        });
    }

    /// 枯渇時の動的ページマッピングによるヒープ拡張を有効化する
    ///
    /// # Safety
    /// `heap_end .. heap_max_end` の仮想アドレス範囲がカーネルヒープ用に予約された
    /// 未マップ領域であり、他用途と競合しないこと。
    pub unsafe fn enable_grow(
        &self,
        mapper: OffsetPageTable,
        frame_alloc: BumpFrameAllocator,
        heap_max_end: usize,
    ) {
        without_interrupts(|| {
            let mut state = self.lock();
            state.grow = Some(GrowContext {
                mapper,
                frame_alloc,
                heap_max_end,
            });
        });
    }

    /// 移譲済みのページマッパーとフレームアロケータを一時的に借用して操作する
    pub fn with_paging<F, R>(&self, f: F) -> Option<R>
    where
        F: FnOnce(&mut OffsetPageTable, &mut BumpFrameAllocator) -> R,
    {
        without_interrupts(|| {
            let mut state = self.lock();
            state
                .grow
                .as_mut()
                .map(|g| f(&mut g.mapper, &mut g.frame_alloc))
        })
    }

    /// 現在マップ済みのヒープ総サイズ（バイト）
    pub fn heap_size(&self) -> usize {
        without_interrupts(|| {
            let state = self.lock();
            state.heap_end.saturating_sub(state.heap_start)
        })
    }

    /// 空きバイト数の合計
    pub fn free_bytes(&self) -> usize {
        without_interrupts(|| self.lock().free_list.free_bytes())
    }

    /// 空きブロックの個数
    pub fn block_count(&self) -> usize {
        without_interrupts(|| self.lock().free_list.block_count())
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
// アラインを満たす領域のみを返す。枯渇時は同一ロック内でページを追加マップして再試行する。
unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let mut state = self.lock();
            let ptr = state.free_list.allocate(layout);
            if !ptr.is_null() {
                return ptr;
            }
            if state.grow_for(layout) {
                state.free_list.allocate(layout)
            } else {
                ptr::null_mut()
            }
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        without_interrupts(|| {
            let mut state = self.lock();
            // SAFETY: GlobalAlloc の契約により、ptr は同じ layout で alloc から返されたもので、
            // 二重解放されない。
            unsafe {
                state.free_list.deallocate(ptr, layout);
            }
        })
    }
}
