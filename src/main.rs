#![forbid(unsafe_code)]
//! SigmaOS-systemd-sysctl CLI — sysctl drop-in management.
//!
//!   sysctl-conf list [file]             Entries in the conf file
//!   sysctl-conf get <key> [file]        Configured value
//!   sysctl-conf runtime <key>           Live kernel value (sysctl -n)
//!   sysctl-conf set <key> <value> [--file F]
//!   sysctl-conf unset <key> [--file F]
//!   sysctl-conf apply [--file F|--system]   sysctl -p / --system
//!   sysctl-conf check [file]            Syntax-validate the file
//!
//! Default file: /etc/sysctl.d/99-sigmaos.conf or $SIGMAOS_SYSCTL_CONF.

use std::process::ExitCode;

use systemd_sysctl::{apply_file, apply_system, parse_conf, runtime_get, SysctlStore};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-systemd-sysctl: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-systemd-sysctl <command>\n\
         \n\
         commands:\n\
         \x20 list [file]\n\
         \x20 get <key> [file]\n\
         \x20 runtime <key>\n\
         \x20 set <key> <value> [--file F]\n\
         \x20 unset <key> [--file F]\n\
         \x20 apply [--file F|--system]\n\
         \x20 check [file]";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

/// Store from `--file F` if present, else `positional` file arg, else
/// the system default.
fn store_for(args: &[String], positional: Option<&String>) -> SysctlStore {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--file" || a == "-f" {
            if let Some(v) = it.next() {
                return SysctlStore::new(v.as_str());
            }
        }
    }
    positional
        .filter(|p| !p.starts_with('-'))
        .map(|p| SysctlStore::new(p.as_str()))
        .unwrap_or_else(SysctlStore::system)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        help();
    }
    match args[0].as_str() {
        "list" => {
            let store = store_for(&args[1..], args.get(1));
            match store.entries() {
                Ok(entries) => {
                    for e in &entries {
                        println!("{} = {}", e.key, e.value);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "get" => {
            let Some(key) = args.get(1) else {
                return fail("usage: get <key> [file]");
            };
            let store = store_for(&args[2..], args.get(2));
            match store.get(key) {
                Ok(Some(v)) => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                Ok(None) => fail(format!("{key}: not set in {}", store.path().display())),
                Err(e) => fail(e),
            }
        }
        "runtime" => {
            let Some(key) = args.get(1) else {
                return fail("usage: runtime <key>");
            };
            match runtime_get(key) {
                Ok(v) => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "set" => {
            let Some(key) = args.get(1) else {
                return fail("usage: set <key> <value> [--file F]");
            };
            // Value = args[2] unless it looks like a flag; join remaining
            // non-flag args so `set kernel.hostname my host` is rejected
            // cleanly (values with spaces need quoting anyway).
            let mut value_parts: Vec<&str> = Vec::new();
            let mut it = args[2..].iter();
            while let Some(a) = it.next() {
                if a.starts_with("--") {
                    // skip flag and its value
                    let _ = it.next();
                } else {
                    value_parts.push(a);
                }
            }
            if value_parts.is_empty() {
                return fail("set requires a value");
            }
            if value_parts.len() > 1 {
                return fail("value must be a single argument (quote it if it contains spaces)");
            }
            let store = store_for(&args[2..], None);
            match store.set(key, value_parts[0]) {
                Ok(()) => {
                    println!("{key} = {}", value_parts[0]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "unset" => {
            let Some(key) = args.get(1) else {
                return fail("usage: unset <key> [--file F]");
            };
            let store = store_for(&args[2..], None);
            match store.unset(key) {
                Ok(true) => {
                    println!("{key} removed");
                    ExitCode::SUCCESS
                }
                Ok(false) => fail(format!("{key}: not set")),
                Err(e) => fail(e),
            }
        }
        "apply" => {
            if args.iter().any(|a| a == "--system") {
                match apply_system() {
                    Ok(()) => {
                        println!("sysctl --system applied");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            } else {
                let store = store_for(&args[1..], None);
                match apply_file(store.path()) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => fail(e),
                }
            }
        }
        "check" => {
            let store = store_for(&args[1..], args.get(1));
            match std::fs::read_to_string(store.path()) {
                Ok(text) => match parse_conf(&text) {
                    Ok(entries) => {
                        println!(
                            "{}: {} entries, syntax ok",
                            store.path().display(),
                            entries.len()
                        );
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(format!("{}: {e}", store.path().display())),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("{}: (empty)", store.path().display());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
