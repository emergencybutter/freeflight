//! ff-dispatch: data setup for the dispatch service (ff-api serves the API itself).
//!
//!   ff-dispatch setup              download + compile the open navigation datasets
//!   ff-dispatch setup --refresh    re-download them first
//!   ff-dispatch serve              serve the API alone on $PORT (default 8081) at /dispatch
//!
//! The data directory is `$FF_DISPATCH_DIR`, default `data/dispatch` in the workspace.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("setup") => {
            let refresh = args.iter().any(|a| a == "--refresh");
            println!("Dispatch data directory: {}", ff_dispatch::data_dir().display());
            if let Err(e) = ff_dispatch::setup(refresh).await {
                eprintln!("setup failed: {e}");
                std::process::exit(1);
            }
        }
        Some("serve") => {
            if let Err(e) = ff_dispatch::init() {
                eprintln!("{e}");
                std::process::exit(1);
            }
            let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8081);
            let app = axum::Router::new().nest("/dispatch", ff_dispatch::router("/dispatch"));
            let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("bind");
            println!("Dispatch API on http://localhost:{port}/dispatch/api/health");
            axum::serve(listener, app).await.expect("server error");
        }
        _ => {
            eprintln!("Usage: ff-dispatch setup [--refresh] | serve");
            std::process::exit(2);
        }
    }
}
