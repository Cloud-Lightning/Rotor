fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=../native/assets/rotor.ico");
        winresource::WindowsResource::new()
            .set_icon("../native/assets/rotor.ico")
            .set("ProductName", "Rotor Setup")
            .set("FileDescription", "Rotor v1.0.0 安装程序")
            .set("CompanyName", "Cloud-Lightning")
            .compile()
            .expect("Windows installer resource");
    }
}
