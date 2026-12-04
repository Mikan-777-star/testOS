#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod drivers;
mod limine_raw;
mod mm;
mod task;
mod tests;

use arch::x86_64::qemu::qemu_exit;
use arch::x86_64::serial::SerialWriter;
use arch::x86_64::timer;
use core::panic::PanicInfo;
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

    const HEAP_START: usize = 0xffff_a000_0000_0000;
    const HEAP_SIZE: usize = 1024 * 1024;
    const HEAP_MAX_SIZE: usize = 4 * 1024 * 1024;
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

        // SAFETY: page_virt は予約されたヒープ仮想アドレス空間内にあり、frame は未使用の物理フレーム。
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

    // SAFETY: HEAP_START から HEAP_SIZE (1 MiB) は直前にマップ済みで排他的なヒープメモリ。
    unsafe {
        ALLOCATOR.init(HEAP_START, HEAP_SIZE);
    }
    serial_println!(
        "[MM] Heap free: {} bytes in {} block(s)",
        ALLOCATOR.free_bytes(),
        ALLOCATOR.block_count()
    );

    tests::heap::run_fixed_heap_tests();

    // SAFETY: HEAP_START + HEAP_SIZE .. HEAP_START + HEAP_MAX_SIZE はヒープ用の予約済み未マップ空間。
    unsafe {
        ALLOCATOR.enable_grow(mapper, frame_alloc, HEAP_START + HEAP_MAX_SIZE);
    }
    tests::heap::run_grow_test(HEAP_SIZE, HEAP_MAX_SIZE);

    tests::run_post_boot_tests();

    serial_println!("[TIMER] total ticks at exit: {}", timer::ticks());
    serial_println!("KERNEL_BOOT_OK");
    qemu_exit(0);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    qemu_exit(1);
}
