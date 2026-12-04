//! CPU・割り込み・タイマー・ページング関連テスト (idt_ok, pic_ok, timer_ok, sleep_ok, irq_safe_ok, paging_ok)

use crate::arch::x86_64::qemu::qemu_exit;
use crate::arch::x86_64::{interrupts, pic, pit, timer};
use crate::mm::frame::FrameAllocator;
use crate::mm::paging::{PageTableFlags, VirtAddr};
use crate::{serial_println, ALLOCATOR};
use alloc::boxed::Box;

const TIMER_TEST_TICKS: u64 = 5;
const TIMER_TEST_MAX_SPINS: u64 = 500_000_000;
const SLEEP_TEST_MS: u64 = 50;

pub fn run_all() {
    test_idt();
    test_pic();
    test_timer_and_sleep();
    test_irq_safe();
    test_paging();
}

fn test_idt() {
    // SAFETY: int3 generates a software breakpoint exception handled by IDT vector 3.
    unsafe {
        core::arch::asm!("int3");
    }
    serial_println!("[TEST] idt_ok");
}

fn test_pic() {
    pic::init();
    if pic::read_masks() != (0xFF, 0xFF) {
        let (m, s) = pic::read_masks();
        serial_println!(
            "[ERROR] PIC masks after init: master={:#04x} slave={:#04x}",
            m,
            s
        );
        qemu_exit(1);
    }

    pic::set_mask(0, false);
    if pic::read_masks() != (0xFE, 0xFF) {
        serial_println!("[ERROR] PIC unmask IRQ0 failed!");
        qemu_exit(1);
    }
    pic::set_mask(0, true);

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
}

fn test_timer_and_sleep() {
    pit::init(pit::TICK_HZ);
    pic::set_mask(0, false);
    interrupts::enable();
    serial_println!(
        "[TIMER] PIT at {} Hz, IRQ0 unmasked, interrupts enabled",
        pit::TICK_HZ
    );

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
}

fn test_irq_safe() {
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
}

fn test_paging() {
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
}
