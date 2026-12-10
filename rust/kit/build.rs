fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("set by Cargo");
    let crate_name = std::env::var("CARGO_PKG_NAME").expect("set by Cargo");
    include!("../../tools/boundary/edge_guard.rs");
}
