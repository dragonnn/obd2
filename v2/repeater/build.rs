use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rustc-link-search={}", env!("CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed=memory.x");
    println!("cargo:rerun-if-changed=.cargo/link-uf2.py");

    // Cargo versions differ in how many directories follow <profile>/build/.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let uf2 = out
        .ancestors()
        .find(|dir| dir.ends_with("build"))
        .and_then(|dir| dir.parent())
        .expect("Cargo profile directory")
        .join("repeater-xiao-nrf52840-plus.uf2");
    // Rebuild if the generated image is removed or replaced.
    println!("cargo:rerun-if-changed={}", uf2.display());
    println!(
        "cargo:rustc-link-arg-bin=repeater=--uf2-output={}",
        uf2.display()
    );
}
