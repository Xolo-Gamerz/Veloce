fn main() {
    println!("cargo:rustc-check-cfg=cfg(studio_frontend)");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=../../packaging/veloce.ico");
    if let Ok(tag) = std::env::var("GITHUB_REF_NAME") {
        if let Some(v) = tag.strip_prefix('v') {
            let parts: Vec<_> = v.split('.').collect();
            if parts.len() == 3 && parts.iter().all(|s| s.parse::<u16>().is_ok()) {
                println!("cargo:rustc-env=VELOCE_RELEASE_VERSION={v}");
            }
        }
    }
    if std::env::var_os("CARGO_FEATURE_LIVE").is_some() {
        println!("cargo:rustc-cfg=studio_frontend");
        #[cfg(windows)]
        winresource::WindowsResource::new()
            .set_icon("../../packaging/veloce.ico")
            .set("ProductName","Veloce")
            .set("FileDescription","Veloce native music player")
            .compile().expect("embed Veloce executable icon");
    }
    slint_build::compile("ui/studio.slint").expect("compile native Studio preview");
}
