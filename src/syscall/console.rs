//! Консольный ввод-вывод для системных вызовов.
//!
//! stdin: буфер клавиатуры (IRQ1) + COM1 (если драйвер не захватил IRQ4).
//! stdout: VGA + framebuffer + COM1 через `print!`.

use crate::interrupts::KEYBOARD_BUFFER;

/// Забирает до `count` доступных байт ввода без блокировки.
///
/// Источники:
/// - буфер клавиатуры (PS/2, IRQ1, а также user-space keyboardd через IPC);
/// - COM1, если IRQ4 не захвачен user-space драйвером seriald.
pub fn try_read(buf: &mut [u8]) -> usize {
    let count = buf.len();
    let mut n = 0usize;

    {
        let mut kb = KEYBOARD_BUFFER.lock();
        while n < count {
            match kb.first() {
                Some(b) => {
                    buf[n] = *b;
                    kb.remove(0);
                    n += 1;
                }
                None => break,
            }
        }
    }

    while n < count
        && crate::process_manager::irq_owner(4).is_none()
        && crate::serial::serial_has_data()
    {
        buf[n] = crate::serial::serial_read();
        n += 1;
    }

    n
}

/// Есть ли доступные данные на входе (без извлечения).
///
/// Используется poll: проверяет, готов ли stdin (fd 0). Извлечение
/// данных — только через try_read, иначе poll "съест" ввод.
pub fn has_input() -> bool {
    if KEYBOARD_BUFFER.lock().first().is_some() {
        return true;
    }
    crate::process_manager::irq_owner(4).is_none() && crate::serial::serial_has_data()
}

/// Блокирующее чтение: ждёт появления хотя бы одного байта.
///
/// Используется как fallback, когда в системе нет других готовых
/// процессов и переключение невозможно. Прерывания разрешаются
/// (`sti; hlt`) — IRQ1/IRQ4 разбудят CPU.
pub fn blocking_read(buf: &mut [u8]) -> usize {
    loop {
        let n = try_read(buf);
        if n > 0 {
            return n;
        }
        unsafe {
            core::arch::asm!(
                "sti",
                "hlt",
                options(nomem, nostack, preserves_flags)
            );
        }
    }
}

/// Выводит байты в консоль (VGA + framebuffer + COM1).
///
/// Непечатные символы (кроме \n \r \t) заменяются на '.', чтобы
/// бинарные данные не ломали терминал.
pub fn write(data: &[u8]) {
    for &b in data {
        let c = match b {
            b'\n' | b'\r' | 0x09 | 0x20..=0x7e => b as char,
            _ => '.',
        };
        crate::print!("{}", c);
    }
}
