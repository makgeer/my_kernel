// ============================================================================
// src/video.rs — единый модуль вывода: макросы print!/println! + framebuffer.
//
// 2026-08-22: объединение vga.rs (макросы) и vesa.rs (framebuffer) в один
// файл. Весь вывод ядра — здесь: макросы пишут в terminal::TERMINAL,
// а framebuffer-функции (шрифт 8x16, draw_char_ex, clear_screen,
// set_framebuffer) используются терминалом для рендера на экран.
//
// Старые файлы vga.rs и vesa.rs перенесены в arhiv/src_bak/.
// ============================================================================

// ============================================================================
// ЧАСТЬ 1: Макросы вывода print!/println!
// Пишут в terminal::TERMINAL, который сам распределяет вывод по
// VGA (0xB8000) + Serial COM1 + Framebuffer.
// ============================================================================

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::terminal::TERMINAL.lock(), $($arg)*);
    }};
}

#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

// ============================================================================
// ЧАСТЬ 2: Framebuffer (через Limine)
// ============================================================================

// --- Глобальные statics для framebuffer (заполняются set_framebuffer) ---

static mut VESA_FRAMEBUFFER: *mut u32 = 0 as *mut u32;
static mut VESA_PITCH: u16 = 0;
static mut VESA_WIDTH: u16 = 0;
static mut VESA_HEIGHT: u16 = 0;

/// Устанавливает framebuffer, полученный от Limine.
/// Заполняет глобальные static'ы, которые использует draw_char_ex
/// и clear_screen.
#[cfg(feature = "fb")]
pub fn set_framebuffer(addr: *mut u32, pitch: u32, width: u32, height: u32) {
    unsafe {
        VESA_FRAMEBUFFER = addr;
        VESA_PITCH = pitch as u16;
        VESA_WIDTH = width as u16;
        VESA_HEIGHT = height as u16;
    }
}

/// Диагностика: (адрес, ширина, высота, pitch) текущего framebuffer.
/// Нужна для проверки, что Limine выдал корректные параметры режима.
#[cfg(feature = "fb")]
pub fn fb_debug_state() -> (usize, usize, usize, usize) {
    unsafe {
        (
            VESA_FRAMEBUFFER as usize,
            VESA_WIDTH as usize,
            VESA_HEIGHT as usize,
            VESA_PITCH as usize,
        )
    }
}

/// Размер framebuffer в пикселях. Нужен для подбора шрифта и проверки,
/// что выбранная сетка символов помещается на экран.
#[cfg(feature = "fb")]
pub fn fb_size() -> (usize, usize) {
    unsafe { (VESA_WIDTH as usize, VESA_HEIGHT as usize) }
}

/// Диагностика: чтение пикселя framebuffer по линейному смещению (в u32).
/// Сравнение с записанным значением показывает, доступна ли видеопамять.
#[cfg(feature = "fb")]
pub fn fb_read_px(offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile(VESA_FRAMEBUFFER.add(offset)) }
}

/// Физический адрес начала framebuffer (для mmap).
///
/// `VESA_FRAMEBUFFER` — виртуальный адрес в HHDM, поэтому физический
/// получается вычитанием HHDM offset. None — framebuffer не настроен
/// (сборка no-fb или Limine не выдал режим).
#[cfg(feature = "fb")]
pub fn fb_phys_addr() -> Option<u64> {
    unsafe {
        if VESA_FRAMEBUFFER.is_null() {
            return None;
        }
        Some((VESA_FRAMEBUFFER as u64).wrapping_sub(crate::paging::hhdm_offset()))
    }
}

/// Размер framebuffer в байтах (pitch * height).
#[cfg(feature = "fb")]
pub fn fb_byte_size() -> usize {
    unsafe { VESA_PITCH as usize * VESA_HEIGHT as usize }
}

// --- Шрифты ---

/// Индекс текущего шрифта в `fonts::FONTS`.
///
/// Шрифты не масштабируются: для крупного текста берётся шрифт с
/// большими глифами (16x32), а не растянутый 8x16 — растяжение даёт
/// ступенчатые «квадратные» буквы. Выбор выполняет select_font().
static mut FONT_INDEX: usize = 2; // terminus_8x16 по умолчанию

/// Текущий шрифт.
pub fn current_font() -> &'static crate::fonts::Font {
    let idx = unsafe { FONT_INDEX };
    &crate::fonts::FONTS[idx.min(crate::fonts::FONTS.len() - 1)]
}

/// Выбирает самый крупный шрифт, при котором сетка `cols`x`rows`
/// целиком помещается в framebuffer.
///
/// Вызывать после set_framebuffer. Пример: при 1024x768 для 80x25
/// подходит 12x24 (960x600), при 1280x1024 — 16x32 (1280x800).
#[cfg(feature = "fb")]
pub fn select_font(cols: usize, rows: usize) {
    let (w, h) = unsafe { (VESA_WIDTH as usize, VESA_HEIGHT as usize) };
    if w == 0 || h == 0 {
        return;
    }
    let mut best = 0usize;
    let mut best_area = 0usize;
    for (i, font) in crate::fonts::FONTS.iter().enumerate() {
        if font.width * cols <= w && font.height * rows <= h {
            // При равном размере оставляем первый (обычный, не bold):
            // в FONTS обычные начертания идут перед жирными.
            let area = font.width * font.height;
            if area > best_area {
                best = i;
                best_area = area;
            }
        }
    }
    unsafe {
        FONT_INDEX = best;
    }
}

/// Принудительно задаёт шрифт по имени (для команды shell `font`).
///
/// Возвращает false, если шрифт с таким именем не найден.
pub fn set_font_by_name(name: &str) -> bool {
    for (i, font) in crate::fonts::FONTS.iter().enumerate() {
        if font.name == name {
            unsafe {
                FONT_INDEX = i;
            }
            return true;
        }
    }
    false
}

/// Ширина ячейки символа в пикселях (из текущего шрифта).
pub fn cell_width() -> usize {
    current_font().width
}

/// Высота ячейки символа в пикселях (из текущего шрифта).
pub fn cell_height() -> usize {
    current_font().height
}

/// Рисует символ с заданными цветами текста (fg) и фона (bg) в формате RGB.
/// Заливает ВСЮ ячейку фоном bg, а точки глифа — цветом fg.
/// Используется терминалом (terminal.rs) для отрисовки цветных ячеек
/// экранного буфера с произвольным фоном.
pub fn draw_char_ex(c: char, x: usize, y: usize, fg: u32, bg: u32) {
    unsafe {
        if x >= VESA_WIDTH as usize || y >= VESA_HEIGHT as usize {
            return;
        }
        let font = current_font();
        // Индекс глифа = код ASCII. Для символов вне печатного диапазона
        // рисуем '?' — раньше они молча превращались в последний глиф ('~').
        let char_idx = if (32..=126).contains(&(c as u32)) {
            c as usize
        } else {
            b'?' as usize
        };
        // Каждая строка глифа — u16 big-endian: старший бит = левый пиксель.
        let glyph_start = char_idx * font.height * 2;
        for row in 0..font.height {
            let off = glyph_start + row * 2;
            let bits = ((font.glyphs[off] as u16) << 8) | font.glyphs[off + 1] as u16;
            let py = y + row;
            if py >= VESA_HEIGHT as usize {
                break;
            }
            let row_base = py * (VESA_PITCH as usize / 4);
            for col in 0..font.width {
                let px = x + col;
                if px >= VESA_WIDTH as usize {
                    break;
                }
                // Левый пиксель — бит 15, правый — 15 - (width - 1).
                let is_fg = (bits & (1 << (15 - col))) != 0;
                *VESA_FRAMEBUFFER.offset((row_base + px) as isize) =
                    if is_fg { fg } else { bg };
            }
        }
    }
}

/// Рисует курсор в виде вертикальной черты в ЛЕВОМ краю ячейки.
///
/// Курсор накладывается поверх символа, а не занимает отдельную ячейку:
/// символ остаётся на своём месте, черта рисуется по его левым пикселям.
/// Так выглядит beam-курсор в обычных терминалах — символ виден позади
/// курсора, а не сдвинут вбок.
///
/// Ширина черты — 2 пикселя, высота — вся высота ячейки текущего шрифта.
/// `x`/`y` — левый верхний угол ячейки.
pub fn draw_cursor_beam(x: usize, y: usize, color: u32) {
    unsafe {
        // В сборке no-fb framebuffer не инициализирован (ширина 0).
        if VESA_WIDTH == 0 || VESA_HEIGHT == 0 {
            return;
        }
        let beam_w = 2;
        let height = cell_height();
        for dy in 0..height {
            let py = y + dy;
            if py >= VESA_HEIGHT as usize {
                break;
            }
            let row_base = py * (VESA_PITCH as usize / 4);
            for dx in 0..beam_w {
                let px = x + dx;
                if px < VESA_WIDTH as usize {
                    *VESA_FRAMEBUFFER.offset((row_base + px) as isize) = color;
                }
            }
        }
    }
}

/// Очищает экран заданным цветом
#[cfg(feature = "fb")]
pub fn clear_screen(color: u32) {
    unsafe {
        let total_pixels = (VESA_WIDTH as usize) * (VESA_HEIGHT as usize);
        for i in 0..total_pixels {
            *VESA_FRAMEBUFFER.offset(i as isize) = color;
        }
    }
}
