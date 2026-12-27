use osminiai::cli;

#[tokio::main]
async fn main() {
    if let Err(err) = cli::run().await {
        if std::env::args_os().any(|s| s == "--json") {
            println!(
                "{}",
                serde_json::json!({"ok":false,"error":err.to_string()})
            )
        }
        eprintln!("osminiai: {err}");
        std::process::exit(1);
    }
}
