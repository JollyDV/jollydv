//! `jdv-setup.exe`: on Windows, the DLL search is limited to System32 first, then the
//! command line runs against the Win32 system; anywhere else it exits 2 with "Windows only".
#![deny(unsafe_code)]

#[cfg(windows)]
fn main() {
    use jdv_platform_win_setup::{cli, win};

    if let Err(e) = win::harden_dll_search() {
        println!("jdv-setup: {e}");
        std::process::exit(1);
    }
    // A non-Unicode argument is a usage error, never passed on altered.
    let args: Option<Vec<String>> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok())
        .collect();
    let Some(args) = args else {
        println!("usage error: an argument isn't valid Unicode");
        std::process::exit(cli::USAGE_EXIT_CODE);
    };
    std::process::exit(cli::run_cli(args, &mut win::Win32System));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("jdv-setup: Windows only");
    std::process::exit(2);
}
