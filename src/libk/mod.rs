//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): libk — базовая
//! библиотека ядра.
//!
//! Единый модуль для примитивов, которые раньше были размазаны по
//! файлам ядра:
//!   - `mem`      — memcpy/memset/memmove/memcmp/bzero;
//!   - `str`      — strlen/strcmp/strcpy/atoi/itoa и т.п.;
//!   - `spinlock` — Spinlock<T> с try_lock;
//!   - `print`    — функции вывода (str/num/hex) поверх print!.
//!
//! Принципы (п.12 «безопасный код»):
//!   - никаких unchecked индексов и арифметики: все границы
//!     проверяются, переполнения — через checked_*;
//!   - функции не паникуют: при нехватке места возвращают None или
//!     усечённый результат;
//!   - unsafe — только в memmove_raw (перекрывающиеся области) и с
//!     комментарием // SAFETY.

#![allow(dead_code)]

pub mod mem;
pub mod print;
pub mod spinlock;
pub mod str;

// Реэкспорт макросов вывода: libk — единая точка входа для кода ядра.
#[allow(unused_imports)]
pub use crate::{print, println};
