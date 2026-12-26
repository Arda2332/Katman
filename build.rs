fn main() {
    println!("cargo:rerun-if-changed=assets/katman.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/katman.ico", "1");
        if let Err(err) = res.compile() {
            panic!("Windows ikon kaynağı derlenemedi: {err}");
        }
    }
}
