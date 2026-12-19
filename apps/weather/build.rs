fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/../../userland/user.ld");
    println!("cargo:rerun-if-changed=../../userland/user.ld");
}
