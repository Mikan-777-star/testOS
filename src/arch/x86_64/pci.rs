//! PCI Configuration Space Access (Mechanism #1: 0xCF8 / 0xCFC)
//!
//! 単一コア前提で `without_interrupts` により `CONFIG_ADDRESS` 書込から
//! `CONFIG_DATA` アクセスまでをアトミックに保護する。

// TODO(P2): P2 で drivers/pci.rs から使用開始後に削除
#![allow(dead_code)]

use crate::arch::x86_64::interrupts::without_interrupts;
use crate::arch::x86_64::port::{inl, outl};

const PCI_CONFIG_ADDRESS: u16 = 0x0CF8;
const PCI_CONFIG_DATA: u16 = 0x0CFC;

/// Mechanism #1 用の 32-bit コンフィグレーションアドレスを組み立てる。
#[inline]
const fn config_address(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    0x8000_0000
        | ((bus as u32) << 16)
        | (((device as u32) & 0x1F) << 11)
        | (((function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

/// 指定した PCI 機能の設定空間から 32-bit 値を読み取る (`offset` は 4 バイト境界に切り捨て)。
pub fn read_config_u32(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let addr = config_address(bus, device, function, offset);
    without_interrupts(|| {
        // SAFETY: 0x0CF8 / 0x0CFC は標準の PCI Configuration Mechanism #1 ポートであり、
        // 割り込み無効化下でペアアクセスすることで他コンテキストとの競合を防ぐ。
        unsafe {
            outl(PCI_CONFIG_ADDRESS, addr);
            inl(PCI_CONFIG_DATA)
        }
    })
}

/// 指定した PCI 機能の設定空間へ 32-bit 値を書き込む (`offset` は 4 バイト境界に切り捨て)。
pub fn write_config_u32(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let addr = config_address(bus, device, function, offset);
    without_interrupts(|| {
        // SAFETY: 0x0CF8 / 0x0CFC は標準の PCI Configuration Mechanism #1 ポートであり、
        // 割り込み無効化下でペアアクセスすることで他コンテキストとの競合を防ぐ。
        unsafe {
            outl(PCI_CONFIG_ADDRESS, addr);
            outl(PCI_CONFIG_DATA, value);
        }
    });
}

/// 指定した PCI 機能の設定空間から 16-bit 値を読み取る。
pub fn read_config_u16(bus: u8, device: u8, function: u8, offset: u8) -> u16 {
    let dword = read_config_u32(bus, device, function, offset & 0xFC);
    let shift = ((offset & 2) as u32) * 8;
    ((dword >> shift) & 0xFFFF) as u16
}

/// 指定した PCI 機能の設定空間から 8-bit 値を読み取る。
pub fn read_config_u8(bus: u8, device: u8, function: u8, offset: u8) -> u8 {
    let dword = read_config_u32(bus, device, function, offset & 0xFC);
    let shift = ((offset & 3) as u32) * 8;
    ((dword >> shift) & 0xFF) as u8
}
