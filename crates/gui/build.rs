fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=resources/windows.manifest");
        println!("cargo:rerun-if-changed=resources/windows.rc");
        embed_resource::compile("resources/windows.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Failed to embed Windows manifest resource");
    }

    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=resources/macos_a11y.m");
        cc::Build::new()
            .file("resources/macos_a11y.m")
            .flag("-fobjc-arc")
            .compile("macos_a11y");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
