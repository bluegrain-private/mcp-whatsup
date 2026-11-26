fn main() {
    println!(
        "{}",
        serde_json::to_string_pretty(&whatsup::api::openapi()).unwrap()
    );
}
