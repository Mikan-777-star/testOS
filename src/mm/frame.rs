use crate::limine_raw::{MemmapEntry, LIMINE_MEMMAP_USABLE};

pub const PAGE_SIZE: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PhysAddr(pub u64);

impl PhysAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn align_up(self, align: u64) -> Self {
        Self((self.0 + align - 1) & !(align - 1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysFrame {
    start_address: PhysAddr,
}

impl PhysFrame {
    pub const fn containing_address(addr: PhysAddr) -> Self {
        Self {
            start_address: PhysAddr(addr.0 & !(PAGE_SIZE - 1)),
        }
    }

    pub const fn start_address(&self) -> PhysAddr {
        self.start_address
    }
}

/// 4KiB 物理フレームを割り当てる基本トレイト
pub trait FrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame>;
}

/// Limine のメモリマップを走査して空き物理フレームを切り出すバンプアロケータ
pub struct BumpFrameAllocator {
    entries: &'static [&'static MemmapEntry],
    next_frame_index: usize,
    usable_bytes: u64,
}

impl BumpFrameAllocator {
    /// # Safety
    /// 渡される `entries` がブートローダから提供された正確な物理メモリマップであり、
    /// 他に同じ物理フレームを管理するアロケータが存在しないこと。
    pub unsafe fn init(entries: &'static [&'static MemmapEntry]) -> Self {
        let mut usable_bytes = 0;
        for entry in entries {
            if entry.entry_type == LIMINE_MEMMAP_USABLE {
                usable_bytes += entry.length;
            }
        }

        Self {
            entries,
            next_frame_index: 0,
            usable_bytes,
        }
    }

    pub fn total_usable_bytes(&self) -> u64 {
        self.usable_bytes
    }

    /// USABLE な物理メモリ領域から N 番目の 4KiB フレームを返すイテレータ
    fn usable_frames(&self) -> impl Iterator<Item = PhysFrame> + '_ {
        self.entries
            .iter()
            .filter(|e| e.entry_type == LIMINE_MEMMAP_USABLE)
            .flat_map(|e| {
                let start = PhysAddr::new(e.base).align_up(PAGE_SIZE).as_u64();
                let end = (e.base + e.length) & !(PAGE_SIZE - 1);
                (start..end).step_by(PAGE_SIZE as usize)
            })
            .map(|addr| PhysFrame::containing_address(PhysAddr::new(addr)))
    }
}

impl FrameAllocator for BumpFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        let frame = self.usable_frames().nth(self.next_frame_index);
        if frame.is_some() {
            self.next_frame_index += 1;
        }
        frame
    }
}
