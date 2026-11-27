# Malinka — Учебное ядро ОС на Rust

**Malinka** — учебное ядро операционной системы для архитектуры x86_64 (bare-metal, `no_std` / `no_main`). Загружается через загрузчик [Limine](https://limine-bootloader.org/) в higher-half режиме (базовый адрес `0xFFFFFFFF80000000`). Ядро реализует базовую инфраструктуру ОС: вывод на framebuffer/VGA/serial, обработку прерываний (PIC, IDT, GDT/TSS/IST), вытесняющий round-robin планировщик процессов, пользовательские процессы (ring 3), системные вызовы, IPC, ELF64-загрузчик, встроенный скриптовый движок Rhai и интерактивный shell. При разработке данного проекта, огромный вклад был сделан проектом Koda.AI - огромное спасибо разработчикам, за их работу! Без их труда не состоялся бы этот проект.

---

## Возможности

### Загрузка и вывод
- **Загрузчик Limine** (BIOS) — переход в long mode, higher-half, HHDM
- **Вывод**: VGA text buffer (0xB8000) + Serial COM1 (UART 16550) + Framebuffer (Limine, шрифт 8x16)
- **Ввод**: PS/2 клавиатура (IRQ1, US-раскладка) + Serial COM1

### Управление памятью
- **PMM**: bitmap-аллокатор физических фреймов 4K (`alloc_frame` / `dealloc_frame`)
- **Paging**: 4-уровневые таблицы страниц x86_64 (`map_page` / `unmap_page` / `translate`, `create_user_p4`, `map_page_in_p4`)
- **Heap-аллокатор**: 8 МБ на основе `linked_list_allocator`
- **Изолированные адресные пространства**: каждый процесс получает собственную P4-таблицу

### Прерывания и защита
- **GDT + TSS + IST**: отдельные стеки для обработчиков #DF (16 КБ), таймера, клавиатуры, #PF и serial (по 8 КБ)
- **IDT**: breakpoint (#3), double_fault (#DF), page_fault (#PF), timer (IRQ0), keyboard (IRQ1), serial (IRQ4), syscall (int 0x80)
- **PIC**: master + slave, ремап, маскирование (разрешены IRQ0, IRQ1 и IRQ4)
- **#PF handler**: диагностика (CR2, RIP, CS/SS, RFLAGS), обнаружение guard page, восстановление kernel CR3 при панике

### Пользовательские процессы (Ring 3)
- **create_process** — создание процесса с маппингом кода и стека
- **create_elf_process** — загрузка ELF64 (PT_LOAD сегменты, флаги страниц из p_flags)
- **run_process** — планировщик переключает CR3 на P4 процесса и выполняет `iretq` в ring 3
- **Безопасные syscalls**: `copy_from_user` / `copy_to_user` + `user_range_valid`

### Системные вызовы (int 0x80, DPL=3)

Диспетчер — `src/syscall/mod.rs`: 6 аргументов (rdi, rsi, rdx, r10, r8, r9),
Linux-совместимые номера, возврат `-errno` при ошибке. Подмодули:
`fd` (таблица дескрипторов), `fs`, `mem`, `proc`, `time`, `ioctl`, `console`.

| № | Имя | Назначение |
|---|-----|-----------|
| 0 | `read` | Чтение из fd (stdin блокирующее, VFS) |
| 1 | `write` | Запись в fd (stdout, VFS) |
| 2 | `open` | Открыть файл/каталог VFS, `/dev/fb0` |
| 3 | `close` | Закрыть дескриптор |
| 4 | `stat` | Метаданные файла по пути |
| 5 | `fstat` | Метаданные по дескриптору |
| 7 | `poll` | Опрос дескрипторов (**только timeout=0**, см. ниже) |
| 8 | `lseek` | Смещение в открытом файле |
| 9 | `mmap` | Анонимная память и framebuffer |
| 11 | `munmap` | Снять маппинг |
| 12 | `brk` | Расширение/сжатие heap процесса |
| 16 | `ioctl` | `TIOCGWINSZ`, `FBIOGET_VSCREENINFO/FSCREENINFO` |
| 17/18 | `pread64`/`pwrite64` | Позиционные чтение/запись |
| 24 | `yield` | Добровольная передача кванта |
| 35 | `nanosleep` | Сон процесса (будильник планировщика) |
| 39 | `getpid` | PID текущего процесса |
| 40 | `ipc_send` | Отправка сообщения процессу по PID |
| 41 | `ipc_recv` | Приём сообщения (блокирующий) |
| 42 | `irq_wait` | Ожидание аппаратного прерывания |
| 43 | `io_in` | Чтение порта ввода-вывода (белый список) |
| 44 | `irq_claim` | Захват IRQ драйвером |
| 60 | `exit` | Завершение процесса с кодом |
| 61 | `wait4` | Ожидание ребёнка и его exit-кода |
| 62 | `kill` | Завершить процесс по PID |
| 63 | `uname` | Имя/версия системы |
| 78/217 | `getdents`/`getdents64` | Чтение каталога |
| 79/80 | `getcwd`/`chdir` | Текущий каталог |
| 102/104/110/186 | `getuid`/`getgid`/`getppid`/`gettid` | Идентификаторы |
| 201 | `time` | Секунды с загрузки |
| 228 | `clock_gettime` | Монотонное время, наносекунды |
| 257 | `openat` | `open` относительно каталога |
| 262 | `newfstatat` | `stat` относительно каталога |
| 318 | `getrandom` | Псевдослучайные байты |
| 1000 | `spawn` | Собственный вызов Malinka: запуск ELF из VFS |

#### Ограничения `poll` (7) и `wait4` (61)

- **`poll` — select-заглушка, НЕ блокирующий.** Поддерживается только
  `timeout == 0`: syscall сразу возвращает число готовых дескрипторов.
  При `timeout != 0` возвращает `-ENOSYS`, чтобы не создавать ложного
  ожидания блокировки. Реализация блокирующего `poll` требует
  `WaitKind::Poll` и разбудки по таймеру — отнесена в этап E (POSIX).
- **`wait4` поддерживает `WNOHANG`** (третий аргумент, бит `1`): если
  завершённого ребёнка нет — возвращает `0` без блокировки.
  `pid`, не являющийся ребёнком, даёт `-ECHILD` даже с `WNOHANG`.

### Планировщик и IPC
- **Вытесняющий round-robin**: до 16 процессов, квант 5 тиков PIT (100 Гц)
- **Переключение контекста**: `timer_schedule_rust` + IRET-фрейм, отдельный CR3 на процесс
- **Состояния**: Ready / Running / Blocked / Terminated; причина блокировки — `WaitKind`
  (Irq, IpcRecv, IpcSend), поэтому процесс будится только своим событием
- **Блокирующий IPC**: почтовые ящики на 4 сообщения; при переполнении отправитель
  засыпает и просыпается после `ipc_recv` получателя
- **Завершение**: `exit`/`kill` освобождают IRQ, будят ожидающих отправителей
  и переключают на следующий Ready-процесс
- **Idle-контекст**: shell, вытесненный таймером, продолжает работу с точки
  прерывания (без рекурсивного вызова `shell()`)

### User-space shell (ring 3)

`ush` — оболочка, работающая в пользовательском режиме. Написана на Rust
(`user/src/bin/ush.rs`) поверх собственного runtime `malinka_user`
(`user/src/lib.rs`: обёртки syscall, построчный редактор с историей).
Команда `ush` в kernel shell запускает её и ждёт завершения, не читая
ввод: иначе ядро и user-shell конкурировали бы за буфер клавиатуры.

| Команда ush | Описание |
|-------------|----------|
| `help` | Список команд |
| `echo <текст>` | Вывод текста |
| `clear` | Очистка экрана (ANSI `ESC[2J ESC[H`) |
| `ls [path]` | Список каталога VFS (getdents64) |
| `cat <path>` | Вывод файла |
| `run <program>` | `spawn("/bin/<program>.elf")` + `wait4` |
| `pid` | PID текущего процесса |
| `about` | Информация о Malinka |
| `exit` | Возврат в kernel shell |

Сборка: `build.rs` вызывает rustc напрямую (target `x86_64-unknown-none`),
собирает `libmalinka_user.rlib` и каждый `user/src/bin/*.rs`, линкует
скриптом `user/ush.ld` (два PT_LOAD: R E и RW) в `user_programs/*.elf`.
Прямой вызов rustc не зависит от `RUSTFLAGS` cargo (там линкер-скрипт
ядра) и не конкурирует с ним за target-dir.

### Скриптовый движок
- **Rhai** (no_std) — выполнение скриптов прямо в ядре через команду `script "<код>"`
- **Brush** — собственная bash-совместимая оболочка MVP: `set`/`unset`/`env`/`echo`/`help`/`exit`, подстановка `$VAR` и `$?`

### Shell — интерактивная оболочка

Редактирование строки: Backspace (в том числе в середине строки),
стрелки влево/вправо, история последних 25 команд по стрелкам
вверх/вниз. Стрелки работают одинаково для PS/2 и COM1: скан-коды
`0xE0 0x48/0x50/0x4B/0x4D` и serial-последовательности `ESC [ A/B/C/D`
приводятся к одному виду.
| Команда | Описание |
|---------|----------|
| `help` | Список команд |
| `echo <текст>` | Вывод текста |
| `about` | Информация об ОС |
| `tasks` | Запуск кооперативного планировщика |
| `clear` | Очистка экрана |
| `cursor` | Управление курсором |
| `color` | Демонстрация 16-цветной палитры SGR |
| `reboot` / `rb` / `rebut` | Перезагрузка |
| `hlt` | Останов CPU |
| `exit` | Останов системы и выход из shell |
| `test_alloc` | Тест аллокатора кучи |
| `test_pmm` | Тест физической памяти |
| `test_paging` | Тест страничной адресации |
| `test_process` | Тест создания процесса |
| `run_user` | Запуск user-программы (inline asm) |
| `run_elf` | Загрузка и запуск ELF64-программы |
| `run_syscall` | Тест read/write syscalls (2 PT_LOAD сегмента) |
| `run <file>` | Загрузка и запуск ELF из VFS (`/bin/<file>`) |
| `ush` | Запуск user-space shell (ring 3) с ожиданием завершения |
| `run_multi` | Запуск нескольких процессов (тест вытеснения) |
| `test_ipc` | Тест IPC (отправитель + получатель) |
| `keyboardd` | User-space драйвер PS/2 (IRQ1 → IPC PID 0) |
| `seriald` | User-space драйвер COM1 (IRQ4 → IPC PID 0) |
| `arrow_test` | Тест клавиатуры из Ring 3 (hex-коды клавиш) |
| `ps` | Список процессов |
| `kill <pid>` | Завершить процесс по PID |
| `irqstat` | Владельцы IRQ (ядро или user-space драйвер) |
| `ipcstat` | Статистика IPC (sent/received/failed) |
| `ls`, `cat` | Просмотр initrd/VFS |
| `btrfs`, `btrfs-ls`, `btrfs-cat` | Работа с btrfs-диском |
| `script "<код>"` | Выполнение Rhai-скрипта |
| `brush` | Вход в bash-совместимую оболочку |

---

## Технологии и зависимости

| Компонент | Версия | Назначение |
|-----------|--------|------------|
| Rust (nightly) | — | Язык реализации, `#![feature(abi_x86_interrupt)]`; версия фиксируется `rust-toolchain.toml` |
| `x86_64` | 0.15.2 | API для работы с портами, сегментами, IDT, GDT, TSS |
| `spin` | 0.9.8 | `Mutex` и `Once` без аллокации (no_std) |
| `heapless` | 0.7.16 | `Vec<u8, 256>` для буфера клавиатуры без аллокации |
| `limine` | 0.6.5 | Limine Boot Protocol (запрос framebuffer, HHDM) |
| `linked_list_allocator` | 0.10.x | Heap-аллокатор (8 МБ, `LockedHeap`) |
| `rhai` | 1.25.1 | Скриптовый движок (no_std, `features = ["no_std"]`) |
| `btrfs-no-std` | 0.2 | Структуры дискового формата btrfs (no_std) |
| Limine (загрузчик) | 12.5.2 | Передаёт управление в higher-half, framebuffer, HHDM |
| NASM | — | Компиляция `boot.asm` и user-программ |
| GNU ld | — | Линковка user-программ |
| xorriso / genisoimage | — | Создание загрузочного ISO |
| Bochs | — | Эмулятор для тестирования |

---

## Структура проекта

```
malinka/
├── .cargo/
│   └── config.toml          — цель сборки x86_64-unknown-none, build-std, флаги линкера
├── Cargo.toml               — манифест пакета
├── build.rs                 — NASM: boot.asm + user_programs/*.asm → *.elf;
│                              rustc: user/src/bin/*.rs → user_programs/*.elf
├── linker.ld                — линкер-скрипт (higher-half, секция .requests для Limine)
├── make_iso.sh              — сборка ISO через xorriso/genisoimage + Limine (аргумент: no-fb)
├── bochsrc.bxrc             — конфигурация Bochs (nogui + COM1 socket)
├── bochsrc-gui.bxrc         — конфигурация Bochs (X11 + VBE, COM1 в файл)
├── tools/
│   ├── probe_fb.py          — запуск Bochs без GUI + сбор serial-лога (диагностика fb)
│   ├── probe_syscall.py     — headless-прогон сквозного теста syscall (syscall_full.elf)
│   └── probe_ush.py         — headless-прогон user-space shell (help/echo/ls/run/exit)
├── iso/                     — файлы для ISO (kernel.elf, limine.conf, limine-bios.*)
├── limine-binary/           — исходные бинарники Limine
├── user/                    — user-space runtime и программы на Rust
│   ├── ush.ld               — линкер-скрипт (база 0x400000000000, два PT_LOAD)
│   └── src/
│       ├── lib.rs           — крейт malinka_user (no_std)
│       ├── sys.rs           — обёртки syscall (int 0x80, 6 аргументов)
│       ├── line.rs          — построчный редактор: backspace, стрелки, история
│       └── bin/ush.rs       — user-space shell (ring 3)
├── user_programs/           — пользовательские программы (ring 3)
│   ├── init.asm             — первая user-программа (write + exit), запускается ядром
│   ├── hello.asm            — тестовая программа: write() + exit()
│   ├── syscall_test.asm     — тест read/write syscalls (2 сегмента)
│   ├── loop_a/b.asm         — тест вытесняющего планировщика
│   ├── ipc_sender/receiver.asm — тест IPC
│   ├── arrow_test.asm       — тест клавиатуры (hex-коды клавиш)
│   ├── sysinfo.asm          — тест getpid (#39) и yield (#24)
│   ├── keyboardd.asm        — user-space драйвер PS/2 (IRQ1 → IPC PID 0)
│   ├── seriald.asm          — user-space драйвер COM1 (IRQ4 → IPC PID 0)
│   ├── syscall_full.asm     — сквозной тест полного стека syscall (open/read/mmap/brk)
│   ├── ush.elf              — user-space shell (собирается из user/src/bin/ush.rs)
│   ├── hello.ld             — линкер-скрипт (база 0x400000000000)
│   └── syscall_test.ld      — линкер-скрипт с двумя PT_LOAD
├── arhiv/                   — архив неиспользуемых файлов (.bak, устаревшие скрипты)
├── plan.txt                 — план разработки
├── day_plan.txt             — план на текущий день (перезаписывается ежедневно)
├── my_kernel.log            — лог всех изменений (с 2025-08-10)
├── KODA.md                  — технический контекст проекта
├── Documents.md             — подробная документация ОС
└── src/
    ├── main.rs              — точка входа _start_rust, инициализация подсистем, запуск shell
    ├── boot.asm             — 64-битный entry point (установка стека, вызов _start_rust)
    ├── video.rs             — VGA + framebuffer + макросы print!/println!
    ├── serial.rs            — драйвер UART 16550 (COM1): init, write, read, IRQ4
    ├── limine_fb.rs         — запросы Limine: FramebufferRequest, HhdmRequest
    ├── gdt.rs               — GDT + TSS + IST, kernel_panic
    ├── interrupts.rs        — IDT, PIC, IRET-фрейм, page_fault, syscall_entry
    ├── usercopy.rs          — copy_from_user / copy_to_user / user_range_valid
    ├── syscall/
    │   ├── mod.rs           — диспетчер, SyscallArgs (6 арг.), SyscallContext
    │   ├── errno.rs         — коды ошибок
    │   ├── fd.rs            — таблица файловых дескрипторов процесса
    │   ├── console.rs       — консольный ввод/вывод
    │   ├── fs.rs            — файловые вызовы поверх VFS
    │   ├── mem.rs           — mmap / munmap / brk
    │   ├── proc.rs          — процессы, IPC, IRQ, spawn/wait/kill
    │   ├── time.rs          — clock_gettime / nanosleep / uname / getrandom
    │   └── ioctl.rs         — TIOCGWINSZ и framebuffer-ioctl
    ├── scheduler.rs         — демо-задачи для команды tasks (кооперативный проход)
    ├── process_manager.rs   — вытесняющий round-robin, IPC-почтовые ящики, ps/kill
    ├── tasks.rs             — демо-задачи: task_hello, task_counter
    ├── shell.rs             — интерактивный shell: read_key, команды (run, ps, script, brush)
    ├── terminal.rs          — терминал 80x25 (ANSI, курсор, рендер)
    ├── allocator.rs         — heap-аллокатор 8 МБ (linked_list_allocator, LockedHeap)
    ├── pmm.rs               — PMM: bitmap-аллокатор физических фреймов 4K
    ├── paging.rs            — пейджинг: map_page/unmap_page/translate, create_user_p4
    ├── process.rs           — процессы: create_process, create_elf_process, run_process
    ├── elf.rs               — ELF64-загрузчик: парсер Ehdr/Phdr + загрузка PT_LOAD
    ├── fs.rs                — VFS: FsNode, монтирование, read_file
    ├── fs_initrd.rs         — initrd: встроенные ELF в /bin
    ├── ata.rs               — ATA PIO драйвер (primary/secondary)
    ├── btrfs.rs             — чтение btrfs: суперблок, chunk map, каталоги, файлы
    ├── tests.rs             — тесты планировщика и IPC
    ├── debug.rs             — безопасный вывод для #PF/#DF
    ├── script.rs            — встроенный скриптовый движок Rhai (no_std)
    └── brush.rs             — bash-совместимая оболочка MVP
```

---

## Сборка и запуск

### Требования

- **Rust nightly** (`rustup default nightly`)
- **Цель компиляции**: `x86_64-unknown-none` (`rustup target add x86_64-unknown-none`)
- **NASM** (ассемблер)
- **xorriso** (создание ISO)
- **Bochs** (эмулятор, собранный с поддержкой x86-64)

### Команды

```bash
# Клонировать репозиторий
git clone https://github.com/makgeer/my_kernel.git
cd my_kernel

# Проверка компиляции (без линковки)
cargo check

# Сборка (debug)
cargo build

# Сборка (release, с LTO)
cargo build --release

# Создание загрузочного ISO (с framebuffer)
./make_iso.sh

# Режим без framebuffer (только VGA 80x25 + serial, для Bochs term)
./make_iso.sh no-fb
```

Пользовательские ELF-программы собираются автоматически в `build.rs`
перед компиляцией ядра: `user_programs/*.asm` — NASM + GNU ld,
`user/src/bin/*.rs` — rustc (target `x86_64-unknown-none`) + `user/ush.ld`.
Отдельные скрипты запускать не нужно: `cargo build` и `make_iso.sh`
всегда получают актуальные `.elf`.

Если nightly не выбран toolchain по умолчанию, make_iso.sh принимает
переопределение: `CARGO="cargo +nightly" ./make_iso.sh no-fb`.

### Запуск в Bochs

Два варианта конфигурации:

```bash
# 1. Headless: только serial, ввод/вывод через nc
./make_iso.sh no-fb
./bochs-bin/bin/bochs -q -unlock -f bochsrc.bxrc
nc localhost 8888

# 2. GUI (X11): окно с VGA-выводом и ввод с клавиатуры (PS/2)
./make_iso.sh                    # ISO должен быть собран С framebuffer
~/.local/bochs-gui/bin/bochs -q -unlock -f bochsrc-gui.bxrc
# COM1 пишется в bochs_gui_serial.log
```

**Важно:** режим ISO должен соответствовать конфигурации Bochs.
`bochsrc-gui.bxrc` включает VBE 1024x768x32 — в этом режиме текстовый
VGA-буфер `0xB8000` не виден, поэтому ISO обязан быть собран с
framebuffer (`./make_iso.sh`). И наоборот, для `bochsrc.bxrc` (nogui +
term) нужен `./make_iso.sh no-fb`. При несовпадении ядро работает и
пишет в serial, но экран остаётся пустым.

Флаг `-unlock` обязателен, если предыдущий запуск Bochs завершился
аварийно: иначе эмулятор отказывается стартовать с сообщением
`[IMG] image locked: 'btrfs.img'`.

`./bochs-bin` собран только с `nogui`/`term` — X11-плагина в нём нет.
GUI-сборка ставится из исходников в `~/.local/bochs-gui` (без root):

```bash
curl -sL https://github.com/bochs-emu/Bochs/archive/refs/heads/master.tar.gz | tar xz
cd Bochs-master/bochs
./configure --prefix="$HOME/.local/bochs-gui" --with-x11 \
            --enable-x86-64 --enable-cpu-level=6 --enable-long-phy-address
make -j"$(nproc)" && make install
```

GUI нужен для проверки PS/2-драйверов (`keyboardd`) и стрелок: в
headless-режиме клавиатурного устройства нет, доступен только COM1.

### Диагностика framebuffer без GUI

Ядро при старте печатает в COM1 параметры видеорежима и результаты
проверки записи в LFB — этого достаточно, чтобы отличить ошибку
адресации от проблемы отрисовки в окне эмулятора:

```
FB limine: addr=0xffff8000e0000000 hhdm=0xffff800000000000
FB classify: hhdm_range=true phys=0x00000000e0000000
FB mode: 1024x768 pitch=4096 bpp=32 model=1 masks=8/8/8
FB video:  addr=0xffff8000e0000000 1024x768 pitch=4096
FB read TL/TR/BL/BR: val=0x00000000
FB rb TL/TR/BL/BR: wrote=... read=... OK
FB check: text_px=20546 flush=38 draw_fb=38
```

- `FB limine` / `FB classify` — какой адрес выдал Limine, применён ли
  HHDM и какой физический адрес получился (должен совпадать с окном
  VBE эмулятора: `0xe0000000`).
- `FB read` / `FB rb` — чтение и запись с readback в четырёх углах
  буфера: проверяют, что замаплен весь LFB, а не только первая страница.
- `FB check` — число пикселей цвета текста и счётчики `flush()` /
  `draw_fb()`: подтверждают, что терминал действительно рисует кадр.

Автоматический сбор этих данных без окна и без X11:

```bash
python3 tools/probe_fb.py --serial-only   # Bochs nogui + COM1 socket
# результат: probe_serial.log, probe_report.txt
```

Скрипт запускает Bochs с `-unlock`, подключается к COM1, ждёт
приглашение shell и сохраняет serial-лог. Режим `--serial-only` не
сканирует память эмулятора; без него дополнительно выполняется поиск
буфера в памяти процесса Bochs.

### Тестирование

`cargo test` не работает — цель `x86_64-unknown-none` (bare-metal) не имеет `libtest`. Тестирование проводится вручную через запуск в Bochs и анализ serial-вывода.

Встроенные тесты в shell: `test_alloc`, `test_pmm`, `test_paging`, `test_process`, `run_user`, `run_elf`, `run_syscall`, `script "print(40+2)"`, `brush`.

---

## Архитектура

### Поток загрузки

1. **Limine** загружает `kernel.elf` из ISO, переводит CPU в long mode (64-бит), мапит физическую память через HHDM, передаёт управление на `_start` (из `boot.asm`).
2. **boot.asm**: устанавливает RSP на `stack_top` (16 КБ BSS-стек), очищает регистры, вызывает `_start_rust`.
3. **main.rs `_start_rust`**:
   - `serial::init()` — инициализация COM1
   - `allocator::init_heap()` — heap 8 МБ
   - `pmm::init()` + `paging::init()` — PMM + пейджинг (HHDM, kernel P4)
   - Запрос framebuffer у Limine → `vesa_set_framebuffer` + `vesa_clear_screen`
   - `gdt::init_gdt()` — загрузка GDT + TSS (IST-стеки), установка CS/DS/SS
   - `interrupts::init_idt()` — загрузка IDT, инициализация PIC, `sti`
   - `add_task()` — регистрация демо-задач
   - `shell::shell()` — интерактивная оболочка

### Вывод

Макрос `print!` (в `vga.rs`) дублирует вывод в три устройства одновременно:
- **VgaWriter** → VGA text buffer `0xB8000`
- **SERIAL** → COM1 (serial)
- **VesaWriter** → Limine framebuffer (шрифт 8x16)

### Прерывания

- **PIC**: master (0x20-0x27) + slave (0x28-0x2F), маски — разрешены IRQ0 (таймер), IRQ1 (клавиатура) и IRQ4 (COM1)
- **IDT**: breakpoint (#3), double_fault (#DF, IST 1), page_fault (#PF), timer (IRQ0, IST 2), keyboard (IRQ1, IST 3), syscall (int 0x80, DPL=3)
- **IST-стеки**: `DOUBLE_FAULT_STACK` (16 КБ), `TIMER_STACK` (8 КБ), `KEYBOARD_STACK` (8 КБ)
- **#PF handler**: диагностика (CR2, RIP, CS/SS, RFLAGS); при PF в user mode — kernel_panic
- **syscall int 0x80**: asm-обёртка `syscall_entry` (naked) сохраняет все GPR → `syscall_handler_rust` → `syscall::dispatch` (Linux-совместимые номера, 6 аргументов, `-errno`)
- **Клавиатура**: US-раскладка с поддержкой Shift (make/break 0x2A/0xAA
  левый, 0x36/0xB6 правый; состояние — `AtomicU8`, обновляется атомарно,
  т.к. разделяется с прерываниями), буфер `heapless::Vec<u8, 256>`.
  Разбор вынесен в `interrupts::decode_scancode()`, которую вызывают и
  обработчик IRQ1, и self-test `test_keyboard` — проверка гоняет боевой код.
  Break-коды печатных клавиш отбрасываются явно (`scancode & 0x80`).
  Caps Lock и Alt не реализованы. Самопроверка: `test_keyboard` в kernel
  shell (`tools/probe_keyboard.py` → `KEYBOARD OK`); serial-путь (COM1)
  разбор скан-кодов минует — там приходят готовые ASCII-байты.

### Планировщик

Вытесняющий round-robin в `process_manager.rs`: до 16 процессов, квант
5 тиков PIT (100 Гц). `timer_schedule_rust` вызывается из IRQ0, сохраняет
IRET-фрейм текущего процесса и переключает CR3 + контекст на следующий
Ready-процесс. Внутри ring 0 вытеснение запрещено — syscall завершается
на kernel-стеке текущего процесса. Причина блокировки хранится в
`WaitKind` (Irq, IpcRecv, IpcSend), поэтому процесс будится только своим
событием. Команда `tasks` запускает отдельный кооперативный проход
демо-задач из `scheduler.rs` (не связан с процессами ring 3).

### Пользовательские процессы (Ring 3)

- **create_user_p4** копирует ТОЛЬКО higher-half (P4[256-511]) — копирование всего kernel P4 ломало ring 3
- **VGA buffer (0xB8000)** мапится в user P4 отдельно — обработчики прерываний при активной user CR3 вызывают `println!`
- **Переход в ring 3**: планировщик (`timer_schedule_rust`) переключает CR3 на P4 процесса до `iretq`
- **ELF-загрузчик**: PT_LOAD сегменты мапятся по адресам из ELF header, флаги страниц из p_flags (PF_W→WRITABLE, !PF_X→NO_EXECUTE)
- **Безопасные syscalls**: `copy_from_user` / `copy_to_user` с проверкой валидности пользовательских адресов (`src/usercopy.rs`)
- **User-маппинги**: `map_page` поднимает `USER_ACCESSIBLE` на всех уровнях таблиц, иначе ring 3 получает #PF при корректном PTE
- **Никаких копий user-маппингов в kernel P4**: `Cr3::read()` внутри syscall возвращает P4 ВЫЗЫВАЮЩЕГО процесса,
  поэтому `copy_user_mapping_to_kernel` из syscall (spawn) записывала P4-запись нового процесса в P4 текущего и ломала его код

### Ключевые архитектурные решения

- **Limine вместо GRUB/Multiboot2** — нативная поддержка framebuffer и HHDM в higher-half
- **Higher-half (0xFFFFFFFF80000000)** — Limine требует PHDRs в верхней половине адресного пространства
- **IST-стеки** — устраняют DOUBLE FAULT при переполнении стека ядра во время прерывания
- **SS::set_reg(data_sel)** — Limine оставляет свой SS (0x30), при прерывании CPU кладёт его в IRET-фрейм, а при `iretq` не находит в нашей GDT → #GP → #DF
- **PIC маскирование**: 0xFC (master) + 0xFF (slave) — без маски IRQ8 (RTC) периодически срабатывает без обработчика → DOUBLE FAULT

---

## План развития

1. **Планировщик процессов** — вытесняющий round-robin, переключение контекста между ring 3 процессами
2. **IPC** — каналы/почтовые ящики для обмена сообщениями между процессами
3. **Файловая система** — VFS + FAT32/ext2
4. **Защита памяти** — SMAP/SMEP, W^X, guard pages, KASLR
5. **Загружаемые модули** — драйверы как отдельные ELF-модули

---

## Лицензия

Apache 2.0 — свободное использование, модификация и распространение.

## Контакты

Автор: makgeer  
GitHub: https://github.com/makgeer

---

## English

**Malinka** is an educational x86_64 kernel written in Rust (bare-metal, `no_std` / `no_main`). It boots via the Limine bootloader in higher-half mode. The kernel implements basic OS infrastructure: framebuffer/VGA/serial output, interrupt handling (PIC, IDT, GDT/TSS/IST), a preemptive round-robin process scheduler, user-space processes (ring 3), system calls, an ELF64 loader, an embedded Rhai scripting engine, and an interactive shell.

### Quick start

```bash
git clone https://github.com/makgeer/my_kernel.git
cd my_kernel
rustup target add x86_64-unknown-none
./make_iso.sh no-fb
./bochs-bin/bin/bochs -q -f bochsrc.bxrc
```

### License

Apache 2.0 — free to use, modify, and distribute.
