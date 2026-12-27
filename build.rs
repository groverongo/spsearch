fn main() {
    // `sqlx::migrate!` embeds these files, but can't tell Cargo about new ones.
    println!("cargo:rerun-if-changed=migrations");
}
