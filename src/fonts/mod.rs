//! Таблицы консольных шрифтов Terminus (сгенерировано).
//!
//! Файл создан tools/gen_fonts.py из системных PSF-шрифтов
//! /usr/share/consolefonts/CyrAsia-Terminus*.psf.gz.
//! Руками не править — перегенерировать скриптом.
//!
//! Формат каждого .bin: 256 глифов, каждый — `height` строк
//! по 2 байта (u16 big-endian). Старший бит = левый пиксель.

/// Один шрифт: размеры ячейки и таблица глифов.
pub struct Font {
    /// Имя шрифта (для диагностики).
    pub name: &'static str,
    /// Ширина ячейки в пикселях (8, 10, 11, 12, 14, 16).
    pub width: usize,
    /// Высота ячейки в пикселях (12, 14, 16, 18, 20, 22, 24, 28, 32).
    pub height: usize,
    /// 256 глифов по `height` строк u16 (big-endian).
    pub glyphs: &'static [u8],
}

static TERMINUS_6X12: &[u8; 6144] = include_bytes!("terminus_6x12.bin");
static TERMINUS_8X14: &[u8; 7168] = include_bytes!("terminus_8x14.bin");
static TERMINUS_8X16: &[u8; 8192] = include_bytes!("terminus_8x16.bin");
static TERMINUS_10X18: &[u8; 9216] = include_bytes!("terminus_10x18.bin");
static TERMINUS_10X20: &[u8; 10240] = include_bytes!("terminus_10x20.bin");
static TERMINUS_11X22: &[u8; 11264] = include_bytes!("terminus_11x22.bin");
static TERMINUS_12X24: &[u8; 12288] = include_bytes!("terminus_12x24.bin");
static TERMINUS_14X28: &[u8; 14336] = include_bytes!("terminus_14x28.bin");
static TERMINUS_16X32: &[u8; 16384] = include_bytes!("terminus_16x32.bin");
static TERMINUS_BOLD_8X14: &[u8; 7168] = include_bytes!("terminus_bold_8x14.bin");
static TERMINUS_BOLD_8X16: &[u8; 8192] = include_bytes!("terminus_bold_8x16.bin");
static TERMINUS_BOLD_10X18: &[u8; 9216] = include_bytes!("terminus_bold_10x18.bin");
static TERMINUS_BOLD_10X20: &[u8; 10240] = include_bytes!("terminus_bold_10x20.bin");
static TERMINUS_BOLD_11X22: &[u8; 11264] = include_bytes!("terminus_bold_11x22.bin");
static TERMINUS_BOLD_12X24: &[u8; 12288] = include_bytes!("terminus_bold_12x24.bin");
static TERMINUS_BOLD_14X28: &[u8; 14336] = include_bytes!("terminus_bold_14x28.bin");
static TERMINUS_BOLD_16X32: &[u8; 16384] = include_bytes!("terminus_bold_16x32.bin");

/// Все доступные шрифты, от мелкого к крупному.
pub static FONTS: &[Font] = &[
    Font { name: "terminus_6x12", width: 6, height: 12, glyphs: TERMINUS_6X12 },
    Font { name: "terminus_8x14", width: 8, height: 14, glyphs: TERMINUS_8X14 },
    Font { name: "terminus_8x16", width: 8, height: 16, glyphs: TERMINUS_8X16 },
    Font { name: "terminus_10x18", width: 10, height: 18, glyphs: TERMINUS_10X18 },
    Font { name: "terminus_10x20", width: 10, height: 20, glyphs: TERMINUS_10X20 },
    Font { name: "terminus_11x22", width: 11, height: 22, glyphs: TERMINUS_11X22 },
    Font { name: "terminus_12x24", width: 12, height: 24, glyphs: TERMINUS_12X24 },
    Font { name: "terminus_14x28", width: 14, height: 28, glyphs: TERMINUS_14X28 },
    Font { name: "terminus_16x32", width: 16, height: 32, glyphs: TERMINUS_16X32 },
    Font { name: "terminus_bold_8x14", width: 8, height: 14, glyphs: TERMINUS_BOLD_8X14 },
    Font { name: "terminus_bold_8x16", width: 8, height: 16, glyphs: TERMINUS_BOLD_8X16 },
    Font { name: "terminus_bold_10x18", width: 10, height: 18, glyphs: TERMINUS_BOLD_10X18 },
    Font { name: "terminus_bold_10x20", width: 10, height: 20, glyphs: TERMINUS_BOLD_10X20 },
    Font { name: "terminus_bold_11x22", width: 11, height: 22, glyphs: TERMINUS_BOLD_11X22 },
    Font { name: "terminus_bold_12x24", width: 12, height: 24, glyphs: TERMINUS_BOLD_12X24 },
    Font { name: "terminus_bold_14x28", width: 14, height: 28, glyphs: TERMINUS_BOLD_14X28 },
    Font { name: "terminus_bold_16x32", width: 16, height: 32, glyphs: TERMINUS_BOLD_16X32 },
];
