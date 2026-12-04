//! PCI バス列挙・デコード・BAR 測定テスト (pci_scan_ok, pci_decode_ok, pci_bar_ok)

use crate::arch::x86_64::qemu::qemu_exit;
use crate::drivers::pci::{self, PciBar, PciDevice};
use crate::serial_println;
use alloc::vec::Vec;

pub fn run_all() {
    let devices = test_pci_scan();
    test_pci_decode(&devices);
    test_pci_bar(&devices);
}

fn test_pci_scan() -> Vec<PciDevice> {
    let devices = pci::enumerate_all();
    if devices.is_empty() {
        serial_println!("[ERROR] No PCI devices found!");
        qemu_exit(1);
    }

    for dev in &devices {
        serial_println!(
            "[PCI] {:02x}:{:02x}.{} {} {} ({:04x}:{:04x}, class={:02x}.{:02x}, if={:02x}, rev={:02x}, hdr={:02x}, irq={}/{})",
            dev.addr.bus,
            dev.addr.device,
            dev.addr.function,
            dev.vendor_name(),
            dev.class_name(),
            dev.vendor_id,
            dev.device_id,
            dev.class_code,
            dev.subclass,
            dev.prog_if,
            dev.revision_id,
            dev.header_type,
            dev.interrupt_line,
            dev.interrupt_pin
        );
    }

    let has_host_bridge = devices.iter().any(|d| {
        d.addr.bus == 0 && d.addr.device == 0 && d.addr.function == 0 && d.vendor_id == 0x8086
    });
    if !has_host_bridge {
        serial_println!("[ERROR] Expected Intel Host Bridge at 00:00.0 not found!");
        qemu_exit(1);
    }

    serial_println!("[PCI] Found {} device(s) across PCI bus(es)", devices.len());
    serial_println!("[TEST] pci_scan_ok");
    devices
}

fn test_pci_decode(devices: &[PciDevice]) {
    let check = |bus: u8, dev: u8, func: u8, expected_vendor: &str, expected_class: &str| {
        let found = devices
            .iter()
            .find(|d| d.addr.bus == bus && d.addr.device == dev && d.addr.function == func);
        match found {
            Some(d) => {
                if d.vendor_name() != expected_vendor || d.class_name() != expected_class {
                    serial_println!(
                        "[ERROR] PCI decode mismatch at {:02x}:{:02x}.{}: got {} / {}, expected {} / {}",
                        bus,
                        dev,
                        func,
                        d.vendor_name(),
                        d.class_name(),
                        expected_vendor,
                        expected_class
                    );
                    qemu_exit(1);
                }
            }
            None => {
                serial_println!(
                    "[ERROR] Expected PCI device {:02x}:{:02x}.{} not found!",
                    bus,
                    dev,
                    func
                );
                qemu_exit(1);
            }
        }
    };

    check(0, 0, 0, "Intel", "Bridge / Host");
    check(0, 1, 0, "QEMU", "Display / VGA");
    check(0, 2, 0, "Intel", "Network / Ethernet");
    check(0, 0x1f, 0, "Intel", "Bridge / ISA");
    check(0, 0x1f, 2, "Intel", "Mass Storage / SATA AHCI");
    check(0, 0x1f, 3, "Intel", "Serial Bus / SMBus");

    serial_println!("[TEST] pci_decode_ok");
}

fn test_pci_bar(devices: &[PciDevice]) {
    let mut ahci_has_mmio = false;

    for dev in devices {
        let bars = dev.read_bars();
        for (idx, bar) in bars.iter().enumerate() {
            let Some(bar) = bar else {
                continue;
            };
            match *bar {
                PciBar::Io { port, size } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: I/O  port={:#06x}, size={:#x}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        port,
                        size
                    );
                }
                PciBar::Memory32 {
                    addr,
                    size,
                    prefetchable,
                } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: MMIO32 addr={:#010x}, size={:#x}, prefetch={}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        addr,
                        size,
                        prefetchable
                    );
                    if dev.addr.bus == 0
                        && dev.addr.device == 0x1f
                        && dev.addr.function == 2
                        && addr != 0
                        && size > 0
                    {
                        ahci_has_mmio = true;
                    }
                }
                PciBar::Memory64 {
                    addr,
                    size,
                    prefetchable,
                } => {
                    serial_println!(
                        "[PCI]   {:02x}:{:02x}.{} BAR{}: MMIO64 addr={:#018x}, size={:#x}, prefetch={}",
                        dev.addr.bus,
                        dev.addr.device,
                        dev.addr.function,
                        idx,
                        addr,
                        size,
                        prefetchable
                    );
                    if dev.addr.bus == 0
                        && dev.addr.device == 0x1f
                        && dev.addr.function == 2
                        && addr != 0
                        && size > 0
                    {
                        ahci_has_mmio = true;
                    }
                }
            }
        }
    }

    if !ahci_has_mmio {
        serial_println!("[ERROR] SATA AHCI (00:1f.2) did not report a valid MMIO BAR!");
        qemu_exit(1);
    }

    serial_println!("[TEST] pci_bar_ok");
}
