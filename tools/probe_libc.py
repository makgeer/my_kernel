#!/usr/bin/env python3
"""probe_libc.py — автоматическая проверка обоих libc-образов (Bochs nogui).

Для каждого образа (boot-musl.iso, boot-mlibc.iso):
  1. копирует его в boot.iso (Bochs читает именно этот путь);
  2. запускает Bochs с COM1 socket-server (nogui, без X11);
  3. ждёт приглашение kernel shell;
  4. запускает hello и libc_test нужной libc;
  5. проверяет маркеры вывода и код возврата процесса;
  6. сохраняет serial-лог в probe_libc_<libc>.log.

Экран не затрагивается: только serial.

Запуск:
  python3 tools/probe_libc.py [--timeout 120]

Результат: сводка PASS/FAIL по каждому образу в stdout и
probe_libc_report.txt.
"""

import os
import shutil
import socket
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BOCHS = os.path.join(ROOT, "bochs-bin", "bin", "bochs")
CONF = "bochsrc.bxrc"
HOST = "127.0.0.1"
PORT = 8888
BOOT_ISO = os.path.join(ROOT, "boot.iso")
REPORT = os.path.join(ROOT, "probe_libc_report.txt")

PROMPT = "Welcome to Malinka shell!"

# Сценарии: (образ, hello-файл, libc_test-файл, ожидаемые маркеры).
SCENARIOS = [
    (
        "boot-musl.iso",
        "/bin/hello_musl.elf",
        "/bin/libc_test_musl.elf",
        [
            "Hello from musl static binary on Malinka!",
            "libc_test: start",
            "printf: dec=42 hex=2a str=text char=Z ptr=nonnull",
            "malloc small: 64 bytes ok, first=A",
            "malloc big: 262144 bytes ok, last=B",
            "qsort: 1 2 3 4 5 7 8 9",
            "getenv(HOME) = (null)",
            "libc_test: done",
        ],
    ),
    (
        "boot-mlibc.iso",
        "/bin/hello_mlibc.elf",
        "/bin/libc_test_mlibc.elf",
        [
            "Hello from mlibc static binary on Malinka!",
            "libc_test: start",
            "printf: dec=42 hex=2a str=text char=Z ptr=nonnull",
            "malloc small: 64 bytes ok, first=A",
            "malloc big: 262144 bytes ok, last=B",
            "qsort: 1 2 3 4 5 7 8 9",
            "getenv(HOME) = (null)",
            "libc_test: done",
        ],
    ),
]


def log(msg):
    print(msg, flush=True)


class SerialReader(threading.Thread):
    """Читает COM1 в фоне и копит данные в buffer."""

    def __init__(self, sock):
        super().__init__(daemon=True)
        self.sock = sock
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.stop = False

    def run(self):
        while not self.stop:
            try:
                data = self.sock.recv(4096)
                if not data:
                    break
                with self.lock:
                    self.buf.extend(data)
            except socket.timeout:
                continue
            except OSError:
                break

    def text(self):
        with self.lock:
            return self.buf.decode("utf-8", "replace")

    def wait_for(self, marker, timeout):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if marker in self.text():
                return True
            time.sleep(0.2)
        return False

    def dump(self, path):
        with self.lock:
            data = bytes(self.buf)
        with open(path, "wb") as f:
            f.write(data)
        return len(data)


def start_bochs():
    if not os.path.exists(BOCHS):
        sys.exit(f"нет бинарника Bochs: {BOCHS}")
    out = open(os.path.join(ROOT, "probe_libc_bochs.out"), "wb")
    proc = subprocess.Popen(
        [BOCHS, "-q", "-unlock", "-f", CONF],
        cwd=ROOT,
        stdout=out,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
    )
    return proc


def connect_serial(deadline):
    """Подключается к socket-server COM1. Возвращает сокет или None.

    None (а не sys.exit) — чтобы вызывающий код мог убить Bochs и
    освободить порт; иначе процесс остаётся жив и держит 8888.
    """
    last_err = None
    while time.time() < deadline:
        try:
            s = socket.create_connection((HOST, PORT), timeout=2)
            s.settimeout(1)
            return s
        except OSError as e:
            last_err = e
            time.sleep(0.5)
    log(f"не удалось подключиться к COM1 {HOST}:{PORT}: {last_err}")
    return None


def close_serial(sock, reader):
    """Корректно закрывает COM1-соединение.

    ВАЖНО: просто close() при работающем фоновом recv() оставляет
    сокет в CLOSE-WAIT — серверная сторона (Bochs) висит в
    FIN-WAIT-2, порт 8888 остаётся занятым, и СЛЕДУЮЩИЙ Bochs падает
    с "com1: bind() or listen() failed". Порядок обязателен:
    shutdown (будит recv) -> join потока -> close.
    """
    if reader is not None:
        reader.stop = True
    if sock is not None:
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
    if reader is not None:
        reader.join(timeout=2)
    if sock is not None:
        try:
            sock.close()
        except OSError:
            pass


def run_scenario(iso_name, hello, libc_test, markers, timeout):
    """Запускает один образ и проверяет маркеры. Возвращает (ok, строки)."""
    src = os.path.join(ROOT, iso_name)
    if not os.path.exists(src):
        return False, [f"{iso_name}: файл не найден (соберите make_iso.sh)"]

    shutil.copyfile(src, BOOT_ISO)
    lines = [f"=== {iso_name} ==="]

    proc = start_bochs()
    sock = connect_serial(time.time() + 60)
    if sock is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        return False, lines + ["FAIL: Bochs не поднял COM1 (см. probe_libc_bochs.out)"]

    reader = SerialReader(sock)
    reader.start()

    ok = True
    try:
        if not reader.wait_for(PROMPT, timeout):
            lines.append("FAIL: приглашение shell не появилось")
            ok = False
        else:
            for cmd in (
                f"run {hello}",
                f"run {libc_test}",
            ):
                sock.sendall((cmd + "\n").encode())
                lines.append(f"-> {cmd}")
                time.sleep(3)
            # Ждём завершения libc_test и собираем хвост.
            reader.wait_for("libc_test: done", timeout)
            time.sleep(2)

            got = reader.text()
            for m in markers:
                if m in got:
                    lines.append(f"  OK   {m}")
                else:
                    lines.append(f"  FAIL {m}")
                    ok = False
            # Оба процесса должны завершиться кодом 0.
            exits = got.count("exit(0)")
            lines.append(f"  exit(0) x{exits} (ожидалось 2)")
            if exits < 2:
                ok = False
            for bad in ("KERNEL PANIC", "[PF]", "PAGE FAULT"):
                if bad in got:
                    lines.append(f"  FAIL обнаружено: {bad}")
                    ok = False
    finally:
        close_serial(sock, reader)
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        size = reader.dump(
            os.path.join(ROOT, f"probe_libc_{iso_name.replace('.iso', '')}.log")
        )
        lines.append(f"serial: {size} байт")

    return ok, lines


def main():
    timeout = 120
    if "--timeout" in sys.argv:
        timeout = int(sys.argv[sys.argv.index("--timeout") + 1])

    report = []
    all_ok = True
    for iso_name, hello, libc_test, markers in SCENARIOS:
        ok, lines = run_scenario(iso_name, hello, libc_test, markers, timeout)
        report.extend(lines)
        report.append("RESULT: " + ("OK" if ok else "FAIL"))
        all_ok = all_ok and ok

    report.append("")
    report.append("ИТОГ: " + ("OK" if all_ok else "FAIL"))
    with open(REPORT, "w", encoding="utf-8") as f:
        f.write("\n".join(report) + "\n")
    log("\n".join(report))
    sys.exit(0 if all_ok else 1)


if __name__ == "__main__":
    main()
