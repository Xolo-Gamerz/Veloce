fn main() {
    println!("cargo:rustc-check-cfg=cfg(studio_frontend)");
    if std::env::var_os("CARGO_FEATURE_LIVE").is_some() {
        println!("cargo:rustc-cfg=studio_frontend");
    }
    slint_build::compile("ui/studio.slint").expect("compile native Studio preview");
}
