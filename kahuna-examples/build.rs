fn main() {
  // `include_dir!` does not track the embedded files on stable Rust.
  println!("cargo:rerun-if-changed=../examples");
}
