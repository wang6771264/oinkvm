fn main() {
    #[cfg(windows)]
    if let Err(error) = oink_foundation::process::initialize_priority() {
        eprintln!("Oink process priority initialization failed: {error}");
        std::process::exit(1);
    }
    #[cfg(windows)]
    if std::env::var("OINK_MWB_MODE").is_ok_and(|value| {
        let v = value.trim();
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    }) {
        let _ = oink_foundation::process::set_realtime_mode(true);
        oink_foundation::realtime::set_high_mmcss_priority(true);
    }
    #[cfg(windows)]
    if let Err(e) = oink_winsvc::run() {
        eprintln!("Oink input service: {e}");
        std::process::exit(1);
    }
    #[cfg(not(windows))]
    eprintln!("Oink input service requires Windows");
}
