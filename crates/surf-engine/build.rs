fn main() {
    // the unit tests link libcef: where cef-dll-sys has it
    println!("cargo:rerun-if-changed=build.rs");
    // (the example: the one beside it first)
    println!("cargo:rustc-link-arg-examples=-Wl,-rpath,$ORIGIN");
    if let Ok(path) = std::env::var("DEP_CEF_DLL_WRAPPER_CEF_DIR") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{path}");
    }
}
