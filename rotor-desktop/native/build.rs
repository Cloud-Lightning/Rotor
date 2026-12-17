fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rustc-link-arg=/STACK:8388608");
        println!("cargo:rerun-if-changed=assets/rotor.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/rotor.ico")
            .set("ProductName", "Rotor")
            .set("FileDescription", "小转 Rotor")
            .set("CompanyName", "Cloud-Lightning")
            .compile().expect("Windows application icon");
    }
}
