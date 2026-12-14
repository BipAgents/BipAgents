// The bridge's data files are embedded (src/assets.rs): rebuild when they change.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(embedded_egress)");
    println!("cargo:rerun-if-env-changed=BIP_EGRESS_DIR");
    if let Some(dir) = std::env::var_os("BIP_EGRESS_DIR") {
        let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        let relay = std::path::PathBuf::from(dir).join(arch).join("bip-egress").canonicalize().expect("Linux relay");
        println!("cargo:rerun-if-changed={}", relay.display());
        println!("cargo:rustc-env=BIP_EGRESS_BINARY={}", relay.display());
        println!("cargo:rustc-cfg=embedded_egress");
    }
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=../docs/migrate");
}
