fn main() {
    if !oc_firewall::init_process() {
        std::process::exit(1);
    }
    unsafe {
        libc::umask(0o077);
    }
    if let Err(err) = std::env::set_current_dir("/") {
        oc_firewall::write_stderr(&format!("oc-firewall: cannot change to /: {err}\n"));
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let code = oc_firewall::run_args(&args);
    std::process::exit(code);
}
