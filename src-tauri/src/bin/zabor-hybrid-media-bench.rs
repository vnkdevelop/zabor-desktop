#[path = "../media_receiver_probe.rs"]
pub mod media_receiver_probe;

fn main() {
    let result = media_receiver_probe::Configuration::parse(std::env::args().skip(1)).and_then(
        |configuration| {
            println!(
                "{}",
                serde_json::json!({"state":"media-benchmark-starting","pid":std::process::id()})
            );
            tauri::async_runtime::block_on(media_receiver_probe::run(configuration))
        },
    );
    match result {
        Ok(report) => println!(
            "{}",
            serde_json::json!({"state":"media-benchmark-complete","report":report})
        ),
        Err(error) => {
            eprintln!("media-benchmark-failed: {error}");
            std::process::exit(1);
        }
    }
}
