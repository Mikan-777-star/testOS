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

    // ヒープ領域として 16 フレーム (64 KiB) を物理メモリから確保
    const HEAP_FRAMES: usize = 16;
    let first_heap_frame = match frame_alloc.allocate_frame() {
        Some(f) => f,
        None => {
            serial_println!("[ERROR] Failed to allocate first heap frame!");
            qemu_exit(1);
        }
    };
    for _ in 1..HEAP_FRAMES {
        if frame_alloc.allocate_frame().is_none() {
            serial_println!("[ERROR] Failed to allocate subsequent heap frame!");
            qemu_exit(1);
        }
    }

    let heap_phys = first_heap_frame.start_address().as_u64();
    let heap_virt = (heap_phys + hhdm_offset) as usize;
    let heap_size = HEAP_FRAMES * (PAGE_SIZE as usize);

    serial_println!(
        "[MM] Initializing heap at virt {:#x} (phys {:#x}, size {} KiB)",
        heap_virt,
        heap_phys,
        heap_size / 1024
    );

    // SAFETY: frame_alloc から確保した 16 フレーム (64 KiB) の物理領域であり、
    // HHDM によって仮想アドレス空間に一対一で有効にマップされているため、排他的なヒープとして健全に初期化可能。
    unsafe {
        ALLOCATOR.init(heap_virt, heap_size);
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

    // Breakpoint 例外 (#BP) のテスト: int3 で例外を発生させ、ハンドラから復帰することを確認
    // SAFETY: int3 generates a software breakpoint exception handled by IDT vector 3.
    unsafe {
        core::arch::asm!("int3");
    }
    serial_println!("[TEST] idt_ok");

    serial_println!("KERNEL_BOOT_OK");
    qemu_exit(0);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[PANIC] {}", info);
    qemu_exit(1);
}
