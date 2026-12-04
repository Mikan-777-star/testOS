//! 空きリスト (free list) アロケータの基本データ構造
//!
//! 空きブロック自身の先頭に `ListNode` を埋め込む侵入型の単方向リストで管理する。
//! メタデータ用の追加領域は不要で、割り当て済みブロックにヘッダも持たない。
//! リストは address 昇順で、隣接する空きブロックは常に結合される
//! (= 空きブロック同士は決して隣接しない)。

use core::alloc::Layout;
use core::mem;
use core::ptr;

/// 空きブロックの先頭に置かれるリストノード
pub struct ListNode {
    /// このブロックのサイズ (ノード自身を含むバイト数)
    pub size: usize,
    /// 次の空きブロック
    pub next: Option<&'static mut ListNode>,
}

impl ListNode {
    pub const fn new(size: usize) -> Self {
        Self { size, next: None }
    }

    #[inline]
    pub fn start_addr(&self) -> usize {
        self as *const Self as usize
    }

    #[inline]
    pub fn end_addr(&self) -> usize {
        self.start_addr() + self.size
    }
}

/// ブロックの最小サイズ (ノードを置ける大きさ)
pub const MIN_BLOCK: usize = mem::size_of::<ListNode>();
/// ブロックサイズと基本アラインの単位
pub const BLOCK_ALIGN: usize = 16;

const _: () = assert!(MIN_BLOCK <= BLOCK_ALIGN);
const _: () = assert!(mem::align_of::<ListNode>() <= BLOCK_ALIGN);

/// `addr` を `align` (2 の冪) に切り上げる。オーバーフロー時は飽和する。
#[inline]
pub fn align_up(addr: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    addr.saturating_add(align - 1) & !(align - 1)
}

/// `addr` を `align` (2 の冪) に切り下げる。
#[inline]
pub fn align_down(addr: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    addr & !(align - 1)
}

/// `Layout` を、アロケータが実際に扱う `(サイズ, アライン)` に正規化する。
///
/// - サイズ: `MIN_BLOCK` 以上、かつ `BLOCK_ALIGN` の倍数
/// - アライン: `max(layout.align(), BLOCK_ALIGN)`
///
/// `alloc` と `dealloc` の双方で同じ式を使うことで、ヘッダ無しでサイズを復元できる。
pub fn size_align(layout: Layout) -> (usize, usize) {
    let size = align_up(layout.size().max(MIN_BLOCK), BLOCK_ALIGN);
    let align = layout.align().max(BLOCK_ALIGN);
    (size, align)
}

/// 空きブロックの単方向リスト (address 昇順)
pub struct FreeList {
    /// サイズ 0 のダミーヘッド (実際の最初の空きブロックは `head.next`)
    head: ListNode,
}

impl FreeList {
    /// 空のリストを作成 (const 初期化可能)
    pub const fn new() -> Self {
        Self {
            head: ListNode::new(0),
        }
    }

    /// 領域 `[start, start + size)` をリストに登録して初期化する。
    ///
    /// 先頭は `BLOCK_ALIGN` に切り上げ、末尾は `BLOCK_ALIGN` の倍数に切り捨てる。
    /// 丸めた結果が `MIN_BLOCK` 未満なら何も登録しない。
    ///
    /// # Safety
    /// - `[start, start + size)` が有効で書き込み可能なメモリであること。
    /// - 他の用途と競合せず、このリストが排他的に管理すること。
    /// - 一度だけ呼ぶこと。
    pub unsafe fn init(&mut self, start: usize, size: usize) {
        let aligned_start = align_up(start, BLOCK_ALIGN);
        let end = align_down(start.saturating_add(size), BLOCK_ALIGN);
        if end < aligned_start || end - aligned_start < MIN_BLOCK {
            return;
        }
        // SAFETY: 呼び出し元の保証により領域は有効かつ排他的。アラインとサイズは上で正規化済み。
        unsafe {
            self.add_free_region(aligned_start, end - aligned_start);
        }
    }

    /// 領域 `[addr, addr + size)` を address 順の位置に挿入し、隣接ブロックと結合する。
    ///
    /// - 直前のブロックの末尾が `addr` に接していれば、そのブロックを伸ばす。
    /// - 直後のブロックの先頭が `addr + size` に接していれば、それを吸収する。
    ///
    /// # Safety
    /// - `addr` が `ListNode` のアラインを満たし、`size >= MIN_BLOCK` であること。
    /// - 領域が有効で書き込み可能であり、既存の空きブロックと重ならないこと。
    /// - 割り当て済みの領域を含まないこと (二重解放をしないこと)。
    pub unsafe fn add_free_region(&mut self, addr: usize, size: usize) {
        debug_assert_eq!(addr % mem::align_of::<ListNode>(), 0);
        debug_assert!(size >= MIN_BLOCK);

        // addr より前に始まる最後のノード (なければダミーヘッド) を探す。
        let mut prev = &mut self.head;
        while prev
            .next
            .as_ref()
            .map_or(false, |node| node.start_addr() < addr)
        {
            prev = prev.next.as_mut().unwrap();
        }

        let end = addr + size;
        let mut total = size;
        let mut next = prev.next.take();

        // 後ろのブロックと連続していれば吸収する。
        if let Some(node) = next.take() {
            if node.start_addr() == end {
                total += node.size;
                next = node.next.take();
            } else {
                next = Some(node);
            }
        }

        // 前のブロックと連続していれば伸ばす (ダミーヘッドは size == 0 で除外)。
        if prev.size != 0 && prev.end_addr() == addr {
            prev.size += total;
            prev.next = next;
        } else {
            let mut node = ListNode::new(total);
            node.next = next;
            let node_ptr = addr as *mut ListNode;
            // SAFETY: 呼び出し元の保証により addr はアライン済みで ListNode を書き込める有効領域。
            // 書き込んだノードはヒープ領域内に永続するため 'static 参照として扱える。
            unsafe {
                node_ptr.write(node);
                prev.next = Some(&mut *node_ptr);
            }
        }
    }

    /// `layout` を満たす領域を first-fit で割り当てる。確保できなければ null を返す。
    ///
    /// 返されるブロックのサイズは常に `size_align(layout).0` ちょうどで、
    /// `deallocate` は同じ式でサイズを復元する。前方の隙間と後方の余りは空きブロックとして
    /// リストへ戻す。
    pub fn allocate(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = size_align(layout);

        let (region, alloc_start) = match self.find_region(size, align) {
            Some(found) => found,
            None => return ptr::null_mut(),
        };

        // region はこの後上書きされうるため、先にアドレスを取り出しておく。
        let region_start = region.start_addr();
        let region_end = region.end_addr();
        let alloc_end = alloc_start + size; // find_region 内で checked_add 済み

        // SAFETY: [region_start, region_end) は直前までリストが管理していた空き領域で、
        // 呼び出し元に渡す [alloc_start, alloc_end) と互いに重ならない 2 つの端数
        // [region_start, alloc_start) と [alloc_end, region_end) だけを登録する。
        // 各端数は 16 の倍数かつ 0 か MIN_BLOCK 以上であることを alloc_from_region が保証している。
        unsafe {
            if alloc_start > region_start {
                self.add_free_region(region_start, alloc_start - region_start);
            }
            if region_end > alloc_end {
                self.add_free_region(alloc_end, region_end - alloc_end);
            }
        }

        alloc_start as *mut u8
    }

    /// `allocate` で得たブロックを返却する。隣接する空きブロックとは結合される。
    ///
    /// # Safety
    /// - `ptr` が同じ `layout` で `allocate` から返されたものであること。
    /// - 二重解放しないこと。解放後に `ptr` を参照しないこと。
    pub unsafe fn deallocate(&mut self, ptr: *mut u8, layout: Layout) {
        let (size, _) = size_align(layout);
        // SAFETY: 呼び出し元の保証により、ptr は allocate が切り出した size バイトのブロックで、
        // 有効・書き込み可能・アライン済み (16) であり、空きブロックとは重ならない。
        unsafe {
            self.add_free_region(ptr as usize, size);
        }
    }

    /// 空きブロックの合計バイト数
    pub fn free_bytes(&self) -> usize {
        let mut total = 0;
        let mut current = &self.head.next;
        while let Some(node) = current {
            total += node.size;
            current = &node.next;
        }
        total
    }

    /// 空きブロックの個数
    pub fn block_count(&self) -> usize {
        let mut count = 0;
        let mut current = &self.head.next;
        while let Some(node) = current {
            count += 1;
            current = &node.next;
        }
        count
    }

    /// `size` / `align` を満たす最初の空きブロックをリストから取り外して返す。
    /// 戻り値は `(取り外したブロック, 割り当て開始アドレス)`。
    fn find_region(&mut self, size: usize, align: usize) -> Option<(&'static mut ListNode, usize)> {
        let mut current = &mut self.head;
        while let Some(ref mut region) = current.next {
            if let Ok(alloc_start) = Self::alloc_from_region(region, size, align) {
                let next = region.next.take();
                let found = current.next.take().map(|node| (node, alloc_start));
                current.next = next;
                return found;
            }
            current = current.next.as_mut().unwrap();
        }
        None
    }

    /// `region` から `size` / `align` を切り出せるか判定し、割り当て開始アドレスを返す。
    ///
    /// 前方の隙間・後方の余りが `MIN_BLOCK` 未満の非ゼロ値になる場合は、ノードを置けず
    /// サイズ復元もずれるため不適合とする (全アドレスとサイズが 16 の倍数なので通常は起きない)。
    fn alloc_from_region(region: &ListNode, size: usize, align: usize) -> Result<usize, ()> {
        let alloc_start = align_up(region.start_addr(), align);
        let alloc_end = alloc_start.checked_add(size).ok_or(())?;

        if alloc_end > region.end_addr() {
            return Err(());
        }

        let front_gap = alloc_start - region.start_addr();
        if front_gap > 0 && front_gap < MIN_BLOCK {
            return Err(());
        }

        let back_excess = region.end_addr() - alloc_end;
        if back_excess > 0 && back_excess < MIN_BLOCK {
            return Err(());
        }

        Ok(alloc_start)
    }
}
