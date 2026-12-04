#![allow(dead_code)]

use core::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Index, IndexMut, Not};
use crate::mm::frame::{FrameAllocator, PhysAddr};

/// 仮想アドレスを表すラッパー構造体
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct VirtAddr(pub u64);

impl VirtAddr {
    #[inline]
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn as_ptr<T>(self) -> *const T {
        self.0 as *const T
    }

    #[inline]
    pub const fn as_mut_ptr<T>(self) -> *mut T {
        self.0 as *mut T
    }

    /// Level 4 (PML4) インデックス (0..512)
    #[inline]
    pub const fn p4_index(self) -> usize {
        ((self.0 >> 39) & 0x1ff) as usize
    }

    /// Level 3 (PDPT) インデックス (0..512)
    #[inline]
    pub const fn p3_index(self) -> usize {
        ((self.0 >> 30) & 0x1ff) as usize
    }

    /// Level 2 (Page Directory) インデックス (0..512)
    #[inline]
    pub const fn p2_index(self) -> usize {
        ((self.0 >> 21) & 0x1ff) as usize
    }

    /// Level 1 (Page Table) インデックス (0..512)
    #[inline]
    pub const fn p1_index(self) -> usize {
        ((self.0 >> 12) & 0x1ff) as usize
    }

    /// 4KiB ページ内オフセット (0..4096)
    #[inline]
    pub const fn page_offset(self) -> u64 {
        self.0 & 0xfff
    }
}

/// ページテーブルエントリのフラグビット群
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PageTableFlags(pub u64);

impl PageTableFlags {
    pub const PRESENT: Self = Self(1 << 0);
    pub const WRITABLE: Self = Self(1 << 1);
    pub const USER_ACCESSIBLE: Self = Self(1 << 2);
    pub const WRITE_THROUGH: Self = Self(1 << 3);
    pub const NO_CACHE: Self = Self(1 << 4);
    pub const HUGE_PAGE: Self = Self(1 << 7);
    pub const NO_EXECUTE: Self = Self(1 << 63);

    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn from_bits_truncate(bits: u64) -> Self {
        let mask = PageTableFlags::PRESENT.0
            | PageTableFlags::WRITABLE.0
            | PageTableFlags::USER_ACCESSIBLE.0
            | PageTableFlags::WRITE_THROUGH.0
            | PageTableFlags::NO_CACHE.0
            | PageTableFlags::HUGE_PAGE.0
            | PageTableFlags::NO_EXECUTE.0;
        Self(bits & mask)
    }

    #[inline]
    pub const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for PageTableFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PageTableFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitOr<&PageTableFlags> for PageTableFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: &PageTableFlags) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOr<PageTableFlags> for &PageTableFlags {
    type Output = PageTableFlags;

    #[inline]
    fn bitor(self, rhs: PageTableFlags) -> Self::Output {
        PageTableFlags(self.0 | rhs.0)
    }
}

impl BitOr<&PageTableFlags> for &PageTableFlags {
    type Output = PageTableFlags;

    #[inline]
    fn bitor(self, rhs: &PageTableFlags) -> Self::Output {
        PageTableFlags(self.0 | rhs.0)
    }
}

impl BitAnd for PageTableFlags {
    type Output = Self;

    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for PageTableFlags {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Not for PageTableFlags {
    type Output = Self;

    #[inline]
    fn not(self) -> Self::Output {
        Self(!self.0)
    }
}

/// ページテーブル内の 1 エントリ (64ビット)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    #[inline]
    pub const fn new() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn is_unused(&self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub fn set_unused(&mut self) {
        self.0 = 0;
    }

    #[inline]
    pub const fn flags(&self) -> PageTableFlags {
        PageTableFlags::from_bits_truncate(self.0)
    }

    #[inline]
    pub const fn addr(&self) -> PhysAddr {
        PhysAddr::new(self.0 & 0x000f_ffff_ffff_f000)
    }

    #[inline]
    pub fn set_addr(&mut self, addr: PhysAddr, flags: PageTableFlags) {
        self.0 = (addr.as_u64() & 0x000f_ffff_ffff_f000) | flags.bits();
    }
}

impl Default for PageTableEntry {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// x86_64 ページテーブル (4096バイト整列、512エントリ)
#[repr(C, align(4096))]
pub struct PageTable {
    entries: [PageTableEntry; 512],
}

impl PageTable {
    pub const EMPTY: Self = Self {
        entries: [PageTableEntry::new(); 512],
    };

    #[inline]
    pub const fn new() -> Self {
        Self::EMPTY
    }

    #[inline]
    pub fn zero(&mut self) {
        for entry in self.entries.iter_mut() {
            entry.set_unused();
        }
    }

    #[inline]
    pub fn iter(&self) -> core::slice::Iter<'_, PageTableEntry> {
        self.entries.iter()
    }

    #[inline]
    pub fn iter_mut(&mut self) -> core::slice::IterMut<'_, PageTableEntry> {
        self.entries.iter_mut()
    }
}

impl Default for PageTable {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl Index<usize> for PageTable {
    type Output = PageTableEntry;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.entries[index]
    }
}

impl IndexMut<usize> for PageTable {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.entries[index]
    }
}

/// 現在アクティブな Level 4 (PML4) ページテーブルへの可変参照を取得する。
///
/// # Safety
///
/// - `hhdm_offset` は物理メモリ全体が直接マップされている有効な仮想アドレスオフセットでなければならない。
/// - 同時に別の可変参照を作成して Rust のエイリアシングルール（排他性）を破ってはならない。
pub unsafe fn active_level_4_table(hhdm_offset: u64) -> &'static mut PageTable {
    let cr3: u64;
    // SAFETY: CR3 レジスタからアクティブな PML4 の物理アドレスを読み取る。
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags));
    }
    let phys_addr = cr3 & 0x000f_ffff_ffff_f000;
    let virt_addr = phys_addr + hhdm_offset;
    // SAFETY: CR3 が指す物理アドレスは HHDM 経由でアクセス可能であり、呼び出し元の前提条件により
    // &'static mut PageTable としての参照取得が健全である。
    unsafe { &mut *(virt_addr as *mut PageTable) }
}

/// HHDM オフセットを用いて 4 レベルページテーブルを走査・操作する構造体
pub struct OffsetPageTable {
    level_4_table: &'static mut PageTable,
    hhdm_offset: u64,
}

impl OffsetPageTable {
    /// 新しい `OffsetPageTable` を作成する。
    ///
    /// # Safety
    ///
    /// - `level_4_table` はアクティブな PML4 ページテーブルへの有効な排他参照でなければならない。
    /// - `hhdm_offset` は有効な HHDM 仮想オフセットでなければならない。
    #[inline]
    pub unsafe fn new(level_4_table: &'static mut PageTable, hhdm_offset: u64) -> Self {
        Self {
            level_4_table,
            hhdm_offset,
        }
    }

    #[inline]
    pub fn level_4_table(&self) -> &PageTable {
        self.level_4_table
    }

    #[inline]
    pub fn level_4_table_mut(&mut self) -> &mut PageTable {
        self.level_4_table
    }

    #[inline]
    pub fn hhdm_offset(&self) -> u64 {
        self.hhdm_offset
    }

    /// 仮想アドレス `virt` を物理アドレス `phys` に 4KiB ページとしてマップする。
    ///
    /// # Errors
    ///
    /// - 中間テーブル (P3/P2) で巨大ページフラグがセットされている場合、`Err("Huge page encountered")` を返す。
    /// - P1 エントリが既に `PRESENT` である場合、`Err("Page already mapped")` を返す。
    /// - 中間テーブルの新規割り当てに失敗した場合、エラー文字列を返す。
    ///
    /// # Safety
    ///
    /// 呼び出し元は、指定された仮想アドレスおよび物理アドレスへのマッピングがメモリ安全性（競合、エイリアス等）を破らないことを保証しなければならない。
    pub unsafe fn map_to<A: FrameAllocator>(
        &mut self,
        virt: VirtAddr,
        phys: PhysAddr,
        flags: PageTableFlags,
        frame_allocator: &mut A,
    ) -> Result<(), &'static str> {
        let p4_entry = &mut self.level_4_table[virt.p4_index()];
        let p3_table = unsafe {
            Self::get_or_create_next_table(p4_entry, self.hhdm_offset, frame_allocator, false)?
        };

        let p3_entry = &mut p3_table[virt.p3_index()];
        let p2_table = unsafe {
            Self::get_or_create_next_table(p3_entry, self.hhdm_offset, frame_allocator, true)?
        };

        let p2_entry = &mut p2_table[virt.p2_index()];
        let p1_table = unsafe {
            Self::get_or_create_next_table(p2_entry, self.hhdm_offset, frame_allocator, true)?
        };

        let p1_entry = &mut p1_table[virt.p1_index()];
        if p1_entry.flags().contains(PageTableFlags::PRESENT) {
            return Err("Page already mapped");
        }

        p1_entry.set_addr(phys, flags | PageTableFlags::PRESENT);

        // SAFETY: `invlpg` 命令により更新された仮想アドレスの TLB エントリを無効化する。
        unsafe {
            core::arch::asm!("invlpg [{}]", in(reg) virt.as_u64(), options(nostack, preserves_flags));
        }

        Ok(())
    }

    /// 次のレベルのページテーブルへの可変参照を取得する。エントリが未使用の場合はフレームを割り当ててゼロ初期化する。
    unsafe fn get_or_create_next_table<A: FrameAllocator>(
        entry: &mut PageTableEntry,
        hhdm_offset: u64,
        frame_allocator: &mut A,
        check_huge_page: bool,
    ) -> Result<&'static mut PageTable, &'static str> {
        if check_huge_page && entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            return Err("Huge page encountered");
        }

        if entry.is_unused() {
            let frame = frame_allocator
                .allocate_frame()
                .ok_or("Failed to allocate physical frame for page table")?;
            let frame_phys = frame.start_address();
            let table_virt = (frame_phys.as_u64() + hhdm_offset) as *mut PageTable;

            // SAFETY: 割り当てられた物理フレームは排他的であり、HHDM 経由でアクセスして全 512 エントリを 0 で初期化する。
            unsafe {
                (*table_virt).zero();
            }

            entry.set_addr(
                frame_phys,
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
            );
        }

        let next_table_phys = entry.addr();
        let next_table_virt = (next_table_phys.as_u64() + hhdm_offset) as *mut PageTable;

        // SAFETY: 次のページテーブルの物理アドレスは HHDM 経由で有効にマップされている。
        Ok(unsafe { &mut *next_table_virt })
    }

    /// 仮想アドレス `virt` を 4 レベルページテーブルを走査して物理アドレスに変換する。
    pub fn translate_addr(&self, virt: VirtAddr) -> Option<PhysAddr> {
        let p4_entry = &self.level_4_table[virt.p4_index()];
        if p4_entry.is_unused() || !p4_entry.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }

        let p3_table_phys = p4_entry.addr();
        let p3_table_virt = (p3_table_phys.as_u64() + self.hhdm_offset) as *const PageTable;
        // SAFETY: P3 テーブルはアクティブなページテーブルに存在し、HHDM 経由でマップされている。
        let p3_table = unsafe { &*p3_table_virt };

        let p3_entry = &p3_table[virt.p3_index()];
        if p3_entry.is_unused() || !p3_entry.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }
        if p3_entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            let page_offset = virt.as_u64() & 0x3fff_ffff;
            return Some(PhysAddr::new(p3_entry.addr().as_u64() + page_offset));
        }

        let p2_table_phys = p3_entry.addr();
        let p2_table_virt = (p2_table_phys.as_u64() + self.hhdm_offset) as *const PageTable;
        // SAFETY: P2 テーブルはアクティブなページテーブルに存在し、HHDM 経由でマップされている。
        let p2_table = unsafe { &*p2_table_virt };

        let p2_entry = &p2_table[virt.p2_index()];
        if p2_entry.is_unused() || !p2_entry.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }
        if p2_entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            let page_offset = virt.as_u64() & 0x1f_ffff;
            return Some(PhysAddr::new(p2_entry.addr().as_u64() + page_offset));
        }

        let p1_table_phys = p2_entry.addr();
        let p1_table_virt = (p1_table_phys.as_u64() + self.hhdm_offset) as *const PageTable;
        // SAFETY: P1 テーブルはアクティブなページテーブルに存在し、HHDM 経由でマップされている。
        let p1_table = unsafe { &*p1_table_virt };

        let p1_entry = &p1_table[virt.p1_index()];
        if p1_entry.is_unused() || !p1_entry.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }

        Some(PhysAddr::new(p1_entry.addr().as_u64() + virt.page_offset()))
    }
}
