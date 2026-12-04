//! COM1 (0x3F8) serial port writer and `serial_println!` macro.

use super::port::{inb, outb};
use core::fmt::{self, Write};

const COM1: u16 = 0x3F8;

pub struct SerialWriter;

impl SerialWriter {
    /// Initializes COM1: 115200 baud, 8N1, FIFO enabled, interrupts disabled.
    pub fn init() {
        // SAFETY: Standard 16550 UART register initialization sequence on COM1.
        unsafe {
            outb(COM1 + 1, 0x00); // Disable all interrupts
            outb(COM1 + 3, 0x80); // Enable DLAB
            outb(COM1, 0x03); // Divisor low (115200 baud)
            outb(COM1 + 1, 0x00); // Divisor high
            outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit
            outb(COM1 + 2, 0xC7); // Enable FIFO, clear, 14-byte threshold
        }
    }

    /// Sends one byte, busy-waiting until the transmit buffer is empty.
    pub fn write_byte(b: u8) {
        // SAFETY: Polls the COM1 line status register, then writes to the COM1 data register.
        unsafe {
            while (inb(COM1 + 5) & 0x20) == 0 {}
            outb(COM1, b);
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
        let _ = writeln!($crate::arch::x86_64::serial::SerialWriter, $($arg)*);
    }};
}
