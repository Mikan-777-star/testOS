#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod drivers;
mod limine_raw;
mod mm;

use alloc::alloc::{alloc, dealloc, Layout};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use arch::x86_64::qemu::qemu_exit;
use arch::x86_64::serial::SerialWriter;
use arch::x86_64::{interrupts, pic, pit, timer};
use core::hint::black_box;
use core::panic::PanicInfo;
use drivers::pci::PciBar;
use limine_raw::{HhdmRequest, MemmapRequest};
use mm::frame::{BumpFrameAllocator, FrameAllocator, PAGE_SIZE};
use mm::heap::LockedHeap;
use mm::paging::{self, OffsetPageTable, PageTableFlags, VirtAddr};

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

#[used]
#[link_section = ".requests"]
static mut BASE_REVISION: [u64; 3] = [0xf9562b2d5c95a6c8, 0x6a7b384944536bdc, 2];

#[used]
#[link_section = ".requests"]
static MEMMAP_REQUEST: MemmapRequest = MemmapRequest::new();

#[used]
#[link_section = ".requests"]
static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();

#[used]
#[link_section = ".requests_start_marker"]
static _START_MARKER: [u64; 4] = [
    0xf6b8f4b39de7d1ae, 0xfab91a6940fcb9cf,
    0x785c6ed015d3e316, 0x181e920a7852b9d9,
];

#[used]
#[link_section = ".requests_end_marker"]
static _END_MARKER: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

/// timer_ok テストで待機する tick 数 (100 Hz で約 50 ms)
const TIMER_TEST_TICKS: u64 = 5;
/// タイマー故障時に無限ハングしないための待機ループ上限
const TIMER_TEST_MAX_SPINS: u64 = 500_000_000;
/// sleep_ok テストで眠る時間 (ms)。100 Hz なら 5 tick 以上進むはず
const SLEEP_TEST_MS: u64 = 50;

/// 解放と再利用のテスト (heap_free_ok)
fn test_heap_free() {
    // 1. 4 KiB の Box を確保 → drop で空きバイト数が元に戻る
    let free_before = ALLOCATOR.free_bytes();
    {
        let big = Box::new([0xA5u8; 4096]);
        black_box(&big);
        if ALLOCATOR.free_bytes() >= free_before {
            serial_println!("[ERROR] free_bytes did not decrease after Box allocation!");
            qemu_exit(1);
        }
    }
    let free_after = ALLOCATOR.free_bytes();
    if free_after != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored after drop: before={}, after={}",
            free_before,
            free_after
        );
        qemu_exit(1);
    }

    // 2. 4 KiB の Vec を 1000 回確保・解放 (合計 4 MB > ヒープ 1 MiB)。
    //    解放領域が再利用されなければ枯渇して panic する。
    const CHURN_ROUNDS: usize = 1000;
    const CHURN_BYTES: usize = 4096;
    for i in 0..CHURN_ROUNDS {
        let mut v: Vec<u8> = Vec::with_capacity(CHURN_BYTES);
        v.push(i as u8);
        black_box(&v);
    }
    let free_churn = ALLOCATOR.free_bytes();
    if free_churn != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored after churn: before={}, after={}",
            free_before,
            free_churn
        );
        qemu_exit(1);
    }

    // 3. A, B を確保 → A を解放 → 同サイズの C は A と同じアドレスになる
    let a = Box::new([1u8; 256]);
    let b = Box::new([2u8; 256]);
    let a_addr = &*a as *const [u8; 256] as usize;
    black_box(&a);
    black_box(&b);
    drop(a);
    let c = Box::new([3u8; 256]);
    let c_addr = &*c as *const [u8; 256] as usize;
    black_box(&c);
    if c_addr != a_addr {
        serial_println!(
            "[ERROR] Freed block not reused: a={:#x}, c={:#x}",
            a_addr,
            c_addr
        );
        qemu_exit(1);
    }
    if b[0] != 2 || b[255] != 2 || c[0] != 3 || c[255] != 3 {
        serial_println!("[ERROR] Block contents corrupted after reuse!");
        qemu_exit(1);
    }
    drop(b);
    drop(c);

    let free_end = ALLOCATOR.free_bytes();
    if free_end != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored at end: before={}, after={}",
            free_before,
            free_end
        );
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Heap free after test: {} bytes in {} block(s)",
        free_end,
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_free_ok");
}

/// 隣接ブロックの結合テスト (heap_coalesce_ok)
///
/// 3 KiB の領域を 1 回確保し、1 KiB × 3 のピース (A, B, C) として個別に解放する。
/// これにより A, B, C が確実に連続アドレスになる。
/// ※ GlobalAlloc の契約上は厳密でないが、このアロケータは解放時に layout からサイズを
///   復元するだけなので成立する。テスト専用の手法。
fn test_heap_coalesce() {
    const PIECE: usize = 1024;
    let piece_layout = match Layout::from_size_align(PIECE, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid piece layout!");
            qemu_exit(1);
        }
    };
    let whole_layout = match Layout::from_size_align(PIECE * 3, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid whole layout!");
            qemu_exit(1);
        }
    };

    let blocks_before = ALLOCATOR.block_count();
    let bytes_before = ALLOCATOR.free_bytes();

    // SAFETY: whole_layout のサイズは非ゼロ。戻り値の null は直後に検査する。
    let base = unsafe { alloc(whole_layout) };
    if base.is_null() {
        serial_println!("[ERROR] Failed to allocate 3 KiB region!");
        qemu_exit(1);
    }
    let base = black_box(base);
    let base_addr = base as usize;

    if ALLOCATOR.free_bytes() != bytes_before - PIECE * 3 {
        serial_println!("[ERROR] free_bytes mismatch after 3 KiB allocation!");
        qemu_exit(1);
    }

    // SAFETY: base から 3 KiB は直前に確保した有効な書き込み可能領域。
    // ピース先頭の 16 バイトは解放時に ListNode で上書きされるため、オフセット 100 を使う。
    unsafe {
        base.add(100).write(0xA1);
        base.add(PIECE + 100).write(0xB2);
        base.add(PIECE * 2 + 100).write(0xC3);
    }

    // SAFETY: 3 つのピースはすべて base 領域内にあり、互いに重ならない。
    let (a, b, c) = unsafe { (base, base.add(PIECE), base.add(PIECE * 2)) };

    // 書き込んだパターンが保たれていること (ピース間の干渉がないこと)
    // SAFETY: 上で書き込んだ有効な領域の読み出し。
    let pattern_ok = unsafe {
        a.add(100).read() == 0xA1
            && b.add(100).read() == 0xB2
            && c.add(100).read() == 0xC3
    };
    if !pattern_ok {
        serial_println!("[ERROR] Piece contents corrupted before free!");
        qemu_exit(1);
    }

    // A → C → B の順で解放 (中間を最後に解放して両側結合を発生させる)
    // SAFETY: a, c は base 領域内の PIECE バイトで、まだ解放されておらず二重解放にならない。
    unsafe {
        dealloc(black_box(a), piece_layout);
        dealloc(black_box(c), piece_layout);
    }
    let blocks_mid = ALLOCATOR.block_count();

    // SAFETY: b は base 領域内の PIECE バイトで、まだ解放されていない。
    unsafe {
        dealloc(black_box(b), piece_layout);
    }
    let blocks_after_b = ALLOCATOR.block_count();

    // B を戻すと A 側ブロックと C 側ブロックが 1 つにつながるため、ちょうど 1 減る
    if blocks_after_b + 1 != blocks_mid {
        serial_println!(
            "[ERROR] Freeing the middle block did not merge both sides: mid={}, after={}",
            blocks_mid,
            blocks_after_b
        );
        qemu_exit(1);
    }

    // 全解放後は開始時と同じ状態に戻る
    if blocks_after_b != blocks_before || ALLOCATOR.free_bytes() != bytes_before {
        serial_println!(
            "[ERROR] Heap not restored: blocks {} -> {}, bytes {} -> {}",
            blocks_before,
            blocks_after_b,
            bytes_before,
            ALLOCATOR.free_bytes()
        );
        qemu_exit(1);
    }

    // 3 ピース合計と同じサイズの単一ブロックを再確保できる。
    // 結合されていなければ、元の領域より前に 3 KiB が収まる空きは存在しないため、
    // 戻り値は元の領域より後ろになる。結合されていれば元の領域先頭 (以前) から確保される。
    // SAFETY: whole_layout のサイズは非ゼロ。戻り値は直後に検査する。
    let again = unsafe { alloc(whole_layout) };
    if again.is_null() {
        serial_println!("[ERROR] Failed to re-allocate merged 3 KiB block!");
        qemu_exit(1);
    }
    let again = black_box(again);
    if (again as usize) > base_addr {
        serial_println!(
            "[ERROR] Merged block not used: base={:#x}, again={:#x}",
            base_addr,
            again as usize
        );
        qemu_exit(1);
    }
    // SAFETY: again は直前に whole_layout で確保した領域で、二重解放ではない。
    unsafe {
        dealloc(again, whole_layout);
    }

    if ALLOCATOR.block_count() != blocks_before || ALLOCATOR.free_bytes() != bytes_before {
        serial_println!("[ERROR] Heap not restored after final free!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Coalesce: blocks before={}, mid={}, after={}",
        blocks_before,
        blocks_mid,
        blocks_after_b
    );
    serial_println!("[TEST] heap_coalesce_ok");
}

/// アライメントと境界のテスト (heap_align_ok)
fn test_heap_align() {
    let bytes_before = ALLOCATOR.free_bytes();
    let blocks_before = ALLOCATOR.block_count();

    // 1. 先頭に 16B のアンカーを置いて空き領域の開始アドレスをずらし、
    //    64 / 256 / 4096B アライン要求で確実に前方隙間 (front_gap) を発生させる。
    let anchor_layout = match Layout::from_size_align(16, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid anchor layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: anchor_layout はサイズ 16 の有効なレイアウト。null チェックを直後に行う。
    let anchor = black_box(unsafe { alloc(anchor_layout) });
    if anchor.is_null() {
        serial_println!("[ERROR] Failed to allocate alignment anchor!");
        qemu_exit(1);
    }

    for &align in &[64usize, 256, 4096] {
        let layout = match Layout::from_size_align(100, align) {
            Ok(l) => l,
            Err(_) => {
                serial_println!("[ERROR] Invalid align layout ({})!", align);
                qemu_exit(1);
            }
        };
        // SAFETY: layout はサイズ 100 の有効なレイアウト。null チェックを直後に行う。
        let ptr = black_box(unsafe { alloc(layout) });
        if ptr.is_null() {
            serial_println!("[ERROR] Failed to allocate 100 bytes with align {}!", align);
            qemu_exit(1);
        }
        if (ptr as usize) % align != 0 {
            serial_println!(
                "[ERROR] Address {:#x} is not aligned to {}!",
                ptr as usize,
                align
            );
            qemu_exit(1);
        }
        // SAFETY: ptr は直前に 100 バイト確保した有効な書き込み可能領域。
        unsafe {
            ptr.write(0x5A);
            if ptr.read() != 0x5A {
                serial_println!("[ERROR] Aligned block readback mismatch!");
                qemu_exit(1);
            }
            dealloc(ptr, layout);
        }
    }

    // SAFETY: anchor は anchor_layout で確保した未解放のポインタ。
    unsafe {
        dealloc(anchor, anchor_layout);
    }

    if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
        serial_println!(
            "[ERROR] Leak after aligned alloc/dealloc: bytes {} -> {}, blocks {} -> {}",
            bytes_before,
            ALLOCATOR.free_bytes(),
            blocks_before,
            ALLOCATOR.block_count()
        );
        qemu_exit(1);
    }

    // 2. サイズ 0 およびサイズ 1 バイトの境界テスト
    for &size in &[0usize, 1] {
        let layout = match Layout::from_size_align(size, 1) {
            Ok(l) => l,
            Err(_) => {
                serial_println!("[ERROR] Invalid edge layout (size={})!", size);
                qemu_exit(1);
            }
        };
        // SAFETY: FreeList::size_align がサイズ 0 も MIN_BLOCK (16B) として扱うため安全。
        let ptr = black_box(unsafe { alloc(layout) });
        if ptr.is_null() {
            serial_println!("[ERROR] Edge allocation (size={}) returned null!", size);
            qemu_exit(1);
        }
        if size == 1 {
            // SAFETY: ptr は 1 バイト以上確保された有効領域。
            unsafe {
                ptr.write(0x7F);
                if ptr.read() != 0x7F {
                    serial_println!("[ERROR] 1-byte block readback mismatch!");
                    qemu_exit(1);
                }
            }
        }
        // SAFETY: ptr は同じ layout で alloc から返された未解放ポインタ。
        unsafe {
            dealloc(ptr, layout);
        }
        if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
            serial_println!(
                "[ERROR] Heap not restored after size={} dealloc!",
                size
            );
            qemu_exit(1);
        }
    }

    // 3. ヒープ全体 (1 MiB) を超える要求は null を返すこと
    let oversized_layout = match Layout::from_size_align(2 * 1024 * 1024, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid oversized layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: 枯渇時は null を返す仕様の検証。返却値は直後に null であることを確認する。
    let oversized = black_box(unsafe { alloc(oversized_layout) });
    if !oversized.is_null() {
        serial_println!("[ERROR] Oversized 2 MiB allocation unexpectedly succeeded!");
        qemu_exit(1);
    }

    if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
        serial_println!("[ERROR] Heap state changed after failed oversized allocation!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Align & boundary checks passed (free={} bytes, blocks={})",
        ALLOCATOR.free_bytes(),
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_align_ok");
}

/// ヒープ動的拡張のテスト (heap_grow_ok)
fn test_heap_grow(initial_size: usize, max_size: usize) {
    let size_before = ALLOCATOR.heap_size();
    let free_before = ALLOCATOR.free_bytes();
    if size_before != initial_size {
        serial_println!(
            "[ERROR] Unexpected initial heap_size: expected={}, got={}",
            initial_size,
            size_before
        );
        qemu_exit(1);
    }

    // 1. 初期 1 MiB を超える 1.5 MiB の Vec を確保し、動的に追加ページがマップされることを確認
    const GROW_BYTES: usize = 1536 * 1024;
    {
        let mut big: Vec<u8> = vec![0x5Au8; GROW_BYTES];
        big[0] = 0x11;
        big[GROW_BYTES - 1] = 0x99;
        black_box(&big);

        if big[0] != 0x11 || big[GROW_BYTES / 2] != 0x5A || big[GROW_BYTES - 1] != 0x99 {
            serial_println!("[ERROR] Grown heap memory contents mismatch!");
            qemu_exit(1);
        }
    }

    let size_after = ALLOCATOR.heap_size();
    if size_after <= size_before {
        serial_println!(
            "[ERROR] Heap did not grow: before={}, after={}",
            size_before,
            size_after
        );
        qemu_exit(1);
    }

    let expected_free = free_before + (size_after - size_before);
    let free_after = ALLOCATOR.free_bytes();
    if free_after != expected_free {
        serial_println!(
            "[ERROR] Free bytes mismatch after grow/drop: expected={}, got={}",
            expected_free,
            free_after
        );
        qemu_exit(1);
    }

    // 2. 上限 (max_size) を超える要求は null を返すこと
    let over_max_layout = match Layout::from_size_align(max_size + 4096, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid over_max layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: 上限超過時は null を返す仕様の検証。直後に null であることを確認する。
    let over_max = black_box(unsafe { alloc(over_max_layout) });
    if !over_max.is_null() {
        serial_println!("[ERROR] Allocation exceeding max heap size unexpectedly succeeded!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Heap grew: {} KiB -> {} KiB (free={} bytes, blocks={})",
        size_before / 1024,
        size_after / 1024,
        free_after,
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_grow_ok");
}

/// PCI 全バス再帰走査のテスト (pci_scan_ok)
fn test_pci_scan() -> Vec<drivers::pci::PciDevice> {
    let devices = drivers::pci::enumerate_all();
    if devices.is_empty() {
        serial_println!("[ERROR] No PCI devices found!");
        qemu_exit(1);
    }

    for dev in &devices {
        serial_println!(
            "[PCI] {:02x}:{:02x}.{} {} {} ({:04x}:{:04x}, class={:02x}.{:02x}, if={:02x}, rev={:02x}, hdr={:02x}, irq={}/{})",
            dev.addr.bus,
            dev.addr.device,
            dev.addr.function,
            dev.vendor_name(),
            dev.class_name(),
            dev.vendor_id,
            dev.device_id,
            dev.class_code,
            dev.subclass,
            dev.prog_if,
            dev.revision_id,
            dev.header_type,
            dev.interrupt_line,
            dev.interrupt_pin
        );
    }

    let has_host_bridge = devices.iter().any(|d| {
        d.addr.bus == 0 && d.addr.device == 0 && d.addr.function == 0 && d.vendor_id == 0x8086
    });
    if !has_host_bridge {
        serial_println!("[ERROR] Expected Intel Host Bridge at 00:00.0 not found!");
        qemu_exit(1);
    }

    serial_println!("[PCI] Found {} device(s) across PCI bus(es)", devices.len());
    serial_println!("[TEST] pci_scan_ok");
    devices
}

/// PCI ベンダー名・クラス名デコードのテスト (pci_decode_ok)
fn test_pci_decode(devices: &[drivers::pci::PciDevice]) {
    let check = |bus: u8, dev: u8, func: u8, expected_vendor: &str, expected_class: &str| {
        let found = devices
            .iter()
            .find(|d| d.addr.bus == bus && d.addr.device == dev && d.addr.function == func);
        match found {
            Some(d) => {
                if d.vendor_name() != expected_vendor || d.class_name() != expected_class {
                    serial_println!(
                        "[ERROR] PCI decode mismatch at {:02x}:{:02x}.{}: got {} / {}, expected {} / {}",
                        bus,
                        dev,
                        func,
                        d.vendor_name(),
                        d.class_name(),
                        expected_vendor,
                        expected_class
                    );
                    qemu_exit(1);
                }
            }
            None => {
                serial_println!(
                    "[ERROR] Expected PCI device {:02x}:{:02x}.{} not found!",
                    bus,
                    dev,
                    func
                );
                qemu_exit(1);
            }
        }
    };

    check(0, 0, 0, "Intel", "Bridge / Host");
    check(0, 1, 0, "QEMU", "Display / VGA");
    check(0, 2, 0, "Intel", "Network / Ethernet");
    check(0, 0x1f, 0, "Intel", "Bridge / ISA");
    check(0, 0x1f, 2, "Intel", "Mass Storage / SATA AHCI");
    check(0, 0x1f, 3, "Intel", "Serial Bus / SMBus");

    serial_println!("[TEST] pci_decode_ok");
}

/// PCI BAR デコードとサイズ測定のテスト (pci_bar_ok)
fn test_pci_bar(devices: &[drivers::pci::PciDevice]) {
    let mut ahci_has_mmio = false;

    for dev in devices {
        let bars = dev.read_bars();
        for (idx, bar) in bars.iter().enumerate() {
            let Some(bar) = bar else {
                continue;
            };
            match *bar {
                PciBar::Io { port, size } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: I/O  port={:#06x}, size={:#x}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        port,
                        size
                    );
                }
                PciBar::Memory32 {
                    addr,
                    size,
                    prefetchable,
                } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: MMIO32 addr={:#010x}, size={:#x}, prefetch={}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        addr,
                        size,
                        prefetchable
                    );
                    if dev.addr.bus == 0
                        && dev.addr.device == 0x1f
                        && dev.addr.function == 2
                        && addr != 0
                        && size > 0
                    {
                        ahci_has_mmio = true;
                    }
                }
                PciBar::Memory64 {
                    addr,
                    size,
                    prefetchable,
                } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: MMIO64 addr={:#018x}, size={:#x}, prefetch={}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        addr,
                        size,
                        prefetchable
                    );
                    if dev.addr.bus == 0
                        && dev.addr.device == 0x1f
                        && dev.addr.function == 2
                        && addr != 0
                        && size > 0
                    {
                        ahci_has_mmio = true;
                    }
                }
            }
        }
    }

    if !ahci_has_mmio {
        serial_println!("[ERROR] SATA AHCI (00:1f.2) did not report a valid MMIO BAR!");
        qemu_exit(1);
    }

    serial_println!("[TEST] pci_bar_ok");
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    SerialWriter::init();
    serial_println!("\n[BOOT] Seiji All-Rust Kernel starting...");

    arch::x86_64::gdt::init();
    arch::x86_64::idt::init();

    // SAFETY: ブートローダがメモリ上で書き換えた値をコンパイラ最適化をバイパスして直接読み取る
    let rev_supported = unsafe { core::ptr::read_volatile(&raw const BASE_REVISION[2]) == 0 };
    if !rev_supported {
        serial_println!("[ERROR] Limine base revision not supported!");
        qemu_exit(1);
    }

    let hhdm_offset = match HHDM_REQUEST.response() {
        Some(res) => res.offset,
        None => {
            serial_println!("[ERROR] HHDM response missing!");
            qemu_exit(1);
        }
    };
    serial_println!("[MM] HHDM offset: {:#x}", hhdm_offset);

    let memmap = match MEMMAP_REQUEST.response() {
        Some(res) => res,
        None => {
            serial_println!("[ERROR] Memmap response missing!");
            qemu_exit(1);
        }
    };

    // SAFETY: カーネル起動直後の単一コア環境で一度だけフレームアロケータを初期化する
    let mut frame_alloc = unsafe { BumpFrameAllocator::init(memmap.entries()) };
    let usable_mib = frame_alloc.total_usable_bytes() / (1024 * 1024);
    serial_println!("[MM] Usable physical memory: {} MiB", usable_mib);

    // 実際に 2 フレーム切り出してアドレスが進むことを検証
    match (frame_alloc.allocate_frame(), frame_alloc.allocate_frame()) {
        (Some(f1), Some(f2)) => {
            serial_println!(
                "[MM] Allocated frames: {:#x}, {:#x}",
                f1.start_address().as_u64(),
                f2.start_address().as_u64()
            );
            serial_println!("[TEST] memmap_ok");
        }
        _ => {
            serial_println!("[ERROR] Failed to allocate initial physical frames!");
            qemu_exit(1);
        }
    }

    // SAFETY: hhdm_offset は Limine ブートローダから提供された有効な物理メモリオフセットであり、
    // ここで唯一のアクティブな Level 4 ページテーブルへの可変参照を取得して OffsetPageTable を構築する。
    let l4_table = unsafe { paging::active_level_4_table(hhdm_offset) };
    let mut mapper = unsafe { OffsetPageTable::new(l4_table, hhdm_offset) };

    // 仮想アドレス空間に 1 MiB (256 ページ) のヒープ領域を動的にマッピング
    const HEAP_START: usize = 0xffff_a000_0000_0000;
    const HEAP_SIZE: usize = 1024 * 1024; // 1 MiB = 256 pages
    const HEAP_MAX_SIZE: usize = 4 * 1024 * 1024; // 動的拡張の上限 4 MiB
    const HEAP_PAGES: usize = HEAP_SIZE / (PAGE_SIZE as usize);

    for i in 0..HEAP_PAGES {
        let page_virt = VirtAddr((HEAP_START + i * (PAGE_SIZE as usize)) as u64);
        let frame = match frame_alloc.allocate_frame() {
            Some(f) => f,
            None => {
                serial_println!("[ERROR] Failed to allocate physical frame for heap page {}", i);
                qemu_exit(1);
            }
        };

        // SAFETY: page_virt は予約されたヒープ仮想アドレス空間内にあり、frame はフレームアロケータから
        // 切り出された未使用の物理フレームであるため、排他的にマッピングして問題ない。
        unsafe {
            if let Err(err) = mapper.map_to(
                page_virt,
                frame.start_address(),
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                &mut frame_alloc,
            ) {
                serial_println!("[ERROR] Failed to map heap page {}: {}", i, err);
                qemu_exit(1);
            }
        }
    }

    serial_println!(
        "[MM] Initializing heap at virt {:#x} (size {} KiB, {} pages)",
        HEAP_START,
        HEAP_SIZE / 1024,
        HEAP_PAGES
    );

    // SAFETY: HEAP_START から HEAP_SIZE (1 MiB, 256ページ) は直前に有効な物理フレームに
    // PRESENT | WRITABLE でマップされており、排他的なヒープメモリとして健全に初期化可能。
    unsafe {
        ALLOCATOR.init(HEAP_START, HEAP_SIZE);
    }
    serial_println!(
        "[MM] Heap free: {} bytes in {} block(s)",
        ALLOCATOR.free_bytes(),
        ALLOCATOR.block_count()
    );

    // Box の動作テスト
    let b = Box::new(0xdead_beef_cafe_babe_u64);
    if *b != 0xdead_beef_cafe_babe_u64 {
        serial_println!("[ERROR] Box value mismatch!");
        qemu_exit(1);
    }

    // Vec の動作テスト
    let mut v = Vec::new();
    for i in 0..10 {
        v.push(i);
    }
    if v.len() != 10 || v[9] != 9 {
        serial_println!("[ERROR] Vec length or element mismatch!");
        qemu_exit(1);
    }
    let sum: i32 = v.iter().sum();
    if sum != 45 {
        serial_println!("[ERROR] Vec sum mismatch!");
        qemu_exit(1);
    }

    serial_println!("[TEST] heap_ok");

    // 1 MiB 拡張ヒープの動作テスト (10,000 要素の Vec<u64> 確保: 80 KiB 以上を消費し旧 64 KiB 制限を超える)
    let mut large_vec: Vec<u64> = Vec::new();
    for i in 0..10_000u64 {
        large_vec.push(i * 3);
    }
    if large_vec.len() != 10_000 {
        serial_println!("[ERROR] Large Vec length mismatch!");
        qemu_exit(1);
    }
    for (i, &val) in large_vec.iter().enumerate() {
        if val != (i as u64) * 3 {
            serial_println!("[ERROR] Large Vec value mismatch at index {}", i);
            qemu_exit(1);
        }
    }
    serial_println!("[TEST] heap_1mib_ok");

    // 解放と再利用のテスト
    test_heap_free();

    // 隣接ブロックの結合テスト
    test_heap_coalesce();

    // アライメントと境界のテスト (固定 1 MiB 状態で 2 MiB 超過が null になることも検証)
    test_heap_align();

    // ヒープ動的拡張を有効化し、1 MiB を超える割り当てが成功することを検証
    // SAFETY: HEAP_START + HEAP_SIZE .. HEAP_START + HEAP_MAX_SIZE はヒープ用の予約済み未マップ空間。
    unsafe {
        ALLOCATOR.enable_grow(mapper, frame_alloc, HEAP_START + HEAP_MAX_SIZE);
    }
    test_heap_grow(HEAP_SIZE, HEAP_MAX_SIZE);

    // Breakpoint 例外 (#BP) のテスト: int3 で例外を発生させ、ハンドラから復帰することを確認
    // SAFETY: int3 generates a software breakpoint exception handled by IDT vector 3.
    unsafe {
        core::arch::asm!("int3");
    }
    serial_println!("[TEST] idt_ok");

    // PIC のテスト: リマップ後に全 IRQ がマスクされていること、set_mask が IMR に反映されることを確認
    pic::init();
    if pic::read_masks() != (0xFF, 0xFF) {
        let (m, s) = pic::read_masks();
        serial_println!("[ERROR] PIC masks after init: master={:#04x} slave={:#04x}", m, s);
        qemu_exit(1);
    }

    // IRQ0 (master) を unmask → bit0 がクリアされる
    pic::set_mask(0, false);
    if pic::read_masks() != (0xFE, 0xFF) {
        serial_println!("[ERROR] PIC unmask IRQ0 failed!");
        qemu_exit(1);
    }
    pic::set_mask(0, true);

    // IRQ8 (slave) を unmask → slave bit0 と master のカスケード (IRQ2) がクリアされる
    pic::set_mask(8, false);
    if pic::read_masks() != (0xFB, 0xFE) {
        serial_println!("[ERROR] PIC unmask IRQ8 failed!");
        qemu_exit(1);
    }
    pic::set_mask(8, true);
    pic::set_mask(2, true);

    if pic::read_masks() != (0xFF, 0xFF) {
        serial_println!("[ERROR] PIC masks not restored!");
        qemu_exit(1);
    }
    serial_println!("[TEST] pic_ok");

    // PIT ch0 を TICK_HZ で設定し、IRQ0 を unmask して割り込みを有効化する。
    // 順序: PIT 設定 → IRQ0 unmask → sti (ハンドラ・EOI は IDT 側で実装済み)
    pit::init(pit::TICK_HZ);
    pic::set_mask(0, false);
    interrupts::enable();
    serial_println!("[TIMER] PIT at {} Hz, IRQ0 unmasked, interrupts enabled", pit::TICK_HZ);

    // タイマーのテスト: tick が実際に進むことを確認する。
    // 割り込みが一切来ない故障時に無限ハングしないよう、待機ループには上限を設ける。
    let start_ticks = timer::ticks();
    let mut spins: u64 = 0;
    while timer::ticks().wrapping_sub(start_ticks) < TIMER_TEST_TICKS {
        if spins >= TIMER_TEST_MAX_SPINS {
            serial_println!(
                "[ERROR] Timer did not advance: start={}, now={}, expected +{} ticks",
                start_ticks,
                timer::ticks(),
                TIMER_TEST_TICKS
            );
            qemu_exit(1);
        }
        spins += 1;
        core::hint::spin_loop();
    }
    serial_println!(
        "[TIMER] ticks advanced: {} -> {} ({} spins)",
        start_ticks,
        timer::ticks(),
        spins
    );
    serial_println!("[TEST] timer_ok");

    // sleep_ms のテスト: hlt ベースの待機で、要求時間分の tick が経過していること、
    // および待機後も割り込みが有効なままであることを確認する。
    let sleep_start = timer::ticks();
    timer::sleep_ms(SLEEP_TEST_MS);
    let slept_ticks = timer::ticks().wrapping_sub(sleep_start);
    let min_ticks = SLEEP_TEST_MS * (pit::TICK_HZ as u64) / 1000;
    serial_println!(
        "[TIMER] sleep_ms({}) took {} ticks (min {})",
        SLEEP_TEST_MS,
        slept_ticks,
        min_ticks
    );
    if slept_ticks < min_ticks {
        serial_println!("[ERROR] sleep_ms returned too early!");
        qemu_exit(1);
    }
    if !interrupts::are_enabled() {
        serial_println!("[ERROR] Interrupts not restored after sleep_ms!");
        qemu_exit(1);
    }
    serial_println!("[TEST] sleep_ok");

    // 割り込み安全性のテスト: 割り込み有効下でのヒープ操作後も IF が保たれ、
    // without_interrupts 内では IF が 0 になり、抜けると元に戻ることを確認する。
    {
        let boxed = Box::new(42u32);
        if *boxed != 42 || !interrupts::are_enabled() {
            serial_println!("[ERROR] Heap operation changed the interrupt state!");
            qemu_exit(1);
        }
    }
    let inside = interrupts::without_interrupts(interrupts::are_enabled);
    if inside || !interrupts::are_enabled() {
        serial_println!(
            "[ERROR] without_interrupts misbehaved: inside={}, after={}",
            inside,
            interrupts::are_enabled()
        );
        qemu_exit(1);
    }
    serial_println!("[TEST] irq_safe_ok");

    ALLOCATOR
        .with_paging(|mapper, frame_alloc| {
            let test_frame = match frame_alloc.allocate_frame() {
                Some(f) => f,
                None => {
                    serial_println!("[ERROR] Failed to allocate test frame for paging!");
                    qemu_exit(1);
                }
            };

            let test_virt = VirtAddr(0xffff_9000_0000_0000);
            // SAFETY: test_frame は未割当の独立した物理フレームであり、0xffff_9000_0000_0000 は
            // 未使用の仮想アドレス領域であるため、マッピングを行っても既存のメモリ構造を破壊しない。
            unsafe {
                if let Err(err) = mapper.map_to(
                    test_virt,
                    test_frame.start_address(),
                    PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                    frame_alloc,
                ) {
                    serial_println!("[ERROR] Failed to map page: {}", err);
                    qemu_exit(1);
                }
            }

            if mapper.translate_addr(test_virt) != Some(test_frame.start_address()) {
                serial_println!("[ERROR] translate_addr mismatch!");
                qemu_exit(1);
            }

            let ptr = test_virt.as_u64() as *mut u64;
            const MAGIC: u64 = 0x1234_5678_9abc_def0;
            // SAFETY: 仮想アドレス test_virt は直前に有効な物理フレームにマップされており、
            // u64 アライメントを満たしているため volatile な読み書きが安全に行える。
            unsafe {
                core::ptr::write_volatile(ptr, MAGIC);
                let read_val = core::ptr::read_volatile(ptr);
                if read_val != MAGIC {
                    serial_println!(
                        "[ERROR] Paging test mismatch! Expected {:#x}, got {:#x}",
                        MAGIC,
                        read_val
                    );
                    qemu_exit(1);
                }
            }
            serial_println!("[TEST] paging_ok");
        })
        .unwrap_or_else(|| {
            serial_println!("[ERROR] Paging context missing!");
            qemu_exit(1);
        });

    // PCI バス列挙・デコード・BAR 測定テスト
    let pci_devices = test_pci_scan();
    test_pci_decode(&pci_devices);
    test_pci_bar(&pci_devices);

    // 情報ログ: 割り込み有効のままシステム全体が継続動作したことの確認
    serial_println!("[TIMER] total ticks at exit: {}", timer::ticks());

    serial_println!("KERNEL_BOOT_OK");
    qemu_exit(0);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    qemu_exit(1);
}
