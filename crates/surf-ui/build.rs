fn main() {
    // the unit tests link libcef: where cargo's own copy is
    println!("cargo:rerun-if-env-changed=CEF_PATH");
    if let Ok(path) = std::env::var("CEF_PATH") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{path}");
    }
}
