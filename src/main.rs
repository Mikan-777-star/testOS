#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod limine_raw;
mod mm;

use alloc::boxed::Box;
use alloc::vec::Vec;
use arch::x86_64::qemu::qemu_exit;
use arch::x86_64::serial::SerialWriter;
use arch::x86_64::{interrupts, pic, pit, timer};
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

/// timer_ok テストで待機する tick 数 (100 Hz で約 50 ms)
const TIMER_TEST_TICKS: u64 = 5;
/// タイマー故障時に無限ハングしないための待機ループ上限
const TIMER_TEST_MAX_SPINS: u64 = 500_000_000;
/// sleep_ok テストで眠る時間 (ms)。100 Hz なら 5 tick 以上進むはず
const SLEEP_TEST_MS: u64 = 50;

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
            &mut frame_alloc,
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
