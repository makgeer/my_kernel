//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): syscall обновления ядра.
//!
//! SYS_KUPDATE (1001): пользовательский процесс передаёт образ нового
//! ядра в буфере, ядро проверяет ELF64/x86_64 и пишет его в
//! staging-область на диске (см. src/update.rs).
//!
//! Аргументы:
//!   a0 (rdi) — user-указатель на образ;
//!   a1 (rsi) — длина образа в байтах.
//! Возврат: 0 при успехе, -errno при ошибке.
//!
//! Безопасность (п.12):
//!   - длина проверяется до аллокации (0 < len <= MAX_IMAGE_SIZE);
//!   - user-диапазон проверяется user_range_valid и копируется только
//!     через copy_from_user;
//!   - образ валидируется как ELF64 x86_64 до записи на диск.

use alloc::vec;

use crate::syscall::{errno, SyscallContext};
use crate::usercopy::{copy_from_user, user_range_valid};

pub fn sys_kupdate(ctx: &mut SyscallContext) -> i64 {
    let buf_addr = ctx.args.arg(0);
    let len = ctx.args.arg(1);

    // Пустой образ и переполнение длины — ошибка аргумента.
    if len == 0 || len > crate::update::MAX_IMAGE_SIZE as u64 {
        return -errno::EINVAL;
    }
    // len уже ограничен MAX_IMAGE_SIZE (6 МБ), поэтому as usize
    // безопасен на x86_64 и не переполняет адресное пространство.
    let len = len as usize;

    if !user_range_valid(buf_addr, len, false) {
        return -errno::EFAULT;
    }

    let mut image = vec![0u8; len];
    if !copy_from_user(image.as_mut_ptr(), buf_addr, len) {
        return -errno::EFAULT;
    }

    match crate::update::update_kernel(&image) {
        Ok(()) => 0,
        Err(e) => -e.errno(),
    }
}
