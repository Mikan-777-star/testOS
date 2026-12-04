//! PCI バス列挙およびデバイス記述子 (unsafe なし)

use crate::arch::x86_64::pci::{
    read_config_u16, read_config_u32, read_config_u8, write_config_u32,
};
use alloc::vec::Vec;

/// PCI デバイスの BDF (Bus / Device / Function) アドレス
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// PCI BAR (Base Address Register) のデコード結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciBar {
    Io {
        port: u32,
        size: u32,
    },
    Memory32 {
        addr: u32,
        size: u32,
        prefetchable: bool,
    },
    Memory64 {
        addr: u64,
        size: u64,
        prefetchable: bool,
    },
}

/// PCI コンフィグレーション空間の基本ヘッダ情報
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciDevice {
    pub addr: PciAddress,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision_id: u8,
    pub header_type: u8,
    pub interrupt_line: u8,
    pub interrupt_pin: u8,
}

impl PciDevice {
    /// ベンダー ID に対応する人間可読なベンダー名を返す。
    pub fn vendor_name(&self) -> &'static str {
        match self.vendor_id {
            0x8086 => "Intel",
            0x1234 => "QEMU",
            0x1AF4 => "VirtIO",
            0x1B36 => "Red Hat",
            0x1022 => "AMD",
            0x10DE => "NVIDIA",
            _ => "Unknown",
        }
    }

    /// クラスコード・サブクラス・Prog-IF に対応する人間可読なデバイス種別名を返す。
    pub fn class_name(&self) -> &'static str {
        match (self.class_code, self.subclass, self.prog_if) {
            (0x01, 0x00, _) => "Mass Storage / SCSI",
            (0x01, 0x01, _) => "Mass Storage / IDE",
            (0x01, 0x06, 0x01) => "Mass Storage / SATA AHCI",
            (0x01, 0x06, _) => "Mass Storage / SATA",
            (0x01, 0x08, 0x02) => "Mass Storage / NVMe",
            (0x01, _, _) => "Mass Storage",
            (0x02, 0x00, _) => "Network / Ethernet",
            (0x02, _, _) => "Network",
            (0x03, 0x00, _) => "Display / VGA",
            (0x03, _, _) => "Display",
            (0x04, _, _) => "Multimedia",
            (0x05, _, _) => "Memory",
            (0x06, 0x00, _) => "Bridge / Host",
            (0x06, 0x01, _) => "Bridge / ISA",
            (0x06, 0x04, _) => "Bridge / PCI-to-PCI",
            (0x06, _, _) => "Bridge",
            (0x0C, 0x03, 0x30) => "Serial Bus / USB xHCI",
            (0x0C, 0x03, _) => "Serial Bus / USB",
            (0x0C, 0x05, _) => "Serial Bus / SMBus",
            (0x0C, _, _) => "Serial Bus",
            _ => "Unknown",
        }
    }

    /// Type 0 デバイスの `BAR0..BAR5` をデコードし、サイズを測定して返す。
    ///
    /// サイズ測定中は Command レジスタの I/O・Memory Decode ビットを一時無効化し、
    /// 測定後に元の値へ復元する。Type 0 以外のヘッダではすべて `None` を返す。
    pub fn read_bars(&self) -> [Option<PciBar>; 6] {
        let mut bars = [None; 6];
        if (self.header_type & 0x7F) != 0x00 {
            return bars;
        }

        let bus = self.addr.bus;
        let dev = self.addr.device;
        let func = self.addr.function;

        let cmd_orig = read_config_u32(bus, dev, func, 0x04);
        write_config_u32(bus, dev, func, 0x04, cmd_orig & !0x0003);

        let mut idx = 0usize;
        while idx < 6 {
            let offset = 0x10 + (idx as u8) * 4;
            let raw_low = read_config_u32(bus, dev, func, offset);

            if (raw_low & 0x1) != 0 {
                // I/O Space BAR
                write_config_u32(bus, dev, func, offset, 0xFFFF_FFFF);
                let mask = read_config_u32(bus, dev, func, offset);
                write_config_u32(bus, dev, func, offset, raw_low);

                let masked = mask & 0xFFFF_FFFC;
                if masked != 0 {
                    let norm_mask = if (masked >> 16) == 0 {
                        masked | 0xFFFF_0000
                    } else {
                        masked
                    };
                    let size = (!norm_mask).wrapping_add(1);
                    bars[idx] = Some(PciBar::Io {
                        port: raw_low & 0xFFFF_FFFC,
                        size,
                    });
                }
                idx += 1;
            } else {
                // Memory Space BAR
                let mem_type = (raw_low >> 1) & 0x3;
                let prefetchable = (raw_low & 0x8) != 0;

                if mem_type == 0x2 && idx + 1 < 6 {
                    // 64-bit Memory BAR (BAR[idx] + BAR[idx + 1])
                    let raw_high = read_config_u32(bus, dev, func, offset + 4);
                    write_config_u32(bus, dev, func, offset, 0xFFFF_FFFF);
                    write_config_u32(bus, dev, func, offset + 4, 0xFFFF_FFFF);
                    let mask_low = read_config_u32(bus, dev, func, offset);
                    let mask_high = read_config_u32(bus, dev, func, offset + 4);
                    write_config_u32(bus, dev, func, offset, raw_low);
                    write_config_u32(bus, dev, func, offset + 4, raw_high);

                    let mask64 = ((mask_high as u64) << 32) | ((mask_low & 0xFFFF_FFF0) as u64);
                    if mask64 != 0 {
                        let addr = ((raw_high as u64) << 32) | ((raw_low & 0xFFFF_FFF0) as u64);
                        let size = (!mask64).wrapping_add(1);
                        bars[idx] = Some(PciBar::Memory64 {
                            addr,
                            size,
                            prefetchable,
                        });
                    }
                    idx += 2;
                } else {
                    // 32-bit Memory BAR
                    write_config_u32(bus, dev, func, offset, 0xFFFF_FFFF);
                    let mask = read_config_u32(bus, dev, func, offset);
                    write_config_u32(bus, dev, func, offset, raw_low);

                    let masked = mask & 0xFFFF_FFF0;
                    if masked != 0 {
                        let size = (!masked).wrapping_add(1);
                        bars[idx] = Some(PciBar::Memory32 {
                            addr: raw_low & 0xFFFF_FFF0,
                            size,
                            prefetchable,
                        });
                    }
                    idx += 1;
                }
            }
        }

        write_config_u32(bus, dev, func, 0x04, cmd_orig);
        bars
    }

    /// Command レジスタの Memory Space Enable (bit 1) を有効化する。
    #[allow(dead_code)]
    pub fn enable_memory_space(&self) {
        let cmd = read_config_u32(self.addr.bus, self.addr.device, self.addr.function, 0x04);
        write_config_u32(
            self.addr.bus,
            self.addr.device,
            self.addr.function,
            0x04,
            cmd | (1 << 1),
        );
    }

    /// Command レジスタの Bus Master Enable (bit 2) を有効化する (DMA 利用時に必須)。
    #[allow(dead_code)]
    pub fn enable_bus_master(&self) {
        let cmd = read_config_u32(self.addr.bus, self.addr.device, self.addr.function, 0x04);
        write_config_u32(
            self.addr.bus,
            self.addr.device,
            self.addr.function,
            0x04,
            cmd | (1 << 2),
        );
    }
}

/// 指定した BDF に有効な PCI 機能が存在すれば `PciDevice` を返す。
fn probe_function(bus: u8, device: u8, function: u8) -> Option<PciDevice> {
    let vendor_id = read_config_u16(bus, device, function, 0x00);
    if vendor_id == 0xFFFF {
        return None;
    }

    let device_id = read_config_u16(bus, device, function, 0x02);
    let class_reg = read_config_u32(bus, device, function, 0x08);
    let revision_id = (class_reg & 0xFF) as u8;
    let prog_if = ((class_reg >> 8) & 0xFF) as u8;
    let subclass = ((class_reg >> 16) & 0xFF) as u8;
    let class_code = ((class_reg >> 24) & 0xFF) as u8;
    let header_type = read_config_u8(bus, device, function, 0x0E);

    let irq_reg = read_config_u16(bus, device, function, 0x3C);
    let interrupt_line = (irq_reg & 0xFF) as u8;
    let interrupt_pin = ((irq_reg >> 8) & 0xFF) as u8;

    Some(PciDevice {
        addr: PciAddress {
            bus,
            device,
            function,
        },
        vendor_id,
        device_id,
        class_code,
        subclass,
        prog_if,
        revision_id,
        header_type,
        interrupt_line,
        interrupt_pin,
    })
}

/// 指定したバスを走査し、PCI-to-PCI ブリッジ (Type 1 ヘッダ) があれば Secondary Bus を再帰走査する。
fn scan_bus(bus: u8, visited: &mut [bool; 256], devices: &mut Vec<PciDevice>) {
    if visited[bus as usize] {
        return;
    }
    visited[bus as usize] = true;

    for device in 0..32u8 {
        let Some(func0) = probe_function(bus, device, 0) else {
            continue;
        };
        let is_multifunction = (func0.header_type & 0x80) != 0;
        let max_func = if is_multifunction { 8u8 } else { 1u8 };

        for function in 0..max_func {
            let dev = if function == 0 {
                Some(func0)
            } else {
                probe_function(bus, device, function)
            };
            let Some(dev) = dev else {
                continue;
            };
            let is_bridge = (dev.header_type & 0x7F) == 0x01;
            devices.push(dev);

            if is_bridge {
                // Type 1 ヘッダの offset 0x19 が Secondary Bus Number
                let secondary_bus = read_config_u8(bus, device, function, 0x19);
                if secondary_bus != 0 {
                    scan_bus(secondary_bus, visited, devices);
                }
            }
        }
    }
}

/// 全 PCI バス (PCI-to-PCI ブリッジ配下を含む) を再帰的に列挙する。
pub fn enumerate_all() -> Vec<PciDevice> {
    let mut visited = [false; 256];
    let mut devices = Vec::new();
    scan_bus(0, &mut visited, &mut devices);
    devices
}
