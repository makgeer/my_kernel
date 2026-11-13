#!/usr/bin/env python3
"""Генератор таблиц шрифтов для ядра.

Читает консольные PSF-шрифты из системы и приводит их к единому
формату, который понимает src/video.rs:

    256 глифов, каждый — height строк по 2 байта (u16, big-endian).
    Старший бит строки = самый левый пиксель.

Единый формат нужен потому, что PSF1 и PSF2 хранят строки по-разному:
PSF1 — всегда 1 байт на строку (ширина 8), PSF2 — ceil(width/8) байт.
Нормализация к u16 позволяет рисовать шрифты шириной до 16 пикселей
одним кодом, без ветвлений по формату.

Запуск:
    python3 tools/gen_fonts.py

Результат: src/fonts/<name>.bin и src/fonts/mod.rs с таблицей FONTS.
"""

import gzip
import os
import struct
import sys

# Шрифты, которые заливаются в ядро: (имя файла в системе, имя в ядре).
FONTS = [
    ("CyrAsia-Terminus12x6", "terminus_6x12"),
    ("CyrAsia-Terminus14", "terminus_8x14"),
    ("CyrAsia-Terminus16", "terminus_8x16"),
    ("CyrAsia-Terminus18x10", "terminus_10x18"),
    ("CyrAsia-Terminus20x10", "terminus_10x20"),
    ("CyrAsia-Terminus22x11", "terminus_11x22"),
    ("CyrAsia-Terminus24x12", "terminus_12x24"),
    ("CyrAsia-Terminus28x14", "terminus_14x28"),
    ("CyrAsia-Terminus32x16", "terminus_16x32"),
    ("CyrAsia-TerminusBold14", "terminus_bold_8x14"),
    ("CyrAsia-TerminusBold16", "terminus_bold_8x16"),
    ("CyrAsia-TerminusBold18x10", "terminus_bold_10x18"),
    ("CyrAsia-TerminusBold20x10", "terminus_bold_10x20"),
    ("CyrAsia-TerminusBold22x11", "terminus_bold_11x22"),
    ("CyrAsia-TerminusBold24x12", "terminus_bold_12x24"),
    ("CyrAsia-TerminusBold28x14", "terminus_bold_14x28"),
    ("CyrAsia-TerminusBold32x16", "terminus_bold_16x32"),
]

FONT_DIR = "/usr/share/consolefonts"
OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "src", "fonts")
GLYPHS = 256


def read_psf(path):
    """Возвращает (width, height, список глифов как списков u16-строк)."""
    data = gzip.open(path, "rb").read()

    if data[:2] == b"\x36\x04":
        # PSF1: [magic u16][mode u8][charsize u8][glyphs][unicode?]
        _mode, charsize = data[2], data[3]
        width, height = 8, charsize
        header = 4
        count = GLYPHS
        raw = data[header:header + count * charsize]
        glyphs = []
        for i in range(count):
            rows = []
            for r in range(height):
                byte = raw[i * charsize + r]
                # 8-битная строка -> старший байт u16.
                rows.append(byte << 8)
            glyphs.append(rows)
        return width, height, glyphs

    if data[:4] == b"\x72\xb5\x4a\x86":
        # PSF2: magic, version, headersize, flags, length, charsize, height, width
        (_magic, _ver, hdrsize, _flags, length,
         charsize, height, width) = struct.unpack("<8I", data[:32])
        raw = data[hdrsize:hdrsize + length * charsize]
        bytes_per_row = (width + 7) // 8
        glyphs = []
        for i in range(length):
            rows = []
            for r in range(height):
                off = i * charsize + r * bytes_per_row
                # Строка PSF2 выровнена по байту; при ширине <= 16
                # достаточно двух байт, младшие биты — правые пиксели.
                value = 0
                for b in range(bytes_per_row):
                    value = (value << 8) | raw[off + b]
                # Сдвигаем так, чтобы левый пиксель попал в бит 15.
                value <<= (16 - bytes_per_row * 8)
                rows.append(value)
            glyphs.append(rows)
        return width, height, glyphs

    raise ValueError(f"{path}: неизвестный формат PSF")


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    entries = []

    for sys_name, kernel_name in FONTS:
        src = os.path.join(FONT_DIR, sys_name + ".psf.gz")
        if not os.path.exists(src):
            print(f"ПРОПУСК (нет файла): {src}", file=sys.stderr)
            continue

        width, height, glyphs = read_psf(src)
        if width > 16:
            print(f"ПРОПУСК (ширина {width} > 16): {sys_name}", file=sys.stderr)
            continue

        # Плоский массив: глиф за глифом, строка за строкой, u16 BE.
        blob = bytearray()
        for rows in glyphs:
            for value in rows:
                blob += struct.pack(">H", value)

        out = os.path.join(OUT_DIR, kernel_name + ".bin")
        with open(out, "wb") as f:
            f.write(blob)

        entries.append((kernel_name, width, height, len(blob)))
        print(f"{kernel_name:22s} {width}x{height:<3d} {len(blob):7d} байт")

    # Таблица шрифтов: ядро выбирает по ширине/высоте, а не масштабирует.
    mod = []
    mod.append("//! Таблицы консольных шрифтов Terminus (сгенерировано).")
    mod.append("//!")
    mod.append("//! Файл создан tools/gen_fonts.py из системных PSF-шрифтов")
    mod.append("//! /usr/share/consolefonts/CyrAsia-Terminus*.psf.gz.")
    mod.append("//! Руками не править — перегенерировать скриптом.")
    mod.append("//!")
    mod.append("//! Формат каждого .bin: 256 глифов, каждый — `height` строк")
    mod.append("//! по 2 байта (u16 big-endian). Старший бит = левый пиксель.")
    mod.append("")
    mod.append("/// Один шрифт: размеры ячейки и таблица глифов.")
    mod.append("pub struct Font {")
    mod.append("    /// Имя шрифта (для диагностики).")
    mod.append("    pub name: &'static str,")
    mod.append("    /// Ширина ячейки в пикселях (8, 10, 11, 12, 14, 16).")
    mod.append("    pub width: usize,")
    mod.append("    /// Высота ячейки в пикселях (12, 14, 16, 18, 20, 22, 24, 28, 32).")
    mod.append("    pub height: usize,")
    mod.append("    /// 256 глифов по `height` строк u16 (big-endian).")
    mod.append("    pub glyphs: &'static [u8],")
    mod.append("}")
    mod.append("")
    for name, _w, _h, size in entries:
        mod.append(
            f'static {name.upper()}: &[u8; {size}] = '
            f'include_bytes!("{name}.bin");'
        )
    mod.append("")
    mod.append("/// Все доступные шрифты, от мелкого к крупному.")
    mod.append("pub static FONTS: &[Font] = &[")
    for name, w, h, _size in entries:
        mod.append(
            f'    Font {{ name: "{name}", width: {w}, height: {h}, '
            f'glyphs: {name.upper()} }},'
        )
    mod.append("];")
    mod.append("")

    with open(os.path.join(OUT_DIR, "mod.rs"), "w", encoding="utf-8") as f:
        f.write("\n".join(mod))

    print(f"\nВсего шрифтов: {len(entries)}")
    print(f"Таблица: {os.path.join(OUT_DIR, 'mod.rs')}")


if __name__ == "__main__":
    main()
