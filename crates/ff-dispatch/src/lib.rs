//! Dispatch: airline-style operational flight plans (OFPs), formerly the standalone "Brief"
//! service, served by ff-api under `/dispatch` (see the web app's Dispatch tab).
//!
//! Real filed routes (Flight Plan Database, cached), live METAR/TAF, forecast winds aloft,
//! fuel/weights, alternates, "surprise me" flights, exports and a SimBrief-style API
//! (docs/API.md). Its navigation data is its own world-wide OurAirports/OpenFlights snapshot,
//! compiled by `ff-dispatch setup` into the dispatch data directory — independent of the FAA
//! cycle bundle the rest of freeflight runs on.
mod aircraft;
mod build_data;
mod data;
mod efb;
mod formats;
mod fun;
mod geo;
mod planner;
mod router;
mod server;
mod store;
mod weather;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

/// Points dispatch at its data directory (db/, cache/, ofps/, raw/). Call once, before
/// [`init`] or [`setup`]; without it `$FF_DISPATCH_DIR` or the workspace's `data/dispatch` is used.
pub fn set_data_dir(dir: PathBuf) {
    data::set_root(dir);
}

/// The data directory in use.
pub fn data_dir() -> PathBuf {
    data::root()
}

/// Loads the compiled navigation database. Errors (with a hint to run `setup`) when it is missing.
pub fn init() -> Result<(), String> {
    data::init().map(|_| ())
}

/// Downloads (if missing, or always with `refresh`) and compiles the open datasets.
pub async fn setup(refresh: bool) -> Result<(), String> {
    build_data::run(refresh).await
}

/// The dispatch HTTP API. `prefix` is the path it is mounted under (e.g. `/dispatch`), used to
/// build the absolute download links inside OFPs. [`init`] must have succeeded first.
pub fn router(prefix: &str) -> axum::Router {
    server::router(prefix)
}
