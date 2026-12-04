#!/usr/bin/env bash
set -euo pipefail

# ホスト側（Docker外）から呼ばれたら、自分自身を Docker コンテナ内で再実行する
if [ ! -f /.dockerenv ]; then
    exec docker run --rm -v "$(pwd):/workspace" -w /workspace rust-os-builder ./test.sh
fi

# --- 以下、さっきの cargo build & qemu テスト処理 ---
# 1. Rust カーネルのビルド
cargo build --release

KERNEL_BIN="target/x86_64-unknown-none/release/seiji-rust-kernel"
ISO_DIR="target/iso_root"
ISO_FILE="target/seiji-os.iso"
SERIAL_LOG="target/serial.log"

# 2. ブータブル ISO イメージの構築
rm -rf "${ISO_DIR}" "${ISO_FILE}" "${SERIAL_LOG}"
mkdir -p "${ISO_DIR}/boot/limine" "${ISO_DIR}/EFI/BOOT"

cp "${KERNEL_BIN}" "${ISO_DIR}/boot/kernel.elf"
cp limine.conf "${ISO_DIR}/boot/limine/"
cp /opt/limine/limine-bios.sys /opt/limine/limine-bios-cd.bin /opt/limine/limine-uefi-cd.bin "${ISO_DIR}/boot/limine/"
cp /opt/limine/BOOTX64.EFI "${ISO_DIR}/EFI/BOOT/"

xorriso -as mkisofs -b boot/limine/limine-bios-cd.bin \
    -no-emul-boot -boot-load-size 4 -boot-info-table \
    --efi-boot boot/limine/limine-uefi-cd.bin \
    -efi-boot-part --efi-boot-image --protective-msdos-label \
    "${ISO_DIR}" -o "${ISO_FILE}" >/dev/null 2>&1

/opt/limine/limine bios-install "${ISO_FILE}" >/dev/null 2>&1

# 3. QEMU での自動実行とタイムアウト監視（最大5秒）
set +e
timeout 5s qemu-system-x86_64 \
    -M q35 \
    -m 256M \
    -cdrom "${ISO_FILE}" \
    -serial file:"${SERIAL_LOG}" \
    -display none \
    -no-reboot \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04
QEMU_STATUS=$?
set -e

echo "=== Serial Output ==="
cat "${SERIAL_LOG}" || true
echo "====================="

# 4. 合否判定（isa-debug-exit の成功コードは (0 << 1) | 1 = 1）
if grep -q "KERNEL_BOOT_OK" "${SERIAL_LOG}" && [ "${QEMU_STATUS}" -eq 1 ]; then
    echo "✅ TEST PASSED: Kernel booted and exited cleanly."
    exit 0
else
    echo "❌ TEST FAILED (QEMU exit code: ${QEMU_STATUS})"
    exit 1
fi
