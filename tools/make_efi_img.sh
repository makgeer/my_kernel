#!/bin/bash
# make_efi_img.sh — собирает FAT-образ (ESP) для UEFI-загрузки.
#
# Зачем: Limine UEFI стартует с El Torito EFI-образа (FAT). Если
# limine.conf и kernel.elf лежат только в ISO9660, boot():/kernel.elf
# может указывать на FAT, где ядра нет. Поэтому конфиг и ядро кладутся
# внутрь ESP: UEFI читает их со своего тома, BIOS — с ISO9660.
#
# Использование: tools/make_efi_img.sh [out.img] [size_mb]
# По умолчанию: iso/efi.img, 16 МиБ.

set -euo pipefail

cd "$(dirname "$0")/.."

OUT="${1:-iso/efi.img}"
SIZE_MB="${2:-16}"

BOOTX64="limine-binary/BOOTX64.EFI"
CONF="iso/limine.conf"
KERNEL="iso/kernel.elf"

for f in "$BOOTX64" "$CONF" "$KERNEL"; do
    if [ ! -f "$f" ]; then
        echo "ERROR: нет файла $f" >&2
        exit 1
    fi
done

for tool in dd mformat mmd mcopy mdir; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: нужен $tool (пакет mtools)" >&2
        exit 1
    fi
done

rm -f "$OUT"
dd if=/dev/zero of="$OUT" bs=1M count="$SIZE_MB" status=none

# Без -F: mformat сам выберет FAT12/16 по размеру. UEFI понимает оба.
mformat -i "$OUT" -v MALINKA ::
mmd -i "$OUT" ::/EFI ::/EFI/BOOT

mcopy -o -i "$OUT" "$BOOTX64" ::/EFI/BOOT/BOOTX64.EFI
mcopy -o -i "$OUT" "$CONF" ::/limine.conf
mcopy -o -i "$OUT" "$KERNEL" ::/kernel.elf

echo "ESP: $OUT (${SIZE_MB} МиБ)"
mdir -i "$OUT" ::/ ::/EFI/BOOT
