#[path = "../account_acceptance.rs"]
mod account_acceptance;

fn main() {
    let result = account_acceptance::admitted(std::env::args().skip(1))
        .and_then(|()| tauri::async_runtime::block_on(account_acceptance::run()));
    match result {
        Ok(report) => {
            println!("{report}");
            if !account_acceptance::passed(&report) {
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("account-acceptance-failed: {error}");
            std::process::exit(1);
        }
    }
}
