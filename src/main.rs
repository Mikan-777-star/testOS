#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod limine_raw;
mod mm;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use limine_raw::{HhdmRequest, MemmapRequest};
use mm::frame::{BumpFrameAllocator, FrameAllocator, PAGE_SIZE};
use mm::heap::LockedBumpHeap;
use mm::paging::{self, OffsetPageTable, PageTableFlags, VirtAddr};

#[global_allocator]
static ALLOCATOR: LockedBumpHeap = LockedBumpHeap::empty();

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

#[inline]
unsafe fn outb(port: u16, val: u8) {
    asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
}

#[inline]
unsafe fn inb(port: u16) -> u8 {
    let val: u8;
    asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
    val
}

pub struct SerialWriter;

impl SerialWriter {
    pub fn init() {
        // SAFETY: COM1 (0x3F8) の標準 UART レジスタ初期化
        unsafe {
            outb(0x3F8 + 1, 0x00);
            outb(0x3F8 + 3, 0x80);
            outb(0x3F8 + 0, 0x03);
            outb(0x3F8 + 1, 0x00);
            outb(0x3F8 + 3, 0x03);
            outb(0x3F8 + 2, 0xC7);
        }
    }

    pub fn write_byte(b: u8) {
        // SAFETY: COM1 送信バッファ空き確認後の 1 バイト送信
        unsafe {
            while (inb(0x3F8 + 5) & 0x20) == 0 {}
            outb(0x3F8, b);
        }
    }
}

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                Self::write_byte(b'\r');
            }
            Self::write_byte(b);
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! serial_println {
    () => {
        $crate::serial_println!("");
    };
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!($crate::SerialWriter, $($arg)*);
    }};
}

pub fn qemu_exit(code: u8) -> ! {
    // SAFETY: QEMU isa-debug-exit I/O ポート (0xF4) への終了コード書き込み
    unsafe {
        outb(0xF4, code);
    }
    loop {
        // SAFETY: CPU 停止命令
        unsafe { asm!("hlt"); }
    }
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

    serial_println!("KERNEL_BOOT_OK");
    qemu_exit(0);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    qemu_exit(1);
}
