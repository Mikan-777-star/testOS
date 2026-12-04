//! QEMU `isa-debug-exit` device support.

use super::port::outb;
use core::arch::asm;

/// Writes `code` to the QEMU isa-debug-exit port (0xF4) and halts forever.
pub fn qemu_exit(code: u8) -> ! {
    // SAFETY: Port 0xF4 is the QEMU isa-debug-exit device; writing terminates the VM.
    unsafe {
        outb(0xF4, code);
    }
    loop {
        // SAFETY: `hlt` only stops the CPU until the next interrupt; no memory is touched.
        unsafe {
            asm!("hlt", options(nomem, nostack));
        }
    }
}
