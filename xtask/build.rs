fn main() {
    println!(
        "cargo:rustc-env=KOIPY_TARGET={}",
        std::env::var("TARGET").expect("Cargo target")
    );
}
