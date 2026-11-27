//! НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): обновление ядра.
//!
//! Алгоритм (вызывается из shell и из syscall SYS_KUPDATE=1001):
//!
//!   1. Принять образ нового ядра (байты из VFS или из user-буфера).
//!   2. Проверить границы размера (пустой / больше MAX_IMAGE_SIZE).
//!   3. Проверить формат: ELF64 (magic, ELFCLASS64) и x86_64 (e_machine).
//!      Проверка выполняется ДО любой записи на диск.
//!   4. Найти staging-область: последние STAGING_SECTORS секторов диска
//!      на вторичном ATA-канале. Размер диска берётся из IDENTIFY.
//!   5. Записать образ посекторно (ATA PIO), добив хвост сектора нулями,
//!      затем FLUSH CACHE (внутри ata::write_sector).
//!
//! Границы механизма (осознанно, этап «staging»):
//!   - образ кладётся в КОНЕЦ диска, чтобы не задеть суперблок btrfs
//!     (он на 64 КБ от начала). Диск обязан иметь столько свободного
//!     места; иначе — DiskTooSmall и записи не будет;
//!   - загрузчик пока не читает staging-область: чтобы образ реально
//!     загрузился, Limine должен получить новый kernel.elf. Следующий
//!     шаг — чтение staging загрузчиком/вторым стадом;
//!   - подпись/хэш образа не проверяются (манифест целостности —
//!     отдельный план в plan.txt).
//!
//! Безопасность (п.12): все проверки границ — до записи; ошибки —
//! через UpdateError, который syscall маппит в -errno.

use crate::ata;

/// Максимальный размер образа ядра. Ограничен кучей ядра (8 МБ):
/// образ целиком читается в buffer, поэтому потолок — 6 МБ.
pub const MAX_IMAGE_SIZE: usize = 6 * 1024 * 1024;

/// Размер staging-области в секторах (по 512 байт). 6 МБ = 12288.
pub const STAGING_SECTORS: u32 = (MAX_IMAGE_SIZE / 512) as u32;

/// Вторичный ATA-канал (0x170) — диск с btrfs, там же staging.
const STAGING_ATA_BASE: u16 = 0x170;

/// Ошибки обновления. `errno()` — отображение в коды syscall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateError {
    /// Пустой образ.
    Empty,
    /// Образ больше MAX_IMAGE_SIZE / staging-области.
    TooBig,
    /// Не ELF64 (magic или ELFCLASS).
    NotElf,
    /// ELF другой архитектуры (e_machine != x86_64).
    NotX86_64,
    /// Диск для записи не найден.
    NoDisk,
    /// Диск меньше staging-области (некуда писать).
    DiskTooSmall,
    /// Ошибка записи ATA.
    Io,
    /// Файл не найден в VFS.
    NoFile,
}

impl UpdateError {
    /// Человекочитаемое описание для shell.
    pub fn as_str(self) -> &'static str {
        match self {
            UpdateError::Empty => "empty image",
            UpdateError::TooBig => "image too big",
            UpdateError::NotElf => "not an ELF64 image",
            UpdateError::NotX86_64 => "not an x86_64 ELF",
            UpdateError::NoDisk => "no disk on secondary ATA channel",
            UpdateError::DiskTooSmall => "disk smaller than staging area",
            UpdateError::Io => "ATA write failed",
            UpdateError::NoFile => "file not found in VFS",
        }
    }

    /// Код ошибки для возврата из syscall (значение errno, без знака).
    pub fn errno(self) -> i64 {
        use crate::syscall::errno as e;
        match self {
            UpdateError::Empty => e::EINVAL,
            UpdateError::TooBig => e::EFBIG,
            UpdateError::NotElf | UpdateError::NotX86_64 => e::ENOEXEC,
            UpdateError::NoDisk => e::ENODEV,
            UpdateError::DiskTooSmall => e::ENOSPC,
            UpdateError::Io => e::EIO,
            UpdateError::NoFile => e::ENOENT,
        }
    }
}

/// Проверяет, что буфер — ELF64 для x86_64.
///
/// Проверка идёт по заголовку ELF: magic (4 байта), ELFCLASS64 (бит 4),
/// e_machine (смещение 18, u16 LE) == 0x3E. Все чтения — с проверкой
/// длины, обращение к image[64..] не требуется (заголовок 64 байта).
fn check_elf64_x86_64(image: &[u8]) -> Result<(), UpdateError> {
    if image.is_empty() {
        return Err(UpdateError::Empty);
    }
    if image.len() > MAX_IMAGE_SIZE {
        return Err(UpdateError::TooBig);
    }
    // Минимальный ELF header — 64 байта; e_machine лежит внутри него.
    if image.len() < 64 {
        return Err(UpdateError::NotElf);
    }
    if &image[0..4] != b"\x7fELF" {
        return Err(UpdateError::NotElf);
    }
    // e_ident[EI_CLASS]: 1 = ELFCLASS32, 2 = ELFCLASS64.
    if image[4] != 2 {
        return Err(UpdateError::NotElf);
    }
    let machine = u16::from_le_bytes([image[18], image[19]]);
    // 0x3E = EM_X86_64.
    if machine != 0x3E {
        return Err(UpdateError::NotX86_64);
    }
    Ok(())
}

/// Обновляет ядро: проверяет образ и пишет его в staging-область.
///
/// Запись идёт посекторно, поэтому размер образа не обязан быть
/// кратен 512 — последний хвостовый сектор дополняется нулями.
pub fn update_kernel(image: &[u8]) -> Result<(), UpdateError> {
    check_elf64_x86_64(image)?;

    // Staging живёт на вторичном канале (диск с btrfs).
    ata::select_channel(STAGING_ATA_BASE);
    let info = ata::identify_info().ok_or(UpdateError::NoDisk)?;

    // Область — последние STAGING_SECTORS секторов. checked_sub
    // ловит случай «диск меньше области» ДО записи.
    let staging_lba = info
        .total_sectors
        .checked_sub(STAGING_SECTORS)
        .ok_or(UpdateError::DiskTooSmall)?;

    let sectors = (image.len() + 511) / 512;
    if sectors as u32 > STAGING_SECTORS {
        return Err(UpdateError::TooBig);
    }

    for i in 0..sectors {
        let mut sector = [0u8; 512];
        let start = i * 512;
        let end = (start + 512).min(image.len());
        // Хвост уже обнулён: сектор инициализирован нулями, копируем
        // только реальные байты образа.
        sector[..end - start].copy_from_slice(&image[start..end]);
        if !ata::write_sector(staging_lba + i as u32, &sector) {
            return Err(UpdateError::Io);
        }
    }
    Ok(())
}

/// Читает файл из VFS и обновляет ядро его содержимым.
///
/// Используется shell-командой `kupdate <path>`. Файл читается целиком
/// (initrd хранит образы в памяти), поэтому размер ограничен
/// MAX_IMAGE_SIZE — проверка выполняется до копирования.
pub fn update_from_vfs(path: &str) -> Result<(), UpdateError> {
    let data = crate::fs::read_file(path).ok_or(UpdateError::NoFile)?;
    update_kernel(&data)
}
