#[path = "../local_device_probe.rs"]
mod local_device_probe;

fn main() {
    let result = local_device_probe::Configuration::parse(std::env::args().skip(1)).and_then(
        |configuration| tauri::async_runtime::block_on(local_device_probe::run(configuration)),
    );
    match result {
        Ok(report) => println!("{}", report),
        Err(error) => {
            eprintln!("local-device-probe-failed: {error}");
            std::process::exit(1);
        }
    }
}
