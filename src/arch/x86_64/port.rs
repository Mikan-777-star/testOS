//! x86 I/O port access primitives.

use core::arch::asm;

/// Writes a byte to the given I/O port.
///
/// # Safety
/// Writing to an arbitrary I/O port can have hardware side effects.
/// The caller must ensure `port` is a valid device register and `val` is valid for it.
#[inline]
pub unsafe fn outb(port: u16, val: u8) {
    // SAFETY: `out` only touches the I/O port; no memory or stack is accessed.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
    }
}

/// Reads a byte from the given I/O port.
///
/// # Safety
/// Reading from an arbitrary I/O port can have hardware side effects.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let val: u8;
    // SAFETY: `in` only touches the I/O port; no memory or stack is accessed.
    unsafe {
        asm!("in al, dx", out("al") val, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    val
}

/// Writes a 32-bit doubleword to the given I/O port.
///
/// # Safety
/// Writing to an arbitrary I/O port can have hardware side effects.
/// The caller must ensure `port` is a valid device register and `val` is valid for it.
#[inline]
pub unsafe fn outl(port: u16, val: u32) {
    // SAFETY: `out` only touches the I/O port; no memory or stack is accessed.
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") val, options(nomem, nostack, preserves_flags));
    }
}

/// Reads a 32-bit doubleword from the given I/O port.
///
/// # Safety
/// Reading from an arbitrary I/O port can have hardware side effects.
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let val: u32;
    // SAFETY: `in` only touches the I/O port; no memory or stack is accessed.
    unsafe {
        asm!("in eax, dx", out("eax") val, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    val
}

/// Waits a very small amount of time by writing to the unused port 0x80.
///
/// Used between PIC initialization command words on legacy hardware.
#[allow(dead_code)]
#[inline]
pub fn io_wait() {
    // SAFETY: Port 0x80 is the legacy POST diagnostic port; writing to it has no side effects.
    unsafe {
        outb(0x80, 0);
    }
}
