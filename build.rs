fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/mini-companion/favicon.ico");
        if let Err(err) = res.compile() {
            println!("cargo:warning=could not embed Windows icon resource: {err}");
        }
    }
}
