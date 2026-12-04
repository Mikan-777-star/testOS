//! Legacy 8259 Programmable Interrupt Controller (master + slave) driver.

use super::port::{inb, io_wait, outb};

const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

/// Vector offset of the master PIC (IRQ0..7 -> vectors 32..39).
pub const PIC1_OFFSET: u8 = 32;
/// Vector offset of the slave PIC (IRQ8..15 -> vectors 40..47).
pub const PIC2_OFFSET: u8 = 40;

const ICW1_INIT: u8 = 0x10;
const ICW1_ICW4: u8 = 0x01;
const ICW4_8086: u8 = 0x01;
const CMD_EOI: u8 = 0x20;
/// OCW3: next read from the command port returns the In-Service Register.
const CMD_READ_ISR: u8 = 0x0B;

/// IRQ line on the master PIC to which the slave PIC is cascaded.
const CASCADE_IRQ: u8 = 2;

/// Remaps both PICs to vectors 32..47 and masks every IRQ line.
pub fn init() {
    // SAFETY: Standard 8259 ICW1..ICW4 initialization sequence on the legacy PIC ports.
    // Interrupts are still disabled at this point, so no IRQ can be delivered mid-sequence.
    unsafe {
        // ICW1: begin initialization, ICW4 needed
        outb(PIC1_COMMAND, ICW1_INIT | ICW1_ICW4);
        io_wait();
        outb(PIC2_COMMAND, ICW1_INIT | ICW1_ICW4);
        io_wait();

        // ICW2: vector offsets
        outb(PIC1_DATA, PIC1_OFFSET);
        io_wait();
        outb(PIC2_DATA, PIC2_OFFSET);
        io_wait();

        // ICW3: master has slave on IRQ2 (bitmask), slave cascade identity = 2
        outb(PIC1_DATA, 1 << CASCADE_IRQ);
        io_wait();
        outb(PIC2_DATA, CASCADE_IRQ);
        io_wait();

        // ICW4: 8086/88 mode
        outb(PIC1_DATA, ICW4_8086);
        io_wait();
        outb(PIC2_DATA, ICW4_8086);
        io_wait();

        // Mask all IRQ lines on both controllers.
        outb(PIC1_DATA, 0xFF);
        outb(PIC2_DATA, 0xFF);
    }
}

/// Reads the interrupt mask registers as `(master, slave)`.
pub fn read_masks() -> (u8, u8) {
    // SAFETY: Reading the PIC data ports returns the IMR and has no side effects.
    unsafe { (inb(PIC1_DATA), inb(PIC2_DATA)) }
}

/// Masks (`masked = true`) or unmasks (`masked = false`) a single IRQ line (0..15).
///
/// Unmasking a slave IRQ (8..15) also unmasks the cascade line (IRQ2) on the master.
pub fn set_mask(irq: u8, masked: bool) {
    debug_assert!(irq < 16);
    let (port, line) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };

    // SAFETY: Read-modify-write of the IMR on a valid PIC data port.
    unsafe {
        let value = inb(port);
        let new_value = if masked {
            value | (1 << line)
        } else {
            value & !(1 << line)
        };
        outb(port, new_value);

        if irq >= 8 && !masked {
            let master = inb(PIC1_DATA);
            outb(PIC1_DATA, master & !(1 << CASCADE_IRQ));
        }
    }
}

/// Sends End-Of-Interrupt for `irq` (0..15). Slave IRQs also need EOI on the master.
pub fn send_eoi(irq: u8) {
    // SAFETY: Writing EOI to the PIC command ports acknowledges the in-service interrupt.
    unsafe {
        if irq >= 8 {
            outb(PIC2_COMMAND, CMD_EOI);
        }
        outb(PIC1_COMMAND, CMD_EOI);
    }
}

/// Detects and handles a spurious IRQ7 (master) or IRQ15 (slave). Returns `true` if spurious.
///
/// A spurious interrupt is reported on the lowest priority line of a PIC while its ISR bit 7
/// is clear. No EOI is sent to the PIC that raised it. For IRQ15 the master still saw a real
/// cascade interrupt, so it alone must receive an EOI.
pub fn handle_spurious(irq: u8) -> bool {
    debug_assert!(irq == 7 || irq == 15);
    let command_port = if irq == 7 { PIC1_COMMAND } else { PIC2_COMMAND };

    // SAFETY: OCW3 selects the ISR for the next read on the command port; the read has no side
    // effects. The EOI to the master acknowledges the cascade interrupt of a spurious IRQ15.
    unsafe {
        outb(command_port, CMD_READ_ISR);
        let isr = inb(command_port);
        if isr & 0x80 != 0 {
            return false;
        }
        if irq == 15 {
            outb(PIC1_COMMAND, CMD_EOI);
        }
    }
    true
}
