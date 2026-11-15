use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Ищет инструмент в PATH, затем в ~/.local/bin (пользовательская
/// установка без root). Возвращает имя/путь для Command::new.
fn find_tool(name: &str) -> String {
    if Command::new(name).arg("-v").output().is_ok() {
        return name.to_string();
    }
    if let Ok(home) = env::var("HOME") {
        let local = PathBuf::from(home).join(".local/bin").join(name);
        if local.exists() {
            return local.to_string_lossy().to_string();
        }
    }
    name.to_string()
}

/// Проверяет, что target новее всех зависимостей.
fn up_to_date(target: &Path, deps: &[&Path]) -> bool {
    let target_time = match fs::metadata(target).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    deps.iter().all(|dep| {
        fs::metadata(dep)
            .and_then(|m| m.modified())
            .map(|t| target_time >= t)
            .unwrap_or(false)
    })
}

/// Собирает пользовательские ELF-программы из user_programs/*.asm.
///
/// Нужно до компиляции ядра: src/fs_initrd.rs и src/tests.rs встраивают
/// готовые .elf через include_bytes!. Раньше требовался ручной запуск
/// ./build_all_user.sh, и чистый клон без ELF не собирался.
fn build_user_programs(manifest_dir: &Path) {
    let dir = manifest_dir.join("user_programs");
    if !dir.is_dir() {
        return;
    }
    // Новый .asm в каталоге тоже должен вызывать перезапуск build.rs.
    println!("cargo:rerun-if-changed=user_programs");

    let nasm = find_tool("nasm");
    let ld = find_tool("ld");

    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let asm = entry.path();
        if asm.extension().and_then(|e| e.to_str()) != Some("asm") {
            continue;
        }
        let name = match asm.file_stem().and_then(|s| s.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        // Программы с секцией .data линкуются через syscall_test.ld:
        // ядро применяет W^X, поэтому код (R E) и данные (RW) должны
        // быть отдельными PT_LOAD-сегментами.
        let ld_script_name = match name.as_str() {
            "syscall_test" | "syscall_full" | "ipc_receiver" | "arrow_test"
            | "sysinfo" | "keyboardd" | "seriald" => "syscall_test.ld",
            _ => "hello.ld",
        };
        let ld_script = dir.join(ld_script_name);
        let elf = dir.join(format!("{}.elf", name));
        let obj = dir.join(format!("{}.o", name));

        println!("cargo:rerun-if-changed={}", asm.display());
        println!("cargo:rerun-if-changed={}", ld_script.display());

        if up_to_date(&elf, &[&asm, &ld_script]) {
            continue;
        }

        let status = Command::new(&nasm)
            .args(["-f", "elf64"])
            .arg(&asm)
            .arg("-o")
            .arg(&obj)
            .status()
            .unwrap_or_else(|e| panic!("Failed to execute nasm ({}): {}", nasm, e));
        if !status.success() {
            panic!("NASM failed for {}", asm.display());
        }

        let status = Command::new(&ld)
            .arg("-T")
            .arg(&ld_script)
            .arg("-o")
            .arg(&elf)
            .arg(&obj)
            .args(["-nostdlib", "-static"])
            .status()
            .unwrap_or_else(|e| panic!("Failed to execute ld ({}): {}", ld, e));
        if !status.success() {
            panic!("LD failed for {}", elf.display());
        }
    }
}

/// Рекурсивно собирает .rs-файлы каталога (для списка зависимостей).
fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>, skip: Option<&Path>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if skip.map(|s| path == s).unwrap_or(false) {
            continue;
        }
        if path.is_dir() {
            collect_rs(&path, out, skip);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Собирает user-space программы на Rust (user/src/bin/*.rs).
///
/// Каждая программа линкуется с общей библиотекой `malinka_user`
/// (user/src/lib.rs) и скриптом user/ush.ld. rustc вызывается напрямую:
/// так сборка не зависит от RUSTFLAGS внешнего cargo (там линкер-скрипт
/// ядра) и не конкурирует с ним за target-dir.
fn build_user_rust_programs(manifest_dir: &Path) {
    let user_dir = manifest_dir.join("user");
    let src_dir = user_dir.join("src");
    let bin_dir = src_dir.join("bin");
    if !bin_dir.is_dir() {
        return;
    }
    println!("cargo:rerun-if-changed=user");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap()).join("user");
    if fs::create_dir_all(&out_dir).is_err() {
        panic!("cannot create {}", out_dir.display());
    }

    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let ld_script = user_dir.join("ush.ld");
    let lib_src = src_dir.join("lib.rs");
    let lib_out = out_dir.join("libmalinka_user.rlib");

    // Модули библиотеки (всё, кроме bin/).
    let mut lib_deps: Vec<PathBuf> = Vec::new();
    collect_rs(&src_dir, &mut lib_deps, Some(&bin_dir));
    println!("cargo:rerun-if-changed={}", lib_src.display());
    for dep in &lib_deps {
        println!("cargo:rerun-if-changed={}", dep.display());
    }

    let lib_deps_refs: Vec<&Path> = lib_deps.iter().map(|p| p.as_path()).collect();
    if !up_to_date(&lib_out, &lib_deps_refs) {
        let status = Command::new(&rustc)
            .args([
                "--crate-name",
                "malinka_user",
                "--crate-type",
                "rlib",
                "--edition",
                "2021",
                "--target",
                "x86_64-unknown-none",
                "-O",
                "-C",
                "panic=abort",
                "-C",
                "debuginfo=0",
                // libcore в sysroot собран с отладочной информацией:
                // без strip ELF раздувается с 38 КБ до 650 КБ.
                "-C",
                "strip=debuginfo",
            ])
            .arg(&lib_src)
            .arg("-o")
            .arg(&lib_out)
            .status()
            .unwrap_or_else(|e| panic!("Failed to execute rustc ({}): {}", rustc, e));
        if !status.success() {
            panic!("rustc failed for {}", lib_src.display());
        }
    }

    let entries = match fs::read_dir(&bin_dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let src = entry.path();
        if src.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let name = match src.file_stem().and_then(|s| s.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        let elf = manifest_dir
            .join("user_programs")
            .join(format!("{}.elf", name));

        println!("cargo:rerun-if-changed={}", src.display());
        println!("cargo:rerun-if-changed={}", ld_script.display());

        let mut deps: Vec<&Path> = vec![src.as_path(), ld_script.as_path(), lib_out.as_path()];
        deps.extend(lib_deps.iter().map(|p| p.as_path()));
        if up_to_date(&elf, &deps) {
            continue;
        }

        let status = Command::new(&rustc)
            .args([
                "--crate-name",
                &name,
                "--crate-type",
                "bin",
                "--edition",
                "2021",
                "--target",
                "x86_64-unknown-none",
                "-O",
                "-C",
                "panic=abort",
                "-C",
                "debuginfo=0",
                "-C",
                "strip=debuginfo",
                "--extern",
                &format!("malinka_user={}", lib_out.display()),
                "-L",
                &format!("dependency={}", out_dir.display()),
                "-C",
                "linker=ld",
                "-C",
                &format!("link-arg=-T{}", ld_script.display()),
                "-C",
                "link-arg=-nostdlib",
                "-C",
                "link-arg=-static",
                "-C",
                "link-arg=--no-pie",
            ])
            .arg(&src)
            .arg("-o")
            .arg(&elf)
            .status()
            .unwrap_or_else(|e| panic!("Failed to execute rustc ({}): {}", rustc, e));
        if !status.success() {
            panic!("rustc failed for {}", src.display());
        }
    }
}

fn main() {
    let out_dir = env::var("OUT_DIR").unwrap();
    let out_path = PathBuf::from(&out_dir);

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let manifest_path = PathBuf::from(&manifest_dir);
    let boot_asm = manifest_path.join("src").join("boot.asm");

    // Пользовательские программы — до include_bytes! в основном крейте.
    build_user_programs(&manifest_path);
    build_user_rust_programs(&manifest_path);

    // Компиляция boot.asm в объектный файл
    let nasm = find_tool("nasm");
    let status = Command::new(&nasm)
        .args([
            "-f",
            "elf64",
            boot_asm.to_str().unwrap(),
            "-o",
            &out_path.join("boot.o").to_string_lossy().to_string(),
        ])
        .status()
        .unwrap_or_else(|e| panic!("Failed to execute nasm ({}): {}", nasm, e));

    if !status.success() {
        panic!("NASM assembly failed");
    }

    println!("cargo:rustc-link-search=native={}", out_dir);
    println!("cargo:rustc-link-arg={}", out_path.join("boot.o").display());
    println!("cargo:rerun-if-changed=src/boot.asm");
}
