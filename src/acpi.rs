//! ACPI: выключение питания (soft off, состояние S5).
//!
//! Алгоритм:
//!   1. Limine отдаёт адрес RSDP (запрос `RSDP_REQUEST`).
//!   2. Проверяем сигнатуру "RSD PTR " и контрольную сумму RSDP.
//!   3. По XSDT (ACPI 2.0+) или RSDT (ACPI 1.0) ищем таблицу FADT ("FACP").
//!   4. Из FADT берём PM1a_CNT_BLK / PM1b_CNT_BLK и тип S5 (SLP_TYP).
//!      SLP_TYP читается из AML-объекта \_S5_ в DSDT (best effort);
//!      если не нашли — используется значение по умолчанию 5.
//!   5. Пишем в PM1x_CNT_BLK слово `(SLP_TYP << 10) | SLP_EN`, где
//!      SLP_EN = бит 13. Питание выключается.
//!
//! Fallback (если FADT нет или PM1 не сработал): legacy ACPI-порт
//! выключения. Он не является частью спецификации, но поддерживается
//! большинством платформ x86 в режиме совместимости.
//!
//! Безопасность (правило п.12):
//!   - все чтения из таблиц ACPI идут через `TableReader`, который
//!     проверяет `offset + size <= length` ДО обращения к памяти;
//!   - преобразование физического адреса в виртуальный — через
//!     `checked_add` HHDM offset;
//!   - `unsafe` только для MMIO/портов и чтения таблиц по адресам,
//!     полученным от прошивки; инварианты перечислены в // SAFETY.

use limine::request::RsdpRequest;
use x86_64::instructions::port::Port;

/// Запрос RSDP у Limine. Limine сам находит ACPI RSDP в памяти и
/// возвращает его адрес (виртуальный, либо физический для base rev 3).
#[used]
#[link_section = ".requests"]
pub static RSDP_REQUEST: RsdpRequest = RsdpRequest::new();

/// Сигнатура RSDP.
const RSDP_SIG: [u8; 8] = *b"RSD PTR ";
/// Сигнатура FADT.
const FACP_SIG: [u8; 4] = *b"FACP";

/// Смещения полей FADT (ACPI 6.x), которые нам нужны.
const FADT_PM1A_CNT_BLK: usize = 64;
const FADT_PM1B_CNT_BLK: usize = 68;
const FADT_PM1_CNT_LEN: usize = 89;
const FADT_FLAGS: usize = 111;
const FADT_DSDT: usize = 40;
const FADT_X_DSDT: usize = 139;

/// Минимальная длина FADT, которую мы умеем читать.
///
/// ACPI 1.0 FADT — 116 байт (поля до FLAGS включительно). X_DSDT
/// (смещение 139) есть только в FADT длиной >= 147 байт: его читаем
/// опционально, иначе старые таблицы отвергались бы целиком.
const FADT_MIN_LEN: usize = 116;

/// Generic Address Structure (ACPI 6.4, 12 байт).
/// Нужна для чтения X_DSDT: там может быть как IO-порт, так и MMIO.
#[derive(Clone, Copy)]
#[repr(C)]
#[allow(dead_code)]
pub struct Gas {
    pub address_space: u8,
    pub bit_width: u8,
    pub bit_offset: u8,
    pub access_size: u8,
    pub address: u64,
}

/// Данные FADT, нужные для выключения.
#[derive(Clone, Copy)]
pub struct Fadt {
    pub pm1a_cnt_blk: u32,
    pub pm1b_cnt_blk: u32,
    pub pm1_cnt_len: u8,
    pub flags: u32,
    pub dsdt: u32,
    pub x_dsdt: u64,
}

/// Читатель ACPI-таблицы с проверкой границ.
///
/// `base` — виртуальный адрес начала таблицы (HHDM), `len` — длина
/// из заголовка таблицы. Любое чтение за пределами `len` возвращает
/// `None` — вызывающий обязан обработать это как «поле недоступно».
struct TableReader {
    base: u64,
    len: usize,
}

impl TableReader {
    /// Создаёт читатель, только если таблица целиком доступна.
    ///
    /// `base` уже виртуальный (см. `to_virt`), поэтому проверяем лишь
    /// переполнение `base + len`.
    fn new(base: u64, len: usize) -> Option<Self> {
        base.checked_add(len as u64)?;
        Some(Self { base, len })
    }

    #[inline]
    fn check(&self, off: usize, size: usize) -> Option<usize> {
        off.checked_add(size).filter(|&end| end <= self.len)?;
        Some(off)
    }

    fn u8(&self, off: usize) -> Option<u8> {
        let off = self.check(off, 1)?;
        // SAFETY: `base + off` находится внутри таблицы длиной `len`
        // (проверено check), а сама таблица целиком лежит в HHDM —
        // Limine отображает всю физическую память. Выравнивание не
        // требуется для read_volatile байта.
        Some(unsafe { core::ptr::read_volatile((self.base + off as u64) as *const u8) })
    }

    fn u16(&self, off: usize) -> Option<u16> {
        let off = self.check(off, 2)?;
        // SAFETY: см. u8; read_unaligned допускает произвольное
        // выравнивание внутри таблицы.
        Some(unsafe {
            core::ptr::read_unaligned((self.base + off as u64) as *const u16)
        })
    }

    fn u32(&self, off: usize) -> Option<u32> {
        let off = self.check(off, 4)?;
        // SAFETY: см. u8; read_unaligned — таблица не гарантирует
        // выравнивание полей по 4 байта.
        Some(unsafe {
            core::ptr::read_unaligned((self.base + off as u64) as *const u32)
        })
    }

    fn u64(&self, off: usize) -> Option<u64> {
        let off = self.check(off, 8)?;
        // SAFETY: см. u8; read_unaligned — таблица не гарантирует
        // выравнивание полей по 8 байт.
        Some(unsafe {
            core::ptr::read_unaligned((self.base + off as u64) as *const u64)
        })
    }

    /// Сравнивает байты по смещению с сигнатурой произвольной длины.
    fn sig_eq_n(&self, off: usize, sig: &[u8]) -> bool {
        for (i, &b) in sig.iter().enumerate() {
            match self.u8(off + i) {
                Some(v) if v == b => {}
                _ => return false,
            }
        }
        true
    }

    /// Сравнивает 4 байта по смещению с сигнатурой.
    fn sig_eq(&self, off: usize, sig: &[u8; 4]) -> bool {
        self.sig_eq_n(off, sig)
    }
}

/// Преобразует адрес из ACPI в виртуальный.
///
/// ACPI-таблицы адресуются физически. Limine в base revision 3 отдаёт
/// RSDP как физический адрес, в остальных ревизиях — как виртуальный
/// (higher-half). Определяем по старшим битам: адреса HHDM начинаются
/// с 0xffff8000_00000000.
fn to_virt(addr: u64) -> Option<u64> {
    if addr == 0 {
        return None;
    }
    // Уже higher-half (HHDM) — использовать как есть.
    if addr & 0xFFFF_8000_0000_0000 == 0xFFFF_8000_0000_0000 {
        return Some(addr);
    }
    addr.checked_add(crate::limine_fb::get_hhdm_offset())
}

/// Проверяет контрольную сумму блока байт: сумма всех байт по модулю
/// 256 должна быть равна 0.
fn checksum_ok(r: &TableReader, len: usize) -> bool {
    let mut sum: u8 = 0;
    for i in 0..len {
        match r.u8(i) {
            Some(b) => sum = sum.wrapping_add(b),
            None => return false,
        }
    }
    sum == 0
}

/// Читает RSDP и возвращает (revision, адрес RSDT, адрес XSDT).
fn read_rsdp() -> Option<(u8, u32, u64)> {
    let resp = RSDP_REQUEST.response()?;
    let base = to_virt(resp.address as u64)?;

    // RSDP v1 — 20 байт; проверяем сигнатуру и сумму.
    let r = TableReader::new(base, 20)?;
    if !r.sig_eq_n(0, &RSDP_SIG) || !checksum_ok(&r, 20) {
        return None;
    }
    let revision = r.u8(15)?;
    let rsdt = r.u32(16)?;

    // RSDP v2+ — 36 байт, есть XSDT и расширенная сумма.
    if revision >= 2 {
        let r36 = TableReader::new(base, 36)?;
        if !checksum_ok(&r36, 36) {
            return None;
        }
        let xsdt = r36.u64(24)?;
        return Some((revision, rsdt, xsdt));
    }
    Some((revision, rsdt, 0))
}

/// Ищет таблицу с сигнатурой `sig` в RSDT/XSDT.
/// Возвращает её физический адрес (для передачи в `to_virt`).
fn find_table(revision: u8, rsdt: u32, xsdt: u64, sig: &[u8; 4]) -> Option<u64> {
    // ACPI 2.0+: XSDT (массив 64-битных указателей), иначе RSDT (32-битных).
    let (root_addr, entry_size) = if revision >= 2 && xsdt != 0 {
        (xsdt, 8u64)
    } else {
        (rsdt as u64, 4u64)
    };
    let root_virt = to_virt(root_addr)?;

    // Читаем заголовок корневой таблицы: сигнатура (4) + длина (4).
    let header = TableReader::new(root_virt, 8)?;
    let root_len = header.u32(4)? as usize;
    // Длина обязана покрывать заголовок и хотя бы одну запись.
    if root_len < 8 + entry_size as usize {
        return None;
    }
    let root = TableReader::new(root_virt, root_len)?;

    let entries = (root_len - 8) / entry_size as usize;
    for i in 0..entries {
        let off = 8 + i * entry_size as usize;
        let entry_addr = if entry_size == 8 {
            root.u64(off)?
        } else {
            root.u32(off)? as u64
        };
        if entry_addr == 0 {
            continue;
        }
        let virt = match to_virt(entry_addr) {
            Some(v) => v,
            None => continue,
        };
        // У каждой таблицы свой заголовок: сигнатура (4) + длина (4).
        let hdr = match TableReader::new(virt, 8) {
            Some(h) => h,
            None => continue,
        };
        if hdr.sig_eq(0, sig) {
            return Some(entry_addr);
        }
    }
    None
}

/// Читает FADT по его адресу.
fn read_fadt(addr: u64) -> Option<Fadt> {
    let virt = to_virt(addr)?;
    let hdr = TableReader::new(virt, 8)?;
    if !hdr.sig_eq(0, &FACP_SIG) {
        return None;
    }
    let len = hdr.u32(4)? as usize;
    if len < FADT_MIN_LEN {
        return None;
    }
    let r = TableReader::new(virt, len)?;

    Some(Fadt {
        pm1a_cnt_blk: r.u32(FADT_PM1A_CNT_BLK)?,
        pm1b_cnt_blk: r.u32(FADT_PM1B_CNT_BLK)?,
        pm1_cnt_len: r.u8(FADT_PM1_CNT_LEN)?,
        flags: r.u32(FADT_FLAGS)?,
        dsdt: r.u32(FADT_DSDT)?,
        x_dsdt: r.u64(FADT_X_DSDT).unwrap_or(0),
    })
}

/// Ищет SLP_TYP для состояния S5 в DSDT (AML-объект \_S5_).
///
/// Формат в AML: `_S5_` `0x12` (PackageOp) `PkgLength` `NumElements`
/// `0x0A` `SLP_TYP` ... — первый элемент пакета и есть тип S5.
/// Реализован «best effort»: если разбор не удался (нестандартный
/// AML, сжатые константы), возвращаем None — вызывающий возьмёт 5.
fn s5_slp_typ(fadt: &Fadt) -> Option<u8> {
    // DSDT: X_DSDT (64 бит) в приоритете, иначе классическое поле DSDT.
    let dsdt_addr = if fadt.x_dsdt != 0 {
        fadt.x_dsdt
    } else {
        fadt.dsdt as u64
    };
    let virt = to_virt(dsdt_addr)?;
    let hdr = TableReader::new(virt, 8)?;
    let len = hdr.u32(4)? as usize;
    if len < 8 {
        return None;
    }
    let r = TableReader::new(virt, len)?;

    // Ищем последовательность "_S5_" в теле таблицы.
    let mut i = 0usize;
    while i + 4 <= len {
        let found = (0..4).all(|k| r.u8(i + k) == Some(b"_S5_"[k]));
        if !found {
            i += 1;
            continue;
        }
        // После имени ожидаем PackageOp = 0x12.
        if r.u8(i + 4) != Some(0x12) {
            i += 4;
            continue;
        }
        // PkgLength: старшие 2 бита первого байта — число доп. байт.
        let pkg0 = r.u8(i + 5)?;
        let extra = (pkg0 >> 6) as usize;
        // NumElements идёт сразу после PkgLength (1 + extra байт).
        let num_off = i + 6 + extra;
        if r.u8(num_off).is_none() {
            return None;
        }
        // Первый элемент пакета: 0x0A (BytePrefix) + значение,
        // либо small int (0x00..=0x0F, 0xFF).
        let elem_off = num_off + 1;
        return match r.u8(elem_off) {
            Some(0x0A) => r.u8(elem_off + 1),
            Some(v @ 0x00..=0x0F) => Some(v),
            Some(0xFF) => Some(0xFF),
            _ => None,
        };
    }
    None
}

/// Записывает в PM1x_CNT_BLK команду S5: (SLP_TYP << 10) | SLP_EN.
///
/// `pm1_cnt_len` из FADT обычно 2 (реже 4). Пишем u16 — минимально
/// допустимый размер регистра управления питанием по ACPI.
fn write_pm1_cnt(port: u16, slp_typ: u8) {
    let value = ((slp_typ as u16) << 10) | (1 << 13);
    // SAFETY: port — адрес регистра PM1x_CNT_BLK из FADT (IO-пространство,
    // диапазон 16 бит). Запись в регистр управления питанием — штатная
    // операция ACPI; после неё платформа выключает питание.
    unsafe {
        Port::<u16>::new(port).write(value);
    }
}

/// Диагностика ACPI: печатает всё, что удалось прочитать.
///
/// Вызывается командой shell `acpi`. Нужна, чтобы отличить «прошивка
/// не дала RSDP» от «RSDP есть, но таблица FADT не найдена» — по
/// serial-логу, без экрана (правило 9).
pub fn debug_dump() {
    match RSDP_REQUEST.response() {
        Some(resp) => crate::println!("ACPI: RSDP addr=0x{:016x}", resp.address as u64),
        None => {
            crate::println!("ACPI: no RSDP response from bootloader");
            return;
        }
    }
    let (revision, rsdt, xsdt) = match read_rsdp() {
        Some(v) => v,
        None => {
            crate::println!("ACPI: RSDP invalid (signature/checksum)");
            return;
        }
    };
    crate::println!(
        "ACPI: revision={} rsdt=0x{:08x} xsdt=0x{:016x}",
        revision,
        rsdt,
        xsdt
    );
    match find_table(revision, rsdt, xsdt, &FACP_SIG) {
        Some(addr) => {
            crate::println!("ACPI: FADT found at 0x{:016x}", addr);
            match read_fadt(addr) {
                Some(fadt) => {
                    crate::println!(
                        "ACPI: pm1a=0x{:04x} pm1b=0x{:04x} len={} flags=0x{:08x}",
                        fadt.pm1a_cnt_blk,
                        fadt.pm1b_cnt_blk,
                        fadt.pm1_cnt_len,
                        fadt.flags
                    );
                    crate::println!(
                        "ACPI: dsdt=0x{:08x} x_dsdt=0x{:016x} s5_slp_typ={:?}",
                        fadt.dsdt,
                        fadt.x_dsdt,
                        s5_slp_typ(&fadt)
                    );
                }
                None => crate::println!("ACPI: FADT too short or unreadable"),
            }
        }
        None => crate::println!("ACPI: FADT (FACP) not found in RSDT/XSDT"),
    }
}

/// Выключает питание (ACPI S5).
///
/// Порядок: FADT → PM1a/PM1b → legacy-порт → останов CPU.
/// Функция не возвращается: либо питание выключено, либо CPU остановлен.
pub fn poweroff() -> ! {
    if let Some((revision, rsdt, xsdt)) = read_rsdp() {
        if let Some(fadt_addr) = find_table(revision, rsdt, xsdt, &FACP_SIG) {
            if let Some(fadt) = read_fadt(fadt_addr) {
                let slp_typ = s5_slp_typ(&fadt).unwrap_or(5);
                crate::println!(
                    "ACPI: S5 (SLP_TYP={}, PM1a=0x{:04x}, PM1b=0x{:04x})",
                    slp_typ,
                    fadt.pm1a_cnt_blk,
                    fadt.pm1b_cnt_blk
                );
                // PM1a_CNT_BLK == 0 — регистр отсутствует (некорректный
                // FADT); тогда сразу переходим к fallback.
                if fadt.pm1a_cnt_blk != 0 {
                    write_pm1_cnt(fadt.pm1a_cnt_blk as u16, slp_typ);
                }
                if fadt.pm1b_cnt_blk != 0 {
                    write_pm1_cnt(fadt.pm1b_cnt_blk as u16, slp_typ);
                }
            }
        }
    }

    // Fallback: legacy ACPI-порт выключения (0x604). Используется
    // платформами x86 в режиме совместимости, когда FADT недоступен.
    crate::println!("ACPI: FADT unavailable, trying legacy poweroff port");
    // SAFETY: порт 0x604 — legacy ACPI shutdown; запись 0x2000
    // соответствует SLP_EN без SLP_TYP (выключение).
    unsafe {
        Port::<u16>::new(0x604).write(0x2000);
    }

    // Если питание не выключилось — останавливаем CPU навсегда,
    // чтобы не вернуться в shell с «полувыключенной» системой.
    crate::println!("Poweroff failed, halting CPU.");
    loop {
        // SAFETY: cli+hlt — остановка CPU до внешнего сброса.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}
