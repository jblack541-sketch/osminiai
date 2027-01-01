fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/mini-companion/favicon.ico");
        if let Err(err) = res.compile() {
            println!("cargo:warning=could not embed Windows icon resource: {err}");
        }
    }
    // Windows gives the main thread a 1 MB stack by default (Linux uses 8 MB). Unoptimized
    // dev and test builds use more stack per call, and some CLI commands overflowed it on
    // Windows ("thread 'main' has overflowed its stack"). Reserve 8 MB there, like Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        } else {
            println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
        }
    }
}
