//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): Spinlock<T>.
//!
//! Обёртка над `spin::Mutex<T>` с явным `try_lock`. В отличие от
//! `spin::MutexGuard`, `try_lock` возвращает `Option<G>`, позволяя
//! проверить занятость без блокировки.

use spin::Mutex;
use spin::MutexGuard;

/// Блокировка, которая не спит — только циклическое ожидание.
///
/// Обёртка над `spin::Mutex` из crate `spin`.
pub struct Spinlock<T> {
    inner: Mutex<T>,
}

// SAFETY: Spinlock<T> не использует UnsafeCell напрямую — он
// обёрнут внутри spin::Mutex<T>, который гарантирует
// корректное взаимодействие с прерываниями и атомарными
/// операциями.
unsafe impl<T: Send> Send for Spinlock<T> {}
unsafe impl<T: Send> Sync for Spinlock<T> {}

impl<T> Spinlock<T> {
    /// Создаёт блокировку с исходным значением `value`.
    pub const fn new(value: T) -> Self {
        Self {
            inner: Mutex::new(value),
        }
    }

    /// Блокирует, ожидая освобождения (спин).
    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.inner.lock()
    }

    /// Пытается заблокировать без ожидания.
    ///
    /// Возвращает Some(Guard), если удалось захватить, либо None,
    /// если блокировка занята.
    #[allow(dead_code)]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        self.inner.try_lock()
    }

    /// Возвращает true, если блокировка в данный момент занята.
    #[allow(dead_code)]
    pub fn is_locked(&self) -> bool {
        self.inner.try_lock().is_none()
    }
}
