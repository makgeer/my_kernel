//! Безопасная работа с пользовательской памятью из ядра.
//!
//! Аналог Linux `copy_from_user` / `copy_to_user` / `access_ok`.
//! Все системные вызовы обязаны проверять user-указатели через этот
//! модуль: ядро не должно напрямую разыменовывать адреса ring 3.
//!
//! ВАЖНО про адресное пространство: обработчик syscall (int 0x80)
//! вызывается с активной CR3 = P4 процесса (CPU не меняет CR3 при
//! прерывании). Поэтому `paging::flags_at()` проверяет адреса именно в
//! адресном пространстве процесса, а запись/чтение по user-адресам
//! работает напрямую.

use x86_64::structures::paging::page_table::PageTableFlags;

/// Canonical user space (lower half): бит 47 = 0.
/// Всё выше — higher-half ядра (и Limine-маппинги), user-буферы там
/// запрещены, даже если страница замаплена.
const USER_SPACE_TOP: u64 = 0x0000_8000_0000_0000;

/// Максимальная длина пути/строки, принимаемой из user space.
pub const MAX_USER_STRING: usize = 256;

/// Проверяет, что адрес лежит в canonical user space.
pub fn addr_in_user_space(addr: u64) -> bool {
    addr < USER_SPACE_TOP
}

/// Проверяет диапазон `[addr, addr+len)` в user space процесса:
/// - не выходит за границы canonical lower half;
/// - не переполняет u64 (`addr + len`);
/// - каждая затронутая страница замаплена (PRESENT) и доступна из ring 3
///   (USER_ACCESSIBLE);
/// - если `need_write` — страницы доступны на запись (WRITABLE).
///
/// Вызывается ДО копирования/записи — защита от передачи ядру адресов
/// kernel-памяти, VGA-буфера или unmapped областей.
pub fn user_range_valid(addr: u64, len: usize, need_write: bool) -> bool {
    if len == 0 {
        return true;
    }
    if !addr_in_user_space(addr) {
        return false;
    }
    let end = match addr.checked_add(len as u64) {
        Some(e) => e,
        None => return false,
    };
    // Идём по страницам: каждая должна быть замаплена с нужными флагами.
    let mut page = addr & !0xFFF;
    while page < end {
        let flags = match crate::paging::flags_at(page) {
            Some(f) => f,
            None => return false,
        };
        if !flags.contains(PageTableFlags::PRESENT)
            || !flags.contains(PageTableFlags::USER_ACCESSIBLE)
        {
            return false;
        }
        if need_write && !flags.contains(PageTableFlags::WRITABLE) {
            return false;
        }
        page += 0x1000;
    }
    true
}

/// Копирует `len` байт из user space (адрес `addr`) в kernel-буфер `dst`.
/// Возвращает false, если диапазон не валиден (копирование не выполнено).
pub fn copy_from_user(dst: *mut u8, addr: u64, len: usize) -> bool {
    if !user_range_valid(addr, len, false) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(addr as *const u8, dst, len);
    }
    true
}

/// Копирует `len` байт из kernel-буфера `src` в user space (адрес `addr`).
/// Возвращает false, если диапазон не валиден (копирование не выполнено).
pub fn copy_to_user(src: *const u8, addr: u64, len: usize) -> bool {
    if !user_range_valid(addr, len, true) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src, addr as *mut u8, len);
    }
    true
}

/// Копирует NUL-terminated строку из user space в kernel-буфер.
///
/// Возвращает длину строки без завершающего NUL или None, если:
/// - адрес не в user space;
/// - строка не завершена NUL в пределах `max` байт;
/// - встретилась невалидная страница.
pub fn copy_cstr_from_user(addr: u64, buf: &mut [u8]) -> Option<usize> {
    if buf.is_empty() || !addr_in_user_space(addr) {
        return None;
    }
    let max = buf.len().min(MAX_USER_STRING);
    for i in 0..max {
        if !user_range_valid(addr + i as u64, 1, false) {
            return None;
        }
        let b = unsafe { core::ptr::read_volatile((addr + i as u64) as *const u8) };
        if b == 0 {
            return Some(i);
        }
        buf[i] = b;
    }
    None
}
