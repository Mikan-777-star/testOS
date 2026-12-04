#![allow(dead_code)]

use core::ptr::NonNull;

pub const LIMINE_COMMON_MAGIC: [u64; 2] = [0xc7b1dd30df4c8b88, 0x0a82e883a194f07b];

// メモリ領域の種類（Limine 仕様定義）
pub const LIMINE_MEMMAP_USABLE: u64 = 0;
pub const LIMINE_MEMMAP_RESERVED: u64 = 1;
pub const LIMINE_MEMMAP_ACPI_RECLAIMABLE: u64 = 2;
pub const LIMINE_MEMMAP_ACPI_NVS: u64 = 3;
pub const LIMINE_MEMMAP_BAD_MEMORY: u64 = 4;
pub const LIMINE_MEMMAP_BOOTLOADER_RECLAIMABLE: u64 = 5;
pub const LIMINE_MEMMAP_KERNEL_AND_MODULES: u64 = 6;
pub const LIMINE_MEMMAP_FRAMEBUFFER: u64 = 7;

#[repr(C)]
pub struct MemmapEntry {
    pub base: u64,
    pub length: u64,
    pub entry_type: u64,
}

#[repr(C)]
pub struct MemmapResponse {
    pub revision: u64,
    pub entry_count: u64,
    pub entries: *const *const MemmapEntry,
}

#[repr(C, align(8))]
pub struct MemmapRequest {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: Option<NonNull<MemmapResponse>>,
}

// 生ポインタを含む static 変数を置くための Sync 宣言
// SAFETY: ブートローダが起動時に1度だけ書き込み、カーネル起動後は読み取り専用として扱うため安全
unsafe impl Sync for MemmapRequest {}

impl MemmapRequest {
    pub const fn new() -> Self {
        Self {
            id: [
                LIMINE_COMMON_MAGIC[0],
                LIMINE_COMMON_MAGIC[1],
                0x67cf3d9d378a806f,
                0xe304acdfc50c3c62,
            ],
            revision: 0,
            response: None,
        }
    }
    pub fn response(&self) -> Option<&'static MemmapResponse> {
        // SAFETY: ブートローダが書き込んだポインタを最適化をバイパスして読み取る
        let ptr = unsafe { core::ptr::read_volatile(&self.response) };
        ptr.map(|p| unsafe { p.as_ref() })
    }
    
}

impl MemmapResponse {
    pub fn entries(&self) -> &'static [&'static MemmapEntry] {
        if self.entries.is_null() || self.entry_count == 0 {
            return &[];
        }
        // SAFETY: Limine 仕様により entry_count 個の有効な MemmapEntry ポインタ配列が保証される
        unsafe {
            core::slice::from_raw_parts(
                self.entries as *const &'static MemmapEntry,
                self.entry_count as usize,
            )
        }
    }
}

// HHDM (Higher Half Direct Map) オフセット取得用リクエスト
#[repr(C)]
pub struct HhdmResponse {
    pub revision: u64,
    pub offset: u64,
}
#[repr(C, align(8))]
pub struct HhdmRequest {
    pub id: [u64; 4],
    pub revision: u64,
    pub response: Option<NonNull<HhdmResponse>>,
}

// SAFETY: ブートローダによる初期化後は読み取り専用
unsafe impl Sync for HhdmRequest {}

impl HhdmRequest {
    pub const fn new() -> Self {
        Self {
            id: [
                LIMINE_COMMON_MAGIC[0],
                LIMINE_COMMON_MAGIC[1],
                0x48dcf1cb8ad2b852,
                0x63984e959a98244b,
            ],
            revision: 0,
            response: None,
        }
    }

    pub fn response(&self) -> Option<&'static HhdmResponse> {
        // SAFETY: ブートローダが書き込んだポインタを最適化をバイパスして読み取る
        let ptr = unsafe { core::ptr::read_volatile(&self.response) };
        ptr.map(|p| unsafe { p.as_ref() })
    }
}
