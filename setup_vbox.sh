#!/bin/bash
# setup_vbox.sh — настройка виртуальной машины Malinka в VirtualBox
#
# Требования:
#   - boot.iso собран (./make_iso.sh no-fb)
#   - VirtualBox установлен (VBoxManage в PATH)
#
# Использование:
#   ./setup_vbox.sh [имя_машины]
#
# После запуска:
#   - Лог serial: VBoxManage showvminfo <имя> | grep "Serial"
#   - Логируются все этапы инициализации ядра
#   - Ctrl+C в окне VM — завершение (force reset)

VM_NAME="${1:-Malinka}"
ISO_PATH="$(pwd)/boot.iso"

if [ ! -f "$ISO_PATH" ]; then
    echo "ERROR: $ISO_PATH не найден. Сначала выполните: ./make_iso.sh no-fb"
    exit 1
fi

echo "=== Настройка VirtualBox VM: $VM_NAME ==="

# Удаляем старую VM (если есть)
VBoxManage unregistervm "$VM_NAME" --delete 2>/dev/null

# Создаём новую VM (x86_64, Linux)
VBoxManage createvm --name "$VM_NAME" --ostype "Linux_64" --register

# Базовые параметры
VBoxManage modifyvm "$VM_NAME" \
    --memory 512 \
    --cpus 1 \
    --acpi on \
    --boot1 dvd \
    --nic1 none

# CD/DVD контроллер
VBoxManage storagectl "$VM_NAME" \
    --name "IDE" --controller "PIIX4" --type "ide" --bootable on

VBoxManage storageattach "$VM_NAME" \
    --storagectl "IDE" --port 1 --device 0 --type dvddrive \
    --medium "$ISO_PATH"

# Последовательный порт (COM1) — для лога ядра
# --uart1 io=0x3F8 irq=4 — стандартный COM1
# --type file --path ... — пишет лог в файл
SERIAL_LOG="$(pwd)/vbox_serial.log"
VBoxManage modifyvm "$VM_NAME" \
    --uart1 0x3F8 4 \
    --uartmode1 file "$SERIAL_LOG"

# Видео (VGA, без 3D — ядро использует framebuffer или text mode)
VBoxManage modifyvm "$VM_NAME" \
    --vram 16 \
    --graphicscontroller vga \
    --accelerate3d off

# Запуск (GUI)
echo ""
echo "=== VM '$VM_NAME' создана ==="
echo "  ISO:    $ISO_PATH"
echo "  Serial: $SERIAL_LOG"
echo ""
echo "Запуск GUI:"
echo "  VBoxManage startvm '$VM_NAME'"
echo ""
echo "Мониторинг serial-лога (в другом терминале):"
echo "  tail -f $SERIAL_LOG"
echo ""
echo "Остановка (force poweroff):"
echo "  VBoxManage controlvm '$VM_NAME' poweroff"
echo ""
echo "Удаление VM:"
echo "  VBoxManage unregistervm '$VM_NAME' --delete"
