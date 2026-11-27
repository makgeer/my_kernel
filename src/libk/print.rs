//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): функции вывода libk.
//!
//! Тонкий слой над макросами `print!`/`println!`: единая точка для
//! кода ядра. Пишет в terminal::TERMINAL (VGA + serial + framebuffer).

/// Выводит строку без перевода строки.
pub fn print_str(s: &str) {
    crate::print!("{}", s);
}

/// Выводит строку с переводом строки.
pub fn print_line(s: &str) {
    crate::println!("{}", s);
}

/// Выводит беззнаковое число в десятичном виде.
pub fn print_u64(v: u64) {
    crate::print!("{}", v);
}

/// Выводит знаковое число в десятичном виде.
pub fn print_i64(v: i64) {
    crate::print!("{}", v);
}

/// Выводит число в шестнадцатеричном виде с префиксом 0x
/// (минимум 16 цифр — удобно для адресов).
pub fn print_hex(v: u64) {
    crate::print!("0x{:016x}", v);
}

/// Выводит boolean как true/false.
pub fn print_bool(v: bool) {
    crate::print!("{}", v);
}

/// Выводит байт как печатный символ (непечатные — '.').
pub fn print_byte(b: u8) {
    let c = match b {
        b'\n' | b'\r' | 0x20..=0x7e => b as char,
        _ => '.',
    };
    crate::print!("{}", c);
}

/// Выводит срез байт как текст (непечатные — '.').
pub fn print_bytes(data: &[u8]) {
    for &b in data {
        print_byte(b);
    }
}
