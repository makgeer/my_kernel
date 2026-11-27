//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): str* — строковые
//! операции для libk.
//!
//! Работают с байтовыми срезами (C-строки — до NUL). Не паникуют:
//! при нехватке места возвращают None или усечённый результат.

/// Длина C-строки (до первого NUL или до конца среза).
pub fn strlen(s: &[u8]) -> usize {
    s.iter().position(|&b| b == 0).unwrap_or(s.len())
}

/// Длина C-строки, но не больше `max`.
pub fn strnlen(s: &[u8], max: usize) -> usize {
    let limit = s.len().min(max);
    s[..limit].iter().position(|&b| b == 0).unwrap_or(limit)
}

/// Сравнивает две C-строки (до NUL).
///
/// Возвращает 0 при равенстве, <0 если a < b, >0 если a > b.
pub fn strcmp(a: &[u8], b: &[u8]) -> i32 {
    let la = strlen(a);
    let lb = strlen(b);
    let n = la.min(lb);
    for i in 0..n {
        if a[i] != b[i] {
            return a[i] as i32 - b[i] as i32;
        }
    }
    la as i32 - lb as i32
}

/// Сравнивает не более `n` байт двух C-строк.
pub fn strncmp(a: &[u8], b: &[u8], n: usize) -> i32 {
    let limit = n.min(a.len()).min(b.len());
    for i in 0..limit {
        if a[i] != b[i] {
            return a[i] as i32 - b[i] as i32;
        }
        // Совпавший NUL — строки равны.
        if a[i] == 0 {
            return 0;
        }
    }
    if n <= limit {
        0
    } else {
        // Одна строка закончилась раньше другой.
        let la = strlen(a);
        let lb = strlen(b);
        la as i32 - lb as i32
    }
}

/// Копирует C-строку `src` в `dst` вместе с NUL.
///
/// Возвращает длину скопированной строки без NUL либо None, если
/// в `dst` не помещается строка + NUL.
pub fn strcpy(dst: &mut [u8], src: &[u8]) -> Option<usize> {
    let n = strlen(src);
    // Нужно n байт + завершающий NUL.
    let total = n.checked_add(1)?;
    if dst.len() < total {
        return None;
    }
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
    Some(n)
}

/// Копирует не более `n` байт C-строки; гарантирует NUL, если
/// `dst` непустой. Возвращает длину результата без NUL.
pub fn strncpy(dst: &mut [u8], src: &[u8], n: usize) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let limit = n.min(dst.len().saturating_sub(1));
    let mut i = 0usize;
    while i < limit {
        let b = src.get(i).copied().unwrap_or(0);
        if b == 0 {
            break;
        }
        dst[i] = b;
        i += 1;
    }
    dst[i] = 0;
    i
}

/// Дописывает C-строку `src` в конец C-строки `dst`.
///
/// Возвращает новую длину без NUL либо None, если не помещается.
pub fn strcat(dst: &mut [u8], src: &[u8]) -> Option<usize> {
    let cur = strlen(dst);
    let add = strlen(src);
    let total = cur.checked_add(add)?.checked_add(1)?;
    if dst.len() < total {
        return None;
    }
    dst[cur..cur + add].copy_from_slice(&src[..add]);
    dst[cur + add] = 0;
    Some(cur + add)
}

/// Разбирает десятичное целое со знаком из C-строки.
///
/// Возвращает None, если строка пустая или не содержит цифр.
/// Переполнение насыщается на границах i64 (MIN/MAX).
pub fn atoi(s: &[u8]) -> Option<i64> {
    let mut i = 0usize;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let mut negative = false;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        negative = s[i] == b'-';
        i += 1;
    }
    let mut value: i64 = 0;
    let mut digits = 0usize;
    while i < s.len() && s[i].is_ascii_digit() {
        let d = (s[i] - b'0') as i64;
        // Насыщение вместо паники/переполнения.
        value = match value.checked_mul(10).and_then(|v| v.checked_add(d)) {
            Some(v) => v,
            None => {
                return Some(if negative { i64::MIN } else { i64::MAX });
            }
        };
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(if negative { -value } else { value })
}

/// Форматирует i64 в десятичную C-строку в `buf`.
///
/// Возвращает длину результата без NUL либо None, если буфер мал.
pub fn itoa(value: i64, buf: &mut [u8]) -> Option<usize> {
    // Временный буфер под цифры: 20 цифр i64 + знак + NUL.
    let mut tmp = [0u8; 24];
    let mut pos = tmp.len();
    let negative = value < 0;
    // Работаем с модулем в u64, чтобы корректно обработать i64::MIN.
    let mut v: u64 = if negative {
        (value as i128).unsigned_abs() as u64
    } else {
        value as u64
    };
    if v == 0 {
        pos -= 1;
        tmp[pos] = b'0';
    }
    while v > 0 {
        pos -= 1;
        tmp[pos] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    if negative {
        pos -= 1;
        tmp[pos] = b'-';
    }
    let len = tmp.len() - pos;
    let total = len.checked_add(1)?;
    if buf.len() < total {
        return None;
    }
    buf[..len].copy_from_slice(&tmp[pos..]);
    buf[len] = 0;
    Some(len)
}
