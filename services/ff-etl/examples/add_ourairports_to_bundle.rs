//! Standalone: add the OurAirports worldwide baseline to an
//! *already-built* bundle in place, without re-running the whole
//! pipeline. Same role as `add_openaip_to_bundle`.
//!
//! Downloads the current OurAirports CSVs, unless `FF_OURAIRPORTS_DIR`
//! names a directory already holding `airports.csv`, `runways.csv` and
//! `airport-frequencies.csv`.
//!
//! ```sh
//! FF_OURAIRPORTS_TARGET_BUNDLE=/path/to/cycle.sqlite \
//!   cargo run -p ff-etl --example add_ourairports_to_bundle
//! ```
use ff_etl::bundle::add_ourairports;
use ff_etl::ourairports;
use std::fs::File;
use std::path::Path;

fn main() {
    tracing_subscriber::fmt::init();
    let target = std::env::var("FF_OURAIRPORTS_TARGET_BUNDLE")
        .expect("set FF_OURAIRPORTS_TARGET_BUNDLE");
    let bundle_path = Path::new(&target);
    assert!(bundle_path.exists(), "target bundle {target} does not exist");

    let data = match std::env::var("FF_OURAIRPORTS_DIR") {
        Ok(dir) => {
            let open = |f: &str| File::open(Path::new(&dir).join(f)).expect(f);
            ourairports::parse(
                open("airports.csv"),
                open("runways.csv"),
                open("airport-frequencies.csv"),
            )
        }
        Err(_) => ourairports::fetch(),
    }
    .expect("load OurAirports");
    println!(
        "OurAirports: {} airports, {} runways, {} frequencies outside the US",
        data.airports.len(),
        data.runways.len(),
        data.frequencies.len()
    );

    let added = add_ourairports(bundle_path, &data).expect("add_ourairports");
    println!("{added:#?}");

    let conn = rusqlite::Connection::open(bundle_path).unwrap();
    for t in ["airport", "runway", "frequency"] {
        let n: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
            .unwrap();
        println!("  {t:<10}{n} rows now in bundle");
    }
}
