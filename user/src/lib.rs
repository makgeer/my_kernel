//! Malinka user-space runtime.
//!
//! Общие модули для программ ring 3: обёртки системных вызовов и
//! построчный редактор. Программы собираются rustc напрямую
//! (см. `build.rs` ядра) и линкуются скриптом `user/ush.ld`.

#![no_std]

pub mod line;
pub mod sys;
pub mod usr_alloc;
