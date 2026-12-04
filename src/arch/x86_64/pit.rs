//! Legacy 8253/8254 Programmable Interval Timer (channel 0) driver.

use super::port::outb;

/// PIT input clock frequency in Hz.
const PIT_INPUT_HZ: u32 = 1_193_182;

const PIT_COMMAND: u16 = 0x43;
const PIT_CHANNEL0_DATA: u16 = 0x40;

/// Command: channel 0, access lobyte/hibyte, mode 2 (rate generator), binary counting.
const CMD_CH0_LOHI_MODE2_BINARY: u8 = 0x34;

/// Default timer interrupt frequency (ticks per second).
pub const TICK_HZ: u32 = 100;

/// Computes the 16-bit reload value for the requested frequency.
///
/// The result is clamped to `2..=65535`: 0 means 65536 in hardware and 1 is
/// not a valid reload value in mode 2.
const fn divisor_for(hz: u32) -> u16 {
    if hz == 0 {
        return u16::MAX;
    }
    let div = PIT_INPUT_HZ / hz;
    if div < 2 {
        2
    } else if div > u16::MAX as u32 {
        u16::MAX
    } else {
        div as u16
    }
}

/// Programs channel 0 as a rate generator firing at approximately `hz`.
///
/// IRQ0 stays masked at the PIC until explicitly unmasked by the caller.
pub fn init(hz: u32) {
    let divisor = divisor_for(hz);

    // SAFETY: Standard 8254 programming sequence: one command byte to port 0x43,
    // then the reload value (low byte, high byte) to channel 0 data port 0x40.
    unsafe {
        outb(PIT_COMMAND, CMD_CH0_LOHI_MODE2_BINARY);
        outb(PIT_CHANNEL0_DATA, (divisor & 0xFF) as u8);
        outb(PIT_CHANNEL0_DATA, (divisor >> 8) as u8);
    }
}
