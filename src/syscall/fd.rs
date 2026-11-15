//! Таблица файловых дескрипторов на процесс и открытые файлы.
//!
//! Модель простая и достаточная для учебного ядра:
//! - у каждого слота процесса есть `FdTable` (16 дескрипторов);
//! - fd 0/1/2 — консоль (stdin/stdout/stderr);
//! - файлы VFS открываются в глобальную таблицу `OPEN_FILES`, а fd
//!   хранит индекс и текущую позицию;
//! - каталоги хранят список имён для `getdents`.
//!
//! Данные файлов копируются в `Vec<u8>` при `open`: VFS в текущей
//! реализации хранит файлы целиком в памяти, поэтому отдельный
//! page-cache не нужен.

use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::process_manager::MAX_PROCESSES;

/// Максимальное число файловых дескрипторов на процесс.
pub const MAX_FDS: usize = 16;

/// Тип файлового дескриптора.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FdKind {
    /// Свободный слот.
    Free,
    /// Стандартный ввод (клавиатура + COM1).
    ConsoleIn,
    /// Стандартный вывод (VGA + framebuffer + COM1).
    ConsoleOut,
    /// Обычный файл VFS.
    Vfs,
    /// Каталог VFS.
    Directory,
    /// Framebuffer (mmap/ioctl).
    FrameBuffer,
}

/// Запись таблицы дескрипторов.
#[derive(Clone, Copy)]
pub struct FdEntry {
    pub kind: FdKind,
    /// Индекс в `OPEN_FILES` для Vfs/Directory.
    pub index: u16,
    /// Текущая позиция для файла.
    pub offset: u64,
    /// Флаги open (O_RDONLY/O_WRONLY/O_RDWR/...).
    pub flags: u32,
}

impl FdEntry {
    pub const fn free() -> Self {
        Self {
            kind: FdKind::Free,
            index: 0,
            offset: 0,
            flags: 0,
        }
    }

    pub const fn console_in() -> Self {
        Self {
            kind: FdKind::ConsoleIn,
            index: 0,
            offset: 0,
            flags: 0,
        }
    }

    pub const fn console_out() -> Self {
        Self {
            kind: FdKind::ConsoleOut,
            index: 0,
            offset: 0,
            flags: 1,
        }
    }
}

/// Таблица дескрипторов одного процесса.
#[derive(Clone, Copy)]
pub struct FdTable {
    pub entries: [FdEntry; MAX_FDS],
}

impl FdTable {
    pub const fn new() -> Self {
        Self {
            entries: [FdEntry::free(); MAX_FDS],
        }
    }

    /// Инициализирует стандартные потоки (0, 1, 2).
    pub fn init_stdio(&mut self) {
        self.entries[0] = FdEntry::console_in();
        self.entries[1] = FdEntry::console_out();
        self.entries[2] = FdEntry::console_out();
    }

    /// Выделяет свободный дескриптор.
    pub fn alloc(&mut self, entry: FdEntry) -> Option<usize> {
        for (fd, slot) in self.entries.iter_mut().enumerate() {
            if slot.kind == FdKind::Free {
                *slot = entry;
                return Some(fd);
            }
        }
        None
    }

    pub fn get(&self, fd: usize) -> Option<FdEntry> {
        self.entries.get(fd).copied().filter(|e| e.kind != FdKind::Free)
    }

    pub fn get_mut(&mut self, fd: usize) -> Option<&mut FdEntry> {
        self.entries
            .get_mut(fd)
            .filter(|e| e.kind != FdKind::Free)
    }

    pub fn close(&mut self, fd: usize) -> Option<FdEntry> {
        let entry = self.get(fd)?;
        self.entries[fd] = FdEntry::free();
        Some(entry)
    }
}

/// Глобальная таблица fd-таблиц по слотам процессов.
static FD_TABLES: Mutex<[FdTable; MAX_PROCESSES]> =
    Mutex::new([FdTable::new(); MAX_PROCESSES]);

/// Открытый файл VFS.
pub struct OpenFile {
    /// Содержимое файла (изменяется при write).
    pub data: Vec<u8>,
    /// Имя для диагностики.
    pub name: String,
    /// Разрешена ли запись.
    pub writable: bool,
    /// Элементы каталога: (имя, тип 4=dir, 8=file).
    pub dir_entries: Vec<(String, u8)>,
}

/// Глобальная таблица открытых файлов.
static OPEN_FILES: Mutex<Vec<Option<OpenFile>>> = Mutex::new(Vec::new());

/// Инициализирует fd-таблицу процесса (stdin/stdout/stderr).
pub fn init_process(pid: usize) {
    if let Some(slot) = crate::process_manager::slot_of_pid(pid) {
        let mut tables = FD_TABLES.lock();
        tables[slot] = FdTable::new();
        tables[slot].init_stdio();
    }
}

/// Возвращает fd-таблицу текущего процесса.
fn with_current_table<R>(f: impl FnOnce(&mut FdTable) -> R) -> Option<R> {
    let slot = crate::process_manager::current_slot()?;
    let mut tables = FD_TABLES.lock();
    Some(f(&mut tables[slot]))
}

/// Выделяет fd в таблице текущего процесса.
pub fn alloc(entry: FdEntry) -> Option<usize> {
    with_current_table(|t| t.alloc(entry))?
}

/// Возвращает запись fd текущего процесса.
pub fn get(fd: usize) -> Option<FdEntry> {
    with_current_table(|t| t.get(fd))?
}

/// Обновляет запись fd (например, offset после read/write).
pub fn update(fd: usize, entry: FdEntry) {
    let _ = with_current_table(|t| {
        if let Some(slot) = t.entries.get_mut(fd) {
            *slot = entry;
        }
    });
}

/// Закрывает fd текущего процесса. Возвращает запись для освобождения
/// ресурсов (файл в OPEN_FILES).
pub fn close(fd: usize) -> Option<FdEntry> {
    with_current_table(|t| t.close(fd))?
}

/// Регистрирует открытый файл и возвращает его индекс.
pub fn add_open_file(file: OpenFile) -> Option<u16> {
    let mut files = OPEN_FILES.lock();
    for (i, slot) in files.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(file);
            return Some(i as u16);
        }
    }
    files.push(Some(file));
    Some((files.len() - 1) as u16)
}

/// Удаляет открытый файл по индексу.
pub fn remove_open_file(index: u16) {
    let mut files = OPEN_FILES.lock();
    if let Some(slot) = files.get_mut(index as usize) {
        *slot = None;
    }
}

/// Выполняет операцию над открытым файлом.
pub fn with_open_file<R>(index: u16, f: impl FnOnce(&mut OpenFile) -> R) -> Option<R> {
    let mut files = OPEN_FILES.lock();
    files.get_mut(index as usize)?.as_mut().map(f)
}
