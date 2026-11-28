#!/bin/bash

# Переходим в каталог скрипта, а не в жёстко заданный путь:
# проект может быть склонирован в любое место.
cd "$(dirname "$0")"

# Cargo установлен через rustup в ~/.cargo/bin, но в Flatpak-VSCode
# PATH не содержит этой папки. Явно добавляем её в PATH.
export PATH="$HOME/.cargo/bin:$PATH"

# Cargo можно переопределить (например, CARGO="cargo +nightly"),
# если nightly не выбран toolchain по умолчанию.
CARGO="${CARGO:-cargo}"

echo "=== Building kernel ==="
# Режимы:
#   ./make_iso.sh                 — fb + обе libc (boot.iso)
#   ./make_iso.sh no-fb           — без framebuffer + обе libc
#   ./make_iso.sh --libc=musl     — fb + только musl (boot-musl.iso)
#   ./make_iso.sh --libc=mlibc    — fb + только mlibc (boot-mlibc.iso)
#   ./make_iso.sh --libc=both     — то же, что без аргумента
# no-fb нужен для Bochs term (ncurses, нет 32bpp): текстовый VGA + serial.
DISPLAY_MODE="fb"
LIBC_MODE="both"
for arg in "$@"; do
    case "$arg" in
        no-fb) DISPLAY_MODE="no-fb" ;;
        --libc=musl) LIBC_MODE="musl" ;;
        --libc=mlibc) LIBC_MODE="mlibc" ;;
        --libc=both) LIBC_MODE="both" ;;
        *)
            echo "ERROR: неизвестный аргумент: $arg"
            echo "Использование: $0 [no-fb] [--libc=musl|mlibc|both]"
            exit 1
            ;;
    esac
done

case "$LIBC_MODE" in
    musl)  LIBC_FEATURES="libc-musl" ;;
    mlibc) LIBC_FEATURES="libc-mlibc" ;;
    both)  LIBC_FEATURES="libc-musl,libc-mlibc" ;;
esac

if [ "$DISPLAY_MODE" = "no-fb" ]; then
    echo "Mode: no-fb (текстовый VGA, для Bochs term), libc: $LIBC_MODE"
    $CARGO build --release --no-default-features \
        --features "libc-musl,libc-mlibc"
else
    echo "Mode: fb (framebuffer), libc: $LIBC_MODE"
    $CARGO build --release --no-default-features \
        --features "fb,$LIBC_FEATURES"
fi

if [ $? -ne 0 ]; then
    echo "Build failed!"
    exit 1
fi

# Имя итогового ISO зависит от выбранной libc.
case "$LIBC_MODE" in
    musl)  ISO_NAME="boot-musl.iso" ;;
    mlibc) ISO_NAME="boot-mlibc.iso" ;;
    both)  ISO_NAME="boot.iso" ;;
esac

echo "=== Copying kernel ==="
# Важно: limine.conf указывает KERNEL_PATH: boot():/kernel.elf,
# поэтому копируем ядро именно в iso/kernel.elf (не в iso/boot/malinka.bin).
cp target/x86_64-unknown-none/release/malinka iso/kernel.elf

echo "=== Copying Limine files ==="
cp limine-binary/limine-bios.sys iso/
cp limine-binary/limine-bios-cd.bin iso/limine-cd.bin

# UEFI-загрузка: собираем собственный ESP (FAT) с BOOTX64.EFI,
# limine.conf и kernel.elf внутри. Готовый limine-uefi-cd.bin
# содержит только EFI/BOOT/BOOTX64.EFI; Limine UEFI стартует с него,
# и boot():/kernel.elf указывает на FAT, где ядра нет — загрузка
# обрывается. Своё ядро и конфиг внутри ESP убирают эту зависимость
# от ISO9660. BIOS по-прежнему читает limine.conf/kernel.elf с ISO.
echo "=== Building EFI System Partition image ==="
# Готовый limine-uefi-cd.bin больше не используется: ESP собирается
# локально (tools/make_efi_img.sh). Удаляем, чтобы не тащить 3 МиБ
# устаревшего файла в новый ISO.
rm -f iso/limine-uefi-cd.bin
EFI_IMG="iso/efi.img"
EFI_SIZE_MB=16
tools/make_efi_img.sh "$EFI_IMG" "$EFI_SIZE_MB"
# Полный размер ESP в 512-байтовых секторах — для поля El Torito
# sector count (genisoimage по умолчанию ставит 4/24 сектора, и
# прошивка получает обрезанный FAT).
EFI_LOAD_SECTORS=$((EFI_SIZE_MB * 1024 * 1024 / 512))

echo "=== Creating ISO ==="
# xorriso предпочтителен, но его может не быть в системе —
# genisoimage/mkisofs даёт совместимый ISO9660 + El Torito.
#
# КРИТИЧНО: обязательны -R (Rock Ridge) и -J (Joliet). Без них имена
# файлов в ISO9660 обрезаются/переводятся в ВЕРХНИЙ регистр
# (kernel.elf → KERNEL.ELF;1), и Limine не находит ни limine.conf,
# ни kernel.elf — загрузка останавливается молча.
#
# ДВЕ ЗАПИСИ EL TORITO (мультизагрузка одним образом):
#   1) BIOS  — limine-cd.bin + limine-bios.sys (читает ISO9660);
#   2) UEFI  — efi.img (FAT с EFI/BOOT/BOOTX64.EFI, limine.conf,
#              kernel.elf).
# Прошивка сама выбирает запись по режиму: BIOS → первая, UEFI →
# вторая (platform 0xEF). Secure Boot должен быть выключен:
# BOOTX64.EFI не подписан.
#
# efi.img остаётся в ISO9660: genisoimage ищет boot image в исходном
# каталоге и без этого файла сборка падает. Один и тот же экстент
# используется и как файл, и как El Torito boot image.
if command -v xorriso >/dev/null 2>&1; then
    xorriso -as mkisofs -R -J -b limine-cd.bin \
        -no-emul-boot -boot-load-size 4 -boot-info-table \
        --efi-boot efi.img -efi-boot-part --efi-boot-image \
        --protective-msdos-label \
        iso -o "$ISO_NAME"
elif command -v genisoimage >/dev/null 2>&1; then
    # ВАЖНО: genisoimage требует -o ДО пути к каталогу.
    genisoimage -R -J -b limine-cd.bin \
        -no-emul-boot -boot-load-size 4 -boot-info-table \
        -eltorito-alt-boot -e efi.img -no-emul-boot \
        -boot-load-size "$EFI_LOAD_SECTORS" \
        -o "$ISO_NAME" iso
elif command -v mkisofs >/dev/null 2>&1; then
    mkisofs -R -J -b limine-cd.bin \
        -no-emul-boot -boot-load-size 4 -boot-info-table \
        -eltorito-alt-boot -e efi.img -no-emul-boot \
        -boot-load-size "$EFI_LOAD_SECTORS" \
        -o "$ISO_NAME" iso
else
    echo "ERROR: нужен xorriso, genisoimage или mkisofs"
    exit 1
fi

if [ $? -ne 0 ] || [ ! -f "$ISO_NAME" ]; then
    echo "ERROR: не удалось создать $ISO_NAME"
    exit 1
fi

echo "=== Done ==="
echo "ISO created: $ISO_NAME"
echo "Run manually with Bochs: ./bochs-bin/bin/bochs -q -f bochsrc.bxrc"
# Проверка
echo "=== ISO Structure ==="
ls -la iso/
ls -lh "$ISO_NAME"
