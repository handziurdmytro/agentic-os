//! `aos-api` binary (M0 stub).

fn main() {
    let config = aos_api::ApiConfig::default();
    eprintln!(
        "aos-api: not implemented yet (M2); would bind {}",
        config.bind
    );
    std::process::exit(2);
}
