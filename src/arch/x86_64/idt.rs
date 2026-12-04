//! Interrupt Descriptor Table (IDT) and exception handling for x86_64.

use core::arch::{asm, global_asm};
use super::gdt::KERNEL_CODE_SELECTOR;
use super::{pic, timer};

/// An entry in the 64-bit Interrupt Descriptor Table (16 bytes).
#[derive(Copy, Clone)]
#[repr(C, packed)]
pub struct IdtEntry {
    pub offset_low: u16,
    pub selector: u16,
    pub ist: u8,
    pub type_attributes: u8,
    pub offset_middle: u16,
    pub offset_high: u32,
    pub reserved: u32,
}

impl IdtEntry {
    /// Creates a missing (zeroed) IDT entry.
    pub const fn missing() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attributes: 0,
            offset_middle: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    /// Sets the interrupt handler address, privilege level, and IST stack index.
    pub fn set_handler(&mut self, handler: usize, dpl: u8, ist_index: u8) {
        self.offset_low = handler as u16;
        self.selector = KERNEL_CODE_SELECTOR;
        self.ist = ist_index & 0x7;
        // Present (bit 7 = 1), DPL (bits 5..6), Gate Type 0xE (64-bit Interrupt Gate)
        self.type_attributes = 0x8E | ((dpl & 0x3) << 5);
        self.offset_middle = (handler >> 16) as u16;
        self.offset_high = (handler >> 32) as u32;
        self.reserved = 0;
    }
}

/// The 256-entry Interrupt Descriptor Table for x86_64.
#[repr(C, packed)]
pub struct InterruptDescriptorTable {
    pub entries: [IdtEntry; 256],
}

impl InterruptDescriptorTable {
    /// Creates an empty (uninitialized) IDT with all entries marked missing.
    pub const fn new() -> Self {
        Self {
            entries: [IdtEntry::missing(); 256],
        }
    }
}

/// IDTR pointer structure loaded via `lidt`.
#[repr(C, packed)]
pub struct IdtPointer {
    pub limit: u16,
    pub base: u64,
}

/// The complete interrupt stack frame passed to `exception_handler`.
///
/// Layout in memory (low address to high address):
/// - General-purpose registers pushed by `interrupt_common` (RAX through R15)
/// - Vector number and error code pushed by the ISR stub
/// - Hardware CPU-pushed interrupt frame (RIP, CS, RFLAGS, RSP, SS)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct InterruptStackFrame {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,

    pub vector: u64,
    pub error_code: u64,

    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

fn dump_stack_frame(frame: &InterruptStackFrame) {
    crate::serial_println!("--- Register Dump ---");
    crate::serial_println!("Vector:     {:#04x} ({})", frame.vector, frame.vector);
    crate::serial_println!("Error Code: {:#018x}", frame.error_code);
    crate::serial_println!("RIP:        {:#018x}", frame.rip);
    crate::serial_println!("CS:         {:#06x}", frame.cs);
    crate::serial_println!("RFLAGS:     {:#018x}", frame.rflags);
    crate::serial_println!("RSP:        {:#018x}", frame.rsp);
    crate::serial_println!("SS:         {:#06x}", frame.ss);
    crate::serial_println!("RAX: {:#018x}  RBX: {:#018x}", frame.rax, frame.rbx);
    crate::serial_println!("RCX: {:#018x}  RDX: {:#018x}", frame.rcx, frame.rdx);
    crate::serial_println!("RSI: {:#018x}  RDI: {:#018x}", frame.rsi, frame.rdi);
    crate::serial_println!("RBP: {:#018x}  R8:  {:#018x}", frame.rbp, frame.r8);
    crate::serial_println!("R9:  {:#018x}  R10: {:#018x}", frame.r9, frame.r10);
    crate::serial_println!("R11: {:#018x}  R12: {:#018x}", frame.r11, frame.r12);
    crate::serial_println!("R13: {:#018x}  R14: {:#018x}", frame.r13, frame.r14);
    crate::serial_println!("R15: {:#018x}", frame.r15);
}

/// Reports an exception/IRQ without a handler, dumps registers and terminates QEMU.
fn unhandled(frame: &InterruptStackFrame) -> ! {
    crate::serial_println!(
        "[EXCEPTION] Unhandled Exception: vector {:#04x} ({}), error_code: {:#018x}, RIP: {:#018x}",
        frame.vector,
        frame.vector,
        frame.error_code,
        frame.rip
    );
    dump_stack_frame(frame);
    crate::qemu_exit(1);
}

// ---------------------------------------------------------------------------
// Rust Common Exception Dispatcher
// ---------------------------------------------------------------------------

/// Common exception dispatcher called by assembly stub `interrupt_common`.
#[no_mangle]
pub extern "C" fn exception_handler(frame: &InterruptStackFrame) {
    match frame.vector {
        // Vector 3: Breakpoint (#BP)
        3 => {
            crate::serial_println!("[EXCEPTION] Breakpoint at RIP: {:#018x}", frame.rip);
            // Normal return to resume execution after INT3
        }

        // Vector 8: Double Fault (#DF)
        8 => {
            crate::serial_println!("[EXCEPTION] Double Fault (#DF)");
            dump_stack_frame(frame);
            crate::qemu_exit(1);
        }

        // Vector 14: Page Fault (#PF)
        14 => {
            let cr2: u64;
            // SAFETY: Reading CR2 control register to obtain the faulting virtual address.
            unsafe {
                asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack, preserves_flags));
            }
            crate::serial_println!(
                "[EXCEPTION] Page Fault (#PF) at virtual address {:#018x}, error_code: {:#018x}, RIP: {:#018x}",
                cr2,
                frame.error_code,
                frame.rip
            );
            dump_stack_frame(frame);
            crate::qemu_exit(1);
        }

        // Vector 32: IRQ0 (PIT timer). Send EOI before preemptive task switch so ticks continue.
        32 => {
            timer::on_tick();
            pic::send_eoi(0);
            crate::task::scheduler::on_timer_tick();
        }

        // Vector 39: IRQ7 (master). Spurious interrupts are ignored without EOI.
        39 => {
            if !pic::handle_spurious(7) {
                unhandled(frame);
            }
        }

        // Vector 47: IRQ15 (slave). Spurious interrupts only need EOI on the master.
        47 => {
            if !pic::handle_spurious(15) {
                unhandled(frame);
            }
        }

        // Other exceptions (0..31), IRQs without a handler and undefined vectors
        _ => unhandled(frame),
    }
}

// ---------------------------------------------------------------------------
// Assembly Interrupt Service Routine Stubs
// ---------------------------------------------------------------------------

global_asm!(
    r#"
.section .text
.code64

// Vector 0: Divide Error
.global isr_0
isr_0:
    push 0
    push 0
    jmp interrupt_common

// Vector 1: Debug
.global isr_1
isr_1:
    push 0
    push 1
    jmp interrupt_common

// Vector 2: NMI
.global isr_2
isr_2:
    push 0
    push 2
    jmp interrupt_common

// Vector 3: Breakpoint (#BP)
.global isr_3
isr_3:
    push 0
    push 3
    jmp interrupt_common

// Vector 4: Overflow
.global isr_4
isr_4:
    push 0
    push 4
    jmp interrupt_common

// Vector 5: BOUND Range Exceeded
.global isr_5
isr_5:
    push 0
    push 5
    jmp interrupt_common

// Vector 6: Invalid Opcode
.global isr_6
isr_6:
    push 0
    push 6
    jmp interrupt_common

// Vector 7: Device Not Available
.global isr_7
isr_7:
    push 0
    push 7
    jmp interrupt_common

// Vector 8: Double Fault (#DF) - CPU pushes error code
.global isr_8
isr_8:
    push 8
    jmp interrupt_common

// Vector 9: Coprocessor Segment Overrun
.global isr_9
isr_9:
    push 0
    push 9
    jmp interrupt_common

// Vector 10: Invalid TSS (#TS) - CPU pushes error code
.global isr_10
isr_10:
    push 10
    jmp interrupt_common

// Vector 11: Segment Not Present (#NP) - CPU pushes error code
.global isr_11
isr_11:
    push 11
    jmp interrupt_common

// Vector 12: Stack-Segment Fault (#SS) - CPU pushes error code
.global isr_12
isr_12:
    push 12
    jmp interrupt_common

// Vector 13: General Protection Fault (#GP) - CPU pushes error code
.global isr_13
isr_13:
    push 13
    jmp interrupt_common

// Vector 14: Page Fault (#PF) - CPU pushes error code
.global isr_14
isr_14:
    push 14
    jmp interrupt_common

// Vector 15: Reserved
.global isr_15
isr_15:
    push 0
    push 15
    jmp interrupt_common

// Vector 16: x87 FPU Floating-Point Error
.global isr_16
isr_16:
    push 0
    push 16
    jmp interrupt_common

// Vector 17: Alignment Check (#AC) - CPU pushes error code
.global isr_17
isr_17:
    push 17
    jmp interrupt_common

// Vector 18: Machine Check (#MC)
.global isr_18
isr_18:
    push 0
    push 18
    jmp interrupt_common

// Vector 19: SIMD Floating-Point Exception
.global isr_19
isr_19:
    push 0
    push 19
    jmp interrupt_common

// Vector 20: Virtualization Exception
.global isr_20
isr_20:
    push 0
    push 20
    jmp interrupt_common

// Vector 21: Control Protection Exception - CPU pushes error code
.global isr_21
isr_21:
    push 21
    jmp interrupt_common

// Vector 22..28: Reserved
.global isr_22
isr_22:
    push 0
    push 22
    jmp interrupt_common

.global isr_23
isr_23:
    push 0
    push 23
    jmp interrupt_common

.global isr_24
isr_24:
    push 0
    push 24
    jmp interrupt_common

.global isr_25
isr_25:
    push 0
    push 25
    jmp interrupt_common

.global isr_26
isr_26:
    push 0
    push 26
    jmp interrupt_common

.global isr_27
isr_27:
    push 0
    push 27
    jmp interrupt_common

.global isr_28
isr_28:
    push 0
    push 28
    jmp interrupt_common

// Vector 29: VMM Communication Exception - CPU pushes error code
.global isr_29
isr_29:
    push 29
    jmp interrupt_common

// Vector 30: Security Exception - CPU pushes error code
.global isr_30
isr_30:
    push 30
    jmp interrupt_common

// Vector 31: Reserved
.global isr_31
isr_31:
    push 0
    push 31
    jmp interrupt_common

// Hardware IRQ stubs (PIC-remapped vectors 32..47).
// IRQs never push an error code, so a dummy 0 is pushed to keep the frame layout uniform.
.macro irq_stub vec
.global irq_\vec
irq_\vec:
    push 0
    push \vec
    jmp interrupt_common
.endm

irq_stub 32
irq_stub 33
irq_stub 34
irq_stub 35
irq_stub 36
irq_stub 37
irq_stub 38
irq_stub 39
irq_stub 40
irq_stub 41
irq_stub 42
irq_stub 43
irq_stub 44
irq_stub 45
irq_stub 46
irq_stub 47

// Default stub for unexpected interrupt vectors
.global isr_default
isr_default:
    push 0
    push 255
    jmp interrupt_common

// Common assembly routine saving all general-purpose registers
interrupt_common:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rbp
    push rdi
    push rsi
    push rdx
    push rcx
    push rbx
    push rax

    // Pass pointer to InterruptStackFrame as first argument (RDI)
    mov rdi, rsp
    cld
    call exception_handler

    // Restore general-purpose registers
    pop rax
    pop rbx
    pop rcx
    pop rdx
    pop rsi
    pop rdi
    pop rbp
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15

    // Pop error code and vector number
    add rsp, 16

    iretq

.section .rodata
.global isr_stub_table
isr_stub_table:
    .quad isr_0
    .quad isr_1
    .quad isr_2
    .quad isr_3
    .quad isr_4
    .quad isr_5
    .quad isr_6
    .quad isr_7
    .quad isr_8
    .quad isr_9
    .quad isr_10
    .quad isr_11
    .quad isr_12
    .quad isr_13
    .quad isr_14
    .quad isr_15
    .quad isr_16
    .quad isr_17
    .quad isr_18
    .quad isr_19
    .quad isr_20
    .quad isr_21
    .quad isr_22
    .quad isr_23
    .quad isr_24
    .quad isr_25
    .quad isr_26
    .quad isr_27
    .quad isr_28
    .quad isr_29
    .quad isr_30
    .quad isr_31

.global irq_stub_table
irq_stub_table:
    .quad irq_32
    .quad irq_33
    .quad irq_34
    .quad irq_35
    .quad irq_36
    .quad irq_37
    .quad irq_38
    .quad irq_39
    .quad irq_40
    .quad irq_41
    .quad irq_42
    .quad irq_43
    .quad irq_44
    .quad irq_45
    .quad irq_46
    .quad irq_47
"#
);

extern "C" {
    static isr_stub_table: [usize; 32];
    static irq_stub_table: [usize; 16];
    fn isr_default();
}

/// Statically allocated Interrupt Descriptor Table (256 entries).
static mut IDT: InterruptDescriptorTable = InterruptDescriptorTable::new();

/// Initializes and loads the 256-entry Interrupt Descriptor Table.
///
/// Sets up:
/// - Handlers for exception vectors 0..31 from `isr_stub_table`.
/// - Vector 3 (#BP) with DPL = 3 for breakpoint trap from user and kernel space.
/// - Vector 8 (#DF) with `ist = 1` pointing to the dedicated Double Fault stack in TSS.
/// - Handlers for hardware IRQ vectors 32..47 from `irq_stub_table`.
/// - Vectors 48..255 with `isr_default`.
/// - Loads IDTR via `lidt`.
pub fn init() {
    // SAFETY: Single-threaded boot phase with exclusive access to static IDT.
    // All ISR/IRQ handlers and stubs are valid code addresses defined in the kernel image.
    // Vector 8 points to IST1 which is backed by the 16 KiB Double Fault stack in GDT/TSS.
    unsafe {
        for i in 0..32 {
            let handler = isr_stub_table[i];
            let dpl = if i == 3 { 3 } else { 0 };
            let ist = if i == 8 { 1 } else { 0 };
            IDT.entries[i].set_handler(handler, dpl, ist);
        }

        for i in 0..16 {
            IDT.entries[32 + i].set_handler(irq_stub_table[i], 0, 0);
        }

        let default_handler = isr_default as *const () as usize;
        for i in 48..256 {
            IDT.entries[i].set_handler(default_handler, 0, 0);
        }

        let idt_ptr = IdtPointer {
            limit: (core::mem::size_of::<InterruptDescriptorTable>() - 1) as u16,
            base: core::ptr::addr_of!(IDT) as u64,
        };

        // SAFETY: Loading a valid 256-entry IDT into CPU's IDTR register via lidt.
        asm!(
            "lidt [{}]",
            in(reg) &idt_ptr,
            options(readonly, nostack, preserves_flags),
        );
    }
}
