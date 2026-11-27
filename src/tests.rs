//! Тестовый модуль ядра (правило .kodaruls п.12).
//!
//! Проверка функций самого ядра: многозадачность, paging, PMM и т.д.
//! Вызывается из shell командой test_<name>.
//!
//! В отличие от отладочного модуля (src/debug.rs), здесь находятся
//! тесты, которые запускают пользовательские приложения и проверяют
//! работу подсистем ядра.

// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): self-test разбора PS/2.
//
// Тест клавиатуры: прогоняет синтетические последовательности скан-кодов
// через interrupts::decode_scancode — ту же функцию, которую вызывает
// обработчик IRQ1. Так проверка гоняет боевой код, а не его копию.
//
// Зачем это нужно: probe-скрипты вводят команды по serial (COM1), а
// serial-путь отдаёт готовые ASCII-байты и минует разбор скан-кодов.
// Поэтому Shift мог молча не работать в Bochs/VBox при «зелёных» probe.
//
// Ограничение: тест меняет глобальное состояние модификаторов. Если в
// момент теста реальная клавиатура пришлёт скан-код, результат может
// быть ложным. В headless-Bochs (nogui) клавиатуры нет, поэтому тест
// запускают именно так.
pub fn test_keyboard() {
    use crate::println;

    struct Case {
        name: &'static str,
        codes: &'static [u8],
        expect: &'static [u8],
    }

    // set-1: make = код, break = код | 0x80.
    // LShift make/break = 0x2A/0xAA, RShift = 0x36/0xB6.
    let cases: &[Case] = &[
        // Нижний регистр, break-коды не должны давать байт.
        // set-1 не идёт по алфавиту: a=0x1E, b=0x30, c=0x2E.
        Case {
            name: "abc (no shift, breaks ignored)",
            codes: &[0x1E, 0x9E, 0x30, 0xB0, 0x2E, 0xAE],
            expect: b"abc",
        },
        // Shift + a -> A
        Case {
            name: "LShift + a = A",
            codes: &[0x2A, 0x1E, 0x9E, 0xAA],
            expect: b"A",
        },
        // Правый Shift
        Case {
            name: "RShift + z = Z",
            codes: &[0x36, 0x2C, 0xAC, 0xB6],
            expect: b"Z",
        },
        // После отпускания — снова нижний регистр (состояние снято).
        Case {
            name: "after break = z",
            codes: &[0x2C, 0xAC],
            expect: b"z",
        },
        // Цифры со Shift
        Case {
            name: "LShift + 1..0",
            codes: &[
                0x2A, 0x02, 0x82, 0x03, 0x83, 0x04, 0x84, 0x05, 0x85, 0x06, 0x86, 0x07, 0x87,
                0x08, 0x88, 0x09, 0x89, 0x0A, 0x8A, 0x0B, 0x8B, 0xAA,
            ],
            expect: b"!@#$%^&*()",
        },
        // Знаки препинания со Shift
        Case {
            name: "LShift + punctuation",
            codes: &[
                0x2A, 0x29, 0xA9, 0x0C, 0x8C, 0x0D, 0x8D, 0x1A, 0x9A, 0x1B, 0x9B, 0x2B, 0xAB,
                0x27, 0xA7, 0x28, 0xA8, 0x33, 0xB3, 0x34, 0xB4, 0x35, 0xB5, 0xAA,
            ],
            expect: b"~_+{}|:\"<>?",
        },
        // Shift не влияет на управляющие клавиши и пробел.
        Case {
            name: "ctrl keys unaffected",
            codes: &[0x2A, 0x1C, 0x0F, 0x01, 0x0E, 0x39, 0xAA],
            expect: b"\n	\x1b\x08 ",
        },
        // Extended-стрелки приводятся к ESC [ X (тот же вид, что из serial).
        Case {
            name: "extended arrows",
            codes: &[0xE0, 0x4D, 0xE0, 0x4B, 0xE0, 0x48, 0xE0, 0x50],
            expect: b"\x1b[C\x1b[D\x1b[A\x1b[B",
        },
        // Break без make не должен «залипать» Shift.
        Case {
            name: "break without make",
            codes: &[0xAA, 0xB6, 0x1E],
            expect: b"a",
        },
        // Отпускание одного Shift не снимает другой.
        Case {
            name: "two shifts held, one released",
            codes: &[0x2A, 0x36, 0xAA, 0x1E, 0x9E, 0xB6],
            expect: b"A",
        },
    ];

    let mut out = [0u8; 4];
    let mut fails = 0usize;

    println!("[test_keyboard] decoding {} scancode sequences", cases.len());
    for case in cases {
        let mut got: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        for &code in case.codes {
            let n = crate::interrupts::decode_scancode(code, &mut out);
            // decode_scancode пишет не больше ёмкости out (4 байта),
            // срез по возвратному размеру всегда в границах.
            got.extend_from_slice(&out[..n]);
        }
        if got.as_slice() == case.expect {
            println!("  OK   {}", case.name);
        } else {
            println!("  FAIL {} expected={:?} got={:?}", case.name, case.expect, got);
            fails += 1;
        }
    }

    // Возвращаем нейтральное состояние: тест выставлял модификаторы и
    // extended-префикс, а «залипший» Shift сломал бы последующий ввод.
    for reset in [0xAAu8, 0xB6, 0xE0, 0x00] {
        crate::interrupts::decode_scancode(reset, &mut out);
    }

    if fails == 0 {
        println!("KEYBOARD OK");
    } else {
        println!("KEYBOARD FAIL: {} case(s)", fails);
    }
}

// Тест вытесняющего планировщика: запускает 2 процесса (loop_a + loop_b),
// которые печатают "A" и "B" по 20 раз каждый, затем завершаются через exit.
// Ожидаемый результат: чередование "A" и "B" (AAABBBAAABBB...),
// затем возврат в shell после завершения обоих процессов.
pub fn test_scheduler() {
    use crate::println;
    static LOOP_A: &[u8] = include_bytes!("../user_programs/loop_a.elf");
    static LOOP_B: &[u8] = include_bytes!("../user_programs/loop_b.elf");

    println!("[test_scheduler] Creating process A (loop_a)...");
    let proc_a = match crate::process::create_elf_process(LOOP_A) {
        Ok(p) => {
            println!("  Process A: P4=0x{:x}, entry=0x{:016x}", p.p4_phys, p.entry_point);
            p
        }
        Err(e) => {
            println!("  FAILED A: {}", e);
            return;
        }
    };

    println!("[test_scheduler] Creating process B (loop_b)...");
    let _proc_b = match crate::process::create_elf_process(LOOP_B) {
        Ok(p) => {
            println!("  Process B: P4=0x{:x}, entry=0x{:016x}", p.p4_phys, p.entry_point);
            p
        }
        Err(e) => {
            println!("  FAILED B: {}", e);
            return;
        }
    };

    println!("[test_scheduler] Launching A (timer will switch to B)...");
    println!("[test_scheduler] Expected: alternating A and B output");
    // Запускаем процесс A. run_process — noreturn.
    // Timer IRQ будет переключать на B через 5 тиков.
    crate::process::run_process(&proc_a);
    // Сюда не вернёмся — возврат через kernel_return_to_shell
    // (когда процесс вызовет exit).
}

// Тест IPC с блокировкой: запускает 2 процесса.
// Процесс A (ipc_receiver, PID=1) запускается ПЕРВЫМ и вызывает
// ipc_recv → блокируется (нет сообщений) → планировщик переключается
// на процесс B (ipc_sender, PID=2). B отправляет сообщение "HELLO"
// процессу A (разблокирует его), затем exit. При exit B планировщик
// переключается на A (теперь Ready). A повторяет int 0x80 → ipc_recv
// получает "HELLO" и выводит его.
// Ожидаемый результат: вывод "HELLO", затем возврат в shell.
pub fn test_ipc() {
    use crate::println;
    static RECEIVER: &[u8] = include_bytes!("../user_programs/ipc_receiver.elf");
    static SENDER: &[u8] = include_bytes!("../user_programs/ipc_sender.elf");

    println!("[test_ipc] Creating process A (ipc_receiver, PID=1)...");
    let proc_a = match crate::process::create_elf_process(RECEIVER) {
        Ok(p) => {
            println!("  Process A: P4=0x{:x}, entry=0x{:016x}", p.p4_phys, p.entry_point);
            p
        }
        Err(e) => {
            println!("  FAILED A: {}", e);
            return;
        }
    };

    println!("[test_ipc] Creating process B (ipc_sender, PID=2)...");
    let _proc_b = match crate::process::create_elf_process(SENDER) {
        Ok(p) => {
            println!("  Process B: P4=0x{:x}, entry=0x{:016x}", p.p4_phys, p.entry_point);
            p
        }
        Err(e) => {
            println!("  FAILED B: {}", e);
            return;
        }
    };

    println!("[test_ipc] Launching A (receiver, will block)...");
    println!("[test_ipc] Expected: HELLO from sender, then return to shell");
    // Запускаем процесс A. run_process — noreturn.
    // A вызовет ipc_recv → блокируется → переключение на B (sender).
    crate::process::run_process(&proc_a);
    // Сюда не вернёмся — возврат через kernel_return_to_shell.
}
