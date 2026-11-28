---
title: "UEFI-загрузка: ESP собрана, нужна проверка на реальной машине"
labels: uefi
---

## Где

`make_iso.sh` — El Torito: BIOS (`limine-cd.bin`) + UEFI (`efi.img`).
`tools/make_efi_img.sh` — собирает FAT-образ 16 МиБ с
`EFI/BOOT/BOOTX64.EFI`, `limine.conf`, `kernel.elf`.

## Что сделано

- Раньше использовался готовый `limine-uefi-cd.bin` (3 МиБ, только
  `EFI/BOOT/BOOTX64.EFI`) и El Torito указывал `sector count = 24`
  (12 КиБ) — прошивка могла получить обрезанный FAT, а `boot():/kernel.elf`
  указывал на FAT без ядра.
- Теперь ESP собирается локально, содержит конфиг и ядро; в boot
  catalog UEFI-запись имеет полный размер (32768 секторов = 16 МиБ).
- BIOS-загрузка проверена в Bochs (shell, hello_musl, poweroff).

## Почему issue

Bochs 3.1 не поддерживает UEFI (правило проекта — только Bochs),
поэтому фактическая UEFI-загрузка **не проверена**. Возможные
проблемы: Secure Boot (BOOTX64.EFI не подписан), порядок записей
El Torito на конкретной прошивке, GPT/ESP для USB-HDD (сейчас
El Torito + MBR, для USB нужен xorriso с `--protective-msdos-label`
или отдельная GPT-разметка).

## Что нужно

1. Записать `boot.iso` на USB (стирает содержимое — только с согласия)
   или CD, загрузиться на реальной UEFI-машине с Secure Boot off.
2. Проверить: меню Limine → shell Malinka → `run /bin/hello_musl.elf`.
3. Если не грузится — serial/экранный лог прошивки, проверить
   `efi.img` (`mdir -i efi.img ::/`).
4. Для USB-HDD: собрать через xorriso (`--efi-boot-part
   --protective-msdos-label`) и проверить hybrid-загрузку.
