fn main() {
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let bridge = root.parent().unwrap().join(".build/release");
    println!(
        "cargo:rerun-if-changed={}/libSottoASR.dylib",
        bridge.display()
    );
    println!("cargo:rustc-link-search=native={}", bridge.display());
    println!("cargo:rustc-link-lib=dylib=SottoASR");
    println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
    if std::env::var("PROFILE").unwrap() != "release" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", bridge.display());
    }
}
