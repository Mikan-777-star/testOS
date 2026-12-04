//! Global Descriptor Table (GDT) and Task State Segment (TSS) for x86_64.

use core::arch::asm;

/// GDT segment selector constants.
#[allow(dead_code)]
pub const NULL_SELECTOR: u16 = 0x00;
pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
#[allow(dead_code)]
pub const USER_DATA_SELECTOR: u16 = 0x18;
#[allow(dead_code)]
pub const USER_CODE_SELECTOR: u16 = 0x20;
pub const TSS_SELECTOR: u16 = 0x28;

/// Dedicated stack size for Double Fault handler (16 KiB).
pub const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

#[repr(align(16))]
struct Stack(#[allow(dead_code)] [u8; DOUBLE_FAULT_STACK_SIZE]);

/// Statically allocated stack for handling Double Fault exceptions.
static mut DOUBLE_FAULT_STACK: Stack = Stack([0; DOUBLE_FAULT_STACK_SIZE]);

/// Task State Segment (TSS) for 64-bit mode.
#[repr(C, packed)]
pub struct TaskStateSegment {
    reserved_1: u32,
    /// Privilege Stack Table (RSP0, RSP1, RSP2).
    pub rsp: [u64; 3],
    reserved_2: u64,
    /// Interrupt Stack Table (IST1 through IST7).
    pub ist: [u64; 7],
    reserved_3: u64,
    reserved_4: u16,
    /// I/O Map Base Address.
    pub iomap_base: u16,
}

impl TaskStateSegment {
    /// Creates a zeroed Task State Segment.
    pub const fn zero() -> Self {
        Self {
            reserved_1: 0,
            rsp: [0; 3],
            reserved_2: 0,
            ist: [0; 7],
            reserved_3: 0,
            reserved_4: 0,
            iomap_base: core::mem::size_of::<Self>() as u16,
        }
    }
}

/// GDT pointer structure loaded into GDTR register (`lgdt`).
#[repr(C, packed)]
pub struct DescriptorTablePointer {
    pub limit: u16,
    pub base: u64,
}

/// Global Descriptor Table entries:
/// - 0x00: Null Descriptor
/// - 0x08: Kernel Code (64-bit, Ring 0, RX)
/// - 0x10: Kernel Data (Ring 0, RW)
/// - 0x18: User Data (Ring 3, RW)
/// - 0x20: User Code (64-bit, Ring 3, RX)
/// - 0x28: TSS Descriptor Low (16 bytes, fills 0x28 and 0x30)
/// - 0x30: TSS Descriptor High
static mut GDT: [u64; 7] = [
    // 0x00: Null Descriptor
    0x0000_0000_0000_0000,
    // 0x08: Kernel Code (64-bit, Ring 0, RX)
    0x00af_9a00_0000_ffff,
    // 0x10: Kernel Data (Ring 0, RW)
    0x00cf_9200_0000_ffff,
    // 0x18: User Data (Ring 3, RW)
    0x00cf_f200_0000_ffff,
    // 0x20: User Code (64-bit, Ring 3, RX)
    0x00af_fa00_0000_ffff,
    // 0x28: TSS Descriptor Low (configured at runtime in init())
    0x0000_0000_0000_0000,
    // 0x30: TSS Descriptor High (configured at runtime in init())
    0x0000_0000_0000_0000,
];

/// Statically allocated Task State Segment.
static mut TSS: TaskStateSegment = TaskStateSegment::zero();

/// Initializes the 64-bit Global Descriptor Table and Task State Segment.
///
/// Sets up:
/// - Dedicated 16 KiB Double Fault stack in `ist[0]` (IST1).
/// - 16-byte TSS descriptor in GDT entries 5 & 6 (selector 0x28).
/// - Loads GDTR via `lgdt`.
/// - Reloads `cs` with selector `0x08` via far return (`retfq`).
/// - Reloads `ds`, `es`, `ss`, `fs`, `gs` with selector `0x10`.
/// - Loads TR with selector `0x28` via `ltr`.
pub fn init() {
    let stack_start = core::ptr::addr_of!(DOUBLE_FAULT_STACK) as u64;
    let stack_top = stack_start + DOUBLE_FAULT_STACK_SIZE as u64;

    // SAFETY: Single-threaded boot phase with exclusive access to static structures.
    // DOUBLE_FAULT_STACK is aligned to 16 bytes and 16 KiB in length.
    // GDT and TSS are statically allocated and remain valid for the entire kernel lifetime.
    unsafe {
        TSS.ist[0] = stack_top;

        let tss_base = core::ptr::addr_of!(TSS) as u64;
        let tss_limit = (core::mem::size_of::<TaskStateSegment>() - 1) as u64;

        // 64-bit TSS descriptor occupies 16 bytes (two 8-byte GDT entries).
        // Low 64 bits:
        // - limit [0..15]    = bits 0..15
        // - base [0..23]     = bits 16..39
        // - type (0b1001)    = bits 40..43 (64-bit TSS available)
        // - S (0)            = bit 44      (system segment)
        // - DPL (0b00)       = bits 45..46
        // - P (1)            = bit 47      (present)
        // - limit [16..19]   = bits 48..51
        // - flags (G=0,AVL=0)= bits 52..55
        // - base [24..31]    = bits 56..63
        let tss_low = (tss_limit & 0xffff)
            | ((tss_base & 0x00ff_ffff) << 16)
            | (0x89 << 40)
            | (((tss_limit >> 16) & 0x0f) << 48)
            | (((tss_base >> 24) & 0xff) << 56);

        // High 64 bits:
        // - base [32..63]    = bits 0..31 (bits 64..95 of 128-bit descriptor)
        // - reserved (0)     = bits 32..63 (bits 96..127 of 128-bit descriptor)
        let tss_high = tss_base >> 32;

        GDT[5] = tss_low;
        GDT[6] = tss_high;

        let gdt_ptr = DescriptorTablePointer {
            limit: (core::mem::size_of::<[u64; 7]>() - 1) as u16,
            base: core::ptr::addr_of!(GDT) as u64,
        };

        // SAFETY: Loading a valid GDT with 64-bit code, data, and TSS descriptors.
        asm!(
            "lgdt [{}]",
            in(reg) &gdt_ptr,
            options(readonly, nostack, preserves_flags),
        );

        // SAFETY: Far return to reload CS register with KERNEL_CODE_SELECTOR (0x08).
        // Pushes the code selector and the return RIP, then executes retfq.
        asm!(
            "push {sel}",
            "lea {tmp}, [2f + rip]",
            "push {tmp}",
            "retfq",
            "2:",
            sel = in(reg) KERNEL_CODE_SELECTOR as u64,
            tmp = out(reg) _,
            options(preserves_flags),
        );

        // SAFETY: Reload data segment registers (DS, ES, SS, FS, GS) with KERNEL_DATA_SELECTOR (0x10).
        asm!(
            "mov ds, {sel:x}",
            "mov es, {sel:x}",
            "mov ss, {sel:x}",
            "mov fs, {sel:x}",
            "mov gs, {sel:x}",
            sel = in(reg) KERNEL_DATA_SELECTOR,
            options(nomem, nostack, preserves_flags),
        );

        // SAFETY: Load Task Register (TR) with TSS_SELECTOR (0x28).
        // The TSS descriptor is configured in GDT[5..6] with valid base and limit.
        asm!(
            "ltr {sel:x}",
            sel = in(reg) TSS_SELECTOR,
            options(nomem, nostack, preserves_flags),
        );
    }
}
