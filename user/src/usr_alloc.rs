//! Аллокатор heap для user-space (ring 3).
//!
//! Это БИБЛИОТЕЧНЫЙ компонент рантайма `malinka_user`: модуль
//! экспортирует ТИП `UserAllocator`, а `#[global_allocator]`
//! объявляется в каждом бинарнике (см. `user/src/bin/ush.rs`) — по
//! каноническому паттерну no_std (`linked_list_allocator`,
//! `wee_alloc`). Определять `#[global_allocator]` внутри rlib —
//! ошибка: он относится к итоговому бинарнику, а не к библиотеке,
//! и несколько bin, линкующих rlib, получили бы конфликт.
//!
//! Память берётся через syscall `brk` (#12): ядро мапит страницы с
//! `PROT_READ|PROT_WRITE` и `NO_EXECUTE` (W^X, см. `src/syscall/mem.rs`)
//! и обнуляет их. Отдельного `mmap` не требуется.
//!
//! Алгоритм: связный список свободных блоков (free-list), first-fit,
//! с делением блока. Блоки выровнены на 16 байт (см. `round_block`),
//! поэтому и заголовки, и payload всегда выровнены — обращения к
//! `u64`-полям заголовка не нарушают выравнивание.
//!
//! ОГРАНИЧЕНИЯ (зафиксированы сознательно):
//! - `align > 16` и `size == 0` — возврат null (не поддерживается);
//! - коалесценция смежных свободных блоков не выполняется
//!   (фрагментация возможна, UB — нет);
//! - single-threaded: в ring 3 прерывание переключает на ДРУГОЙ
//!   процесс со своим heap, гонки внутри одного процесса нет.
//!
//! Безопасность (правило 12): вся арифметика адресов — checked_*;
//! `dealloc` проверяет границы heap и флаг `used` (от двойного
//! освобождения); размеры кратны 16 — деление не создаёт
//! неевыровненных заголовков.

use crate::sys;
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Аллокатор heap процесса поверх `brk`.
///
/// Пустой ZST: всё состояние — в статиках модуля (один heap на
/// процесс/бинарник). `#[global_allocator]` в бинарнике:
/// `static A: UserAllocator = UserAllocator;`
pub struct UserAllocator;

/// Размер заголовка блока (payload_size+used: u64, next_free: u64).
const HEADER_SIZE: u64 = 16;
/// Минимальный payload: меньше — не делим (остаток уйдёт в дробление).
const MIN_PAYLOAD: u64 = 16;
/// Стартовый шаг роста heap.
const INITIAL_CHUNK: u64 = 64 * 1024;
/// Потолок heap процесса.
const MAX_HEAP: u64 = 16 * 1024 * 1024;

/// Бит `used` в слове `size_and_flags`.
const USED_BIT: u64 = 1 << 63;
/// Маска payload-размера (младшие 63 бита).
const SIZE_MASK: u64 = USED_BIT - 1;

/// Заголовок блока. Layout: 16 байт, выровнен на 8.
#[repr(C)]
struct BlockHeader {
    /// `[63]` = used, `[62:0]` = payload_size (байт, без заголовка).
    size_and_flags: u64,
    /// Адрес заголовка следующего свободного блока (0 = конец списка).
    next_free: u64,
}

const _: () = assert!(core::mem::size_of::<BlockHeader>() == 16);

/// Начало heap (фиксируется при инициализации).
static HEAP_START: AtomicU64 = AtomicU64::new(0);
/// Конец heap (результат последнего успешного `brk`).
static HEAP_END: AtomicU64 = AtomicU64::new(0);
/// Голова free-list (0 = пусто).
static FREE_LIST: AtomicU64 = AtomicU64::new(0);
/// Флаг инициализации.
static INITIALIZED: AtomicBool = AtomicBool::new(false);
/// Текущий шаг роста.
static CHUNK_SIZE: AtomicU64 = AtomicU64::new(INITIAL_CHUNK);

/// Округление размера блока вверх до кратного 16.
///
/// Гарантирует, что `base + HEADER + size` остаётся кратным 16, т.е.
/// следующий заголовок и payload выровнены. Покрывает любой
/// `align <= 16` (максимум, который мы объявляем поддерживаемым).
#[inline]
fn round_block(size: u64) -> u64 {
    (size + 15) & !15
}

unsafe impl GlobalAlloc for UserAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size() as u64;

        // Поддерживаем align <= 16; нулевой размер — не к нам.
        if size == 0 || layout.align() > 16 {
            return core::ptr::null_mut();
        }
        let need = round_block(size);

        if !INITIALIZED.load(Ordering::Acquire) && !init_heap() {
            return core::ptr::null_mut();
        }

        if let Some(ptr) = alloc_from_free_list(need) {
            return ptr;
        }
        alloc_from_new_chunk(need)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() || !INITIALIZED.load(Ordering::Acquire) {
            return;
        }

        let heap_start = HEAP_START.load(Ordering::Relaxed);
        let heap_end = HEAP_END.load(Ordering::Relaxed);
        let addr = ptr as u64;

        // Указатель обязан лежать внутри heap, сразу после заголовка.
        if addr < heap_start + HEADER_SIZE || addr >= heap_end {
            return;
        }
        let header_addr = addr - HEADER_SIZE;
        let header = &mut *(header_addr as *mut BlockHeader);

        // Блок должен быть занят (защита от двойного free).
        if header.size_and_flags & USED_BIT == 0 {
            return;
        }
        let stored = header.size_and_flags & SIZE_MASK;
        // Запрошенный (округлённый) размер не должен превышать хранимый.
        if round_block(layout.size() as u64) > stored {
            return;
        }

        // Освобождаем: сбрасываем used, ставим в голову списка.
        header.size_and_flags = stored;
        header.next_free = FREE_LIST.load(Ordering::Relaxed);
        FREE_LIST.store(header_addr, Ordering::Release);
    }
}

/// Фиксирует базу heap: `brk(0)` возвращает текущий конец (не мапит).
fn init_heap() -> bool {
    let base = sys::brk(0);
    if base <= 0 {
        return false;
    }
    HEAP_START.store(base as u64, Ordering::Relaxed);
    HEAP_END.store(base as u64, Ordering::Relaxed);
    FREE_LIST.store(0, Ordering::Relaxed);
    INITIALIZED.store(true, Ordering::Release);
    true
}

/// First-fit: найти свободный блок `>= need`, при необходимости
/// разделить и вернуть payload.
unsafe fn alloc_from_free_list(need: u64) -> Option<*mut u8> {
    let mut prev: u64 = 0; // 0 = «до головы»
    let mut cur = FREE_LIST.load(Ordering::Relaxed);

    while cur != 0 {
        let header = &mut *(cur as *mut BlockHeader);
        let payload = header.size_and_flags & SIZE_MASK;

        if payload >= need {
            // Хвост, остающийся после отрезания `need` (с заголовком).
            let tail = payload - need;
            if tail >= HEADER_SIZE + MIN_PAYLOAD {
                // Делим: [used:need][free:tail-HEADER].
                let split = cur + HEADER_SIZE + need;
                let sh = &mut *(split as *mut BlockHeader);
                sh.size_and_flags = tail - HEADER_SIZE;
                sh.next_free = header.next_free;

                header.size_and_flags = need | USED_BIT;
                if prev == 0 {
                    FREE_LIST.store(split, Ordering::Release);
                } else {
                    (&mut *(prev as *mut BlockHeader)).next_free = split;
                }
            } else {
                // Остаток мал — берём блок целиком.
                header.size_and_flags |= USED_BIT;
                if prev == 0 {
                    FREE_LIST.store(header.next_free, Ordering::Release);
                } else {
                    (&mut *(prev as *mut BlockHeader)).next_free =
                        header.next_free;
                }
            }
            return Some((cur + HEADER_SIZE) as *mut u8);
        }

        prev = cur;
        cur = header.next_free;
    }
    None
}

/// Расширяет heap через `brk` и отрезает блок `need`.
unsafe fn alloc_from_new_chunk(need: u64) -> *mut u8 {
    let old_end = HEAP_END.load(Ordering::Relaxed);

    // Нужно минимум заголовок + payload.
    let needed = match HEADER_SIZE.checked_add(need) {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };
    let chunk = CHUNK_SIZE.load(Ordering::Relaxed).max(needed);

    // Потолок heap считаем от базы.
    let used = old_end.saturating_sub(HEAP_START.load(Ordering::Relaxed));
    if used.saturating_add(chunk) > MAX_HEAP {
        return core::ptr::null_mut();
    }
    let new_brk = match old_end.checked_add(chunk) {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };

    let result = sys::brk(new_brk);
    if result < 0 {
        return core::ptr::null_mut();
    }
    let new_end = result as u64;
    // Ядро мапит до страницы: фактический доступный конец не ниже
    // запрошенного. Если вернулось меньше — роста нет.
    if new_end < new_brk {
        return core::ptr::null_mut();
    }
    HEAP_END.store(new_end, Ordering::Relaxed);

    // Следующий шаг роста — удвоение с потолком.
    CHUNK_SIZE.store((chunk.saturating_mul(2)).min(MAX_HEAP / 4), Ordering::Relaxed);

    let header = &mut *(old_end as *mut BlockHeader);
    let payload = new_end - old_end - HEADER_SIZE;
    header.size_and_flags = payload | USED_BIT;
    header.next_free = 0;

    // Остаток после отрезания `need` — в free-list.
    let tail = payload - need;
    if tail >= HEADER_SIZE + MIN_PAYLOAD {
        let split = old_end + HEADER_SIZE + need;
        let sh = &mut *(split as *mut BlockHeader);
        sh.size_and_flags = tail - HEADER_SIZE;
        sh.next_free = FREE_LIST.load(Ordering::Relaxed);
        FREE_LIST.store(split, Ordering::Release);

        header.size_and_flags = need | USED_BIT;
    }

    (old_end + HEADER_SIZE) as *mut u8
}
