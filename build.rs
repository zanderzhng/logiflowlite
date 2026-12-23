fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/macos/clipboard-helper.m");
        println!("cargo:rustc-link-lib=framework=AppKit");
        cc::Build::new()
            .file("native/macos/clipboard-helper.m")
            .flag("-fobjc-arc")
            .compile("clipboard_helper");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }
}
