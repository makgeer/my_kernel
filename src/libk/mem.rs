//! mem* — операции с
//! памятью для libk.
//!
//! Все функции работают со срезами и не паникуют:
//!   - длина операции = min(len(dst), len(src)) — усечение вместо паники;
//!   - memmove_raw — единственная unsafe-функция (перекрытие областей),
//!     с явным контрактом для вызывающего.

/// Копирует `min(dst.len(), src.len())` байт из `src` в `dst`.
///
/// Возвращает число скопированных байт. Области НЕ должны пересекаться;
/// для пересекающихся используйте `memmove_raw`.
pub fn memcpy(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    // copy_from_slice безопасен: n не превышает обе длины.
    dst[..n].copy_from_slice(&src[..n]);
    n
}

/// Заполняет `dst` байтом `value`. Возвращает число записанных байт.
pub fn memset(dst: &mut [u8], value: u8) -> usize {
    for b in dst.iter_mut() {
        *b = value;
    }
    dst.len()
}

/// Обнуляет `dst` (аналог bzero). Возвращает число байт.
pub fn bzero(dst: &mut [u8]) -> usize {
    memset(dst, 0)
}

/// Сравнивает `min(a.len(), b.len())` байт.
///
/// Возвращает 0 при равенстве, <0 если a < b, >0 если a > b
/// (как memcmp из libc).
pub fn memcmp(a: &[u8], b: &[u8]) -> i32 {
    let n = a.len().min(b.len());
    for i in 0..n {
        // i < n <= обеих длин — индексация безопасна.
        if a[i] != b[i] {
            return a[i] as i32 - b[i] as i32;
        }
    }
    // Префикс совпал: сравниваем длины (короткий срез меньше).
    a.len() as i32 - b.len() as i32
}

/// Копирует `min(dst.len(), src.len())` байт с поддержкой перекрытия.
///
/// # Safety
/// - `dst` и `src` обязаны указывать на валидные области памяти
///   длиной не менее `n` байт (вызывающий гарантирует это сам);
/// - `dst` должен быть доступен на запись;
/// - области могут пересекаться.
///
/// Внутри используется core::ptr::copy — семантика memmove.
pub unsafe fn memmove_raw(dst: *mut u8, src: *const u8, n: usize) {
    // SAFETY: контракт функции перекладывает валидность областей и
    // длину n на вызывающего; core::ptr::copy корректно обрабатывает
    // перекрытие (копирует как memmove).
    unsafe {
        core::ptr::copy(src, dst, n);
    }
}

/// Безопасный memmove для непересекающихся срезов (семантика memcpy).
/// Для пересекающихся областей используйте `memmove_raw`.
pub fn memmove(dst: &mut [u8], src: &[u8]) -> usize {
    memcpy(dst, src)
}
