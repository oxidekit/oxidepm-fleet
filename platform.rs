#[cfg(not(all(
    target_os = "linux",
    target_env = "gnu",
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64"),
)))]
compile_error!("Fleet supports only x86_64 and aarch64 Linux with glibc.");
