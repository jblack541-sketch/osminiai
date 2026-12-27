use osminiai::cli;

#[tokio::main]
async fn main() {
    if let Err(err) = cli::run().await {
        eprintln!("osminiai: {err}");
        std::process::exit(1);
    }
}
