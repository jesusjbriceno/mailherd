fn main() {
    // OpenSSL calls BCryptGenRandom on Windows.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rustc-link-lib=bcrypt");
    }
}
