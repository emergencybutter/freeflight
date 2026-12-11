//! Parses a CIFP file (plus optional NASR enrichment and chart imagery)
//! into an `ff-storage`-schema SQLite bundle. Shared by the real pipeline
//! (`pipeline.rs`) and the `build_demo_bundle` example, which differ only
//! in *how* they obtain their inputs (fetched from FAA vs. given as local
//! file paths) — the parsing/insertion logic here is identical either way
//! and was validated against a real CIFP cycle file and NASR subscription
//! (see git history) before this module existed, so it's moved here
//! unchanged rather than rewritten.
use ff_aixm::AixmData;
use ff_charts::{geotiff_to_pmtiles, ChartCatalogEntry, ChartKind, GeoTiffSource};
use ff_cifp::{
    build_airways, build_procedures, classify_line, extract_airport, extract_airway_leg_row,
    extract_ndb_navaid, extract_procedure_leg_row, extract_runway_end, extract_vhf_navaid,
    extract_waypoint, pair_runway_ends, RecordCategory,
};
use ff_core::{
    AirportType, AirspaceClass, AirspaceVolume, AirwayKind, AltitudeConstraint, AltitudeLimit,
    Frequency, FrequencyKind, Navaid, NavaidType, PathAndTerm, Polygon, ProcedureKind, Runway,
    RunwaySurface, SpecialUseKind, SpeedConstraint, TransitionKind, TurnDirection, Waypoint,
};
use ff_nasr::{
    frequencies_for_airport, parse_apt_base, parse_apt_runway, parse_apt_runway_end, parse_frq,
};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("failed to parse CIFP/NASR source data: {0}")]
    Parse(String),
    #[error("failed to convert chart GeoTIFF to PMTiles: {0}")]
    Chart(#[from] ff_charts::ChartIngestError),
    #[error("failed to checksum the produced chart archive: {0}")]
    ChartChecksum(String),
}

/// A source chart GeoTIFF to run through `ff-charts::geotiff_to_pmtiles`
/// and add as a `chart_catalog` row.
///
/// `id` must be unique per `chart_catalog` row (its primary key) — the
/// real pipeline now adds one row per sectional per cycle, so it can't be
/// derived from `cycle_id` alone the way a single-chart-per-cycle bundle
/// could. `tile_url` is what gets stored in the catalog — i.e. the URL
/// clients will fetch tiles from — and depends on who serves the file:
/// the `build_demo_bundle` example uses a site-root-relative path for
/// Vite, the real pipeline uses `ff-api`'s `/bundles/<cycle>/<file>`
/// route.
pub struct ChartSource {
    pub id: String,
    pub geotiff_path: PathBuf,
    pub pmtiles_out: PathBuf,
    pub cycle_id: String,
    pub name: String,
    pub tile_url: String,
    pub kind: ChartKind,
}

/// Everything needed to build one cycle bundle: a CIFP file, optionally a
/// NASR extract directory for enrichment, optionally chart imagery, and
/// optionally a set of ICAOs to restrict to (`None` = the whole file,
/// i.e. a nationwide bundle — CIFP/NASR cover the whole US per file).
pub struct BundleSource {
    pub cifp_path: PathBuf,
    pub nasr_dir: Option<PathBuf>,
    pub chart: Option<ChartSource>,
    pub icaos: Option<HashSet<String>>,
}

fn wanted(icaos: &Option<HashSet<String>>, icao: &str) -> bool {
    match icaos {
        Some(set) => set.contains(icao),
        None => true,
    }
}

#[derive(Debug, Default)]
pub struct BundleStats {
    pub airports: usize,
    pub runways: usize,
    pub frequencies: usize,
    pub procedures: usize,
    pub transitions: usize,
    pub legs: usize,
    pub navaids: usize,
    pub waypoints: usize,
    pub airways: usize,
    pub airway_legs: usize,
    pub has_chart: bool,
}

/// Parses `source` and writes an `ff-storage`-schema SQLite bundle to
/// `output_path`, overwriting any existing file there.
pub fn build_bundle(source: &BundleSource, output_path: &Path) -> Result<BundleStats, BundleError> {
    let icaos = &source.icaos;
    let contents = fs::read_to_string(&source.cifp_path)?;

    let mut airports = Vec::new();
    let mut runway_ends = Vec::new();
    let mut leg_rows = Vec::new();
    let mut airway_leg_rows = Vec::new();

    for line in contents.lines() {
        let Some(record) = classify_line(line) else {
            continue;
        };
        match record.category {
            RecordCategory::Airport => {
                if let Ok(airport) = extract_airport(&record) {
                    if wanted(icaos, &airport.icao) {
                        airports.push(airport);
                    }
                }
            }
            RecordCategory::Runway => {
                if let Ok(end) = extract_runway_end(&record) {
                    if wanted(icaos, &end.airport_icao) {
                        runway_ends.push(end);
                    }
                }
            }
            RecordCategory::Procedure(_) => {
                if let Ok(row) = extract_procedure_leg_row(&record) {
                    if wanted(icaos, &row.airport_icao) {
                        leg_rows.push(row);
                    }
                }
            }
            // Not scoped by `icaos`: airways aren't airport-local, and
            // nationwide it's only ~19k rows. Continuation records fail
            // extraction (by design) and are skipped here like any other
            // malformed line.
            RecordCategory::Airway => {
                if let Ok(row) = extract_airway_leg_row(&record) {
                    airway_leg_rows.push(row);
                }
            }
            _ => {}
        }
    }

    // Every child table references airport(icao) by foreign key, and at
    // nationwide scope the sources genuinely disagree about the airport
    // set: NASR has frequencies for thousands of airports CIFP has no
    // airport record for, and CIFP itself has runway/procedure records
    // for a handful of airports whose airport record fails extraction.
    // Keep only children of airports actually going into the bundle —
    // anything else would fail the FK constraint at insert time (which
    // is exactly how this was discovered; a 5-airport region never hit
    // it).
    // Owned rather than borrowed from `airports`: the NASR enrichment
    // step below needs to mutate `airports` (backfilling `faa_id`) while
    // this set is still alive for `frequencies.retain` afterward, which a
    // borrow can't straddle.
    let airport_icaos: HashSet<String> = airports.iter().map(|a| a.icao.clone()).collect();
    runway_ends.retain(|end| airport_icaos.contains(end.airport_icao.as_str()));
    leg_rows.retain(|row| airport_icaos.contains(row.airport_icao.as_str()));

    let mut runways = pair_runway_ends(&runway_ends);
    let parsed = build_procedures(&leg_rows);
    let (airways, airway_legs) = build_airways(&airway_leg_rows);

    // Resolve procedure and airway leg fixes to real coordinates: a
    // second pass over the file (cheap — `contents` is already in
    // memory) picking out just the VHF/NDB navaids and waypoints
    // actually referenced, rather than every navaid/waypoint in the
    // country. Runway-threshold pseudo-fixes (e.g. "RW28L") won't match
    // anything here and are simply skipped by consumers.
    let mut wanted_fixes: HashSet<String> = parsed
        .legs
        .iter()
        .filter_map(|l| l.fix_ident.clone())
        .collect();
    wanted_fixes.extend(airway_legs.iter().map(|l| l.fix_ident.clone()));
    let mut navaids: Vec<Navaid> = Vec::new();
    let mut waypoints: Vec<Waypoint> = Vec::new();
    let mut seen_navaid_idents = HashSet::new();
    let mut seen_waypoint_idents = HashSet::new();
    for line in contents.lines() {
        let Some(record) = classify_line(line) else {
            continue;
        };
        match record.category {
            RecordCategory::VhfNavaid => {
                if let Ok(navaid) = extract_vhf_navaid(&record) {
                    if wanted_fixes.contains(&navaid.ident)
                        && seen_navaid_idents.insert(navaid.ident.clone())
                    {
                        navaids.push(navaid);
                    }
                }
            }
            RecordCategory::NdbNavaid => {
                if let Ok(navaid) = extract_ndb_navaid(&record) {
                    if wanted_fixes.contains(&navaid.ident)
                        && seen_navaid_idents.insert(navaid.ident.clone())
                    {
                        navaids.push(navaid);
                    }
                }
            }
            RecordCategory::Waypoint => {
                if let Ok(waypoint) = extract_waypoint(&record) {
                    if wanted_fixes.contains(&waypoint.ident)
                        && seen_waypoint_idents.insert(waypoint.ident.clone())
                    {
                        waypoints.push(waypoint);
                    }
                }
            }
            _ => {}
        }
    }

    let mut frequencies = if let Some(nasr_dir) = &source.nasr_dir {
        let (surfaces, frequencies, faa_ids) = load_nasr_enrichment(nasr_dir, icaos)?;
        apply_nasr_surfaces(&mut runways, &surfaces);
        // NASR's ARPT_ID (the FAA 3-4 letter local identifier, e.g. "SFO"
        // for KSFO) has no CIFP equivalent — extract_airport always
        // leaves faa_id `None` (see ff-cifp) — so without this every
        // domestic airport's faa_id sits empty despite the column
        // existing and two call sites already querying it
        // (routes/data.rs's search, routes/weather.rs's METAR lookup).
        // Backfilled here rather than left to whichever inserts first,
        // since this is the one place nationwide CIFP airports and their
        // NASR-sourced identifier meet.
        for a in &mut airports {
            if let Some(faa_id) = faa_ids.get(a.icao.as_str()) {
                a.faa_id = Some(faa_id.clone());
            }
        }
        frequencies
    } else {
        Vec::new()
    };
    // Same FK-integrity filter as runways/legs above, for NASR-sourced
    // frequencies whose airport CIFP doesn't know.
    frequencies.retain(|f| airport_icaos.contains(f.airport_icao.as_str()));

    if fs::metadata(output_path).is_ok() {
        fs::remove_file(output_path)?;
    }
    let output_path_str = output_path
        .to_str()
        .expect("output path must be valid UTF-8");
    let mut conn =
        ff_storage::open(output_path_str).map_err(|e| BundleError::Parse(e.to_string()))?;
    // One transaction around all inserts: a nationwide bundle writes
    // hundreds of thousands of rows, and SQLite fsyncs per statement in
    // autocommit mode — per-row commits took minutes, one transaction
    // takes seconds.
    let conn = conn.transaction()?;

    for a in &airports {
        conn.execute(
            "INSERT INTO airport (icao, faa_id, iata, name, lat, lon, elevation_ft, airport_type, fuel_types)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '')",
            params![a.icao, a.faa_id, a.iata, a.name, a.lat, a.lon, a.elevation_ft, airport_type_str(a.airport_type)],
        )?;
    }

    for r in &runways {
        conn.execute(
            "INSERT INTO runway (airport_icao, ident, length_ft, width_ft, surface,
                                  le_ident, le_lat, le_lon, le_heading_deg,
                                  he_ident, he_lat, he_lon, he_heading_deg)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                r.airport_icao,
                r.ident,
                r.length_ft,
                r.width_ft,
                surface_str(r.surface),
                r.low_end.ident,
                r.low_end.lat,
                r.low_end.lon,
                r.low_end.heading_deg,
                r.high_end.ident,
                r.high_end.lat,
                r.high_end.lon,
                r.high_end.heading_deg,
            ],
        )?;
    }

    for f in &frequencies {
        conn.execute(
            "INSERT INTO frequency (airport_icao, kind, freq_mhz, remarks) VALUES (?1,?2,?3,?4)",
            params![
                f.airport_icao,
                frequency_kind_str(f.kind),
                f.freq_mhz,
                f.remarks
            ],
        )?;
    }

    for p in &parsed.procedures {
        conn.execute(
            "INSERT INTO procedure (id, airport_icao, kind, ident, runway_ident) VALUES (?1,?2,?3,?4,?5)",
            params![p.id, p.airport_icao, procedure_kind_str(p.kind), p.ident, p.runway_ident],
        )?;
    }
    for t in &parsed.transitions {
        conn.execute(
            "INSERT INTO procedure_transition (id, procedure_id, ident, kind) VALUES (?1,?2,?3,?4)",
            params![t.id, t.procedure_id, t.ident, transition_kind_str(t.kind)],
        )?;
    }
    for l in &parsed.legs {
        conn.execute(
            "INSERT INTO procedure_leg (transition_id, seq, path_and_term, fix_ident, course_deg,
                                         altitude_constraint, speed_constraint, turn_direction)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                l.transition_id,
                l.seq,
                path_and_term_str(l.path_and_term),
                l.fix_ident,
                l.course_deg,
                l.altitude.map(altitude_str),
                l.speed.map(speed_str),
                l.turn_direction.map(turn_direction_str),
            ],
        )?;
    }

    for n in &navaids {
        conn.execute(
            "INSERT INTO navaid (ident, navaid_type, lat, lon, elevation_ft, freq_khz, region)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                n.ident,
                navaid_type_str(n.navaid_type),
                n.lat,
                n.lon,
                n.elevation_ft,
                n.freq_khz,
                n.region
            ],
        )?;
    }
    for w in &waypoints {
        conn.execute(
            "INSERT INTO waypoint (ident, lat, lon, region) VALUES (?1,?2,?3,?4)",
            params![w.ident, w.lat, w.lon, w.region],
        )?;
    }

    // airway_leg references airway by rowid FK, so remember each
    // airway's assigned id as it's inserted; legs are already grouped
    // and seq-sorted per airway by `build_airways`.
    let mut airway_ids: HashMap<&str, i64> = HashMap::new();
    for a in &airways {
        conn.execute(
            "INSERT INTO airway (ident, kind) VALUES (?1,?2)",
            params![a.ident, airway_kind_str(a.kind)],
        )?;
        airway_ids.insert(a.ident.as_str(), conn.last_insert_rowid());
    }
    for l in &airway_legs {
        let airway_id = airway_ids[l.airway_ident.as_str()];
        conn.execute(
            "INSERT INTO airway_leg (airway_id, seq, fix_ident, min_altitude_ft, max_altitude_ft)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                airway_id,
                l.seq,
                l.fix_ident,
                l.min_altitude_ft,
                l.max_altitude_ft
            ],
        )?;
    }

    conn.commit()?;

    if let Some(chart_source) = &source.chart {
        add_chart(output_path, chart_source)?;
    }

    Ok(BundleStats {
        airports: airports.len(),
        runways: runways.len(),
        frequencies: frequencies.len(),
        procedures: parsed.procedures.len(),
        transitions: parsed.transitions.len(),
        legs: parsed.legs.len(),
        navaids: navaids.len(),
        waypoints: waypoints.len(),
        airways: airways.len(),
        airway_legs: airway_legs.len(),
        has_chart: source.chart.is_some(),
    })
}

/// Runs `chart.geotiff_path` through `ff-charts::geotiff_to_pmtiles`
/// (writing `chart.pmtiles_out`) and inserts the matching
/// `chart_catalog` row into an already-built bundle at `bundle_path`.
/// Split out from [`build_bundle`] so the real pipeline can add the
/// chart *after* the bundle exists — the crop bbox is derived from the
/// bundle's own airports (see `pipeline.rs`), which don't exist until
/// the bundle is built.
pub fn add_chart(bundle_path: &Path, chart: &ChartSource) -> Result<(), BundleError> {
    let geotiff = GeoTiffSource {
        path: chart.geotiff_path.clone(),
        kind: chart.kind,
        cycle_id: chart.cycle_id.clone(),
    };
    let bbox = geotiff_to_pmtiles(&geotiff, &chart.pmtiles_out)?;
    // Hashed here rather than carried on `ChartCatalogEntry`: that type
    // models the catalog for spatial lookup (`covering`, `of_kind`), and
    // the digest is a distribution concern that only the row needs. See
    // migration 0007 for what the client does with it.
    let sha256 = ff_sync::sha256_file_hex(&chart.pmtiles_out)
        .map_err(|e| BundleError::ChartChecksum(e.to_string()))?;
    let bytes = std::fs::metadata(&chart.pmtiles_out).map(|m| m.len()).ok();
    let entry = ChartCatalogEntry {
        id: chart.id.clone(),
        name: chart.name.clone(),
        kind: chart.kind,
        cycle_id: chart.cycle_id.clone(),
        bbox,
        tile_url: chart.tile_url.clone(),
    };

    let conn = rusqlite::Connection::open(bundle_path)?;
    conn.execute(
        "INSERT INTO chart_catalog
             (id, name, kind, cycle_id, min_lat, min_lon, max_lat, max_lon, tile_url, sha256,
              bytes)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            entry.id,
            entry.name,
            chart_kind_str(entry.kind),
            entry.cycle_id,
            entry.bbox.min_lat,
            entry.bbox.min_lon,
            entry.bbox.max_lat,
            entry.bbox.max_lon,
            entry.tile_url,
            sha256,
            bytes,
        ],
    )?;
    Ok(())
}

/// Records which AIRAC cycle this bundle is, in `airac_cycle`.
///
/// The id and the effective date are the same string — the FAA CIFP cycle
/// date the whole bundle is built from — because that is what a cycle is
/// identified by everywhere else (the published directory name, chart ids,
/// `is_newer` comparisons). `source_version` names where the date came
/// from, so a bundle can say which feed set its cycle.
///
/// Idempotent: re-running the pipeline over a bundle replaces the row.
pub fn add_airac_cycle(bundle_path: &Path, cycle_date: &str) -> Result<(), BundleError> {
    let conn = rusqlite::Connection::open(bundle_path)?;
    conn.execute(
        "INSERT OR REPLACE INTO airac_cycle (id, effective_date, source_version)
         VALUES (?1, ?1, 'FAA CIFP')",
        [cycle_date],
    )?;
    Ok(())
}

/// Inserts every volume from `crate::airspace`'s fetch functions into the
/// bundle's `airspace` table, one row per volume (a busy Class B/C is
/// several rows, one per shelf/sector — see `crate::airspace` docs), in
/// one transaction (same reasoning as `build_bundle`'s insert loop:
/// ~2800 rows across both real FAA sources as of this writing).
pub fn add_airspace(bundle_path: &Path, volumes: &[AirspaceVolume]) -> Result<(), BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;
    for v in volumes {
        let (min_lat, min_lon, max_lat, max_lon) = polygon_bbox(&v.boundary);
        tx.execute(
            "INSERT INTO airspace (id, name, class, floor, ceiling, boundary_geojson, min_lat, min_lon, max_lat, max_lon)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                v.id,
                v.name,
                airspace_class_str(&v.class),
                altitude_limit_str(v.floor),
                altitude_limit_str(v.ceiling),
                polygon_geojson(&v.boundary),
                min_lat,
                min_lon,
                max_lat,
                max_lon,
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Adds one row per FAA d-TPP chart confidently matched to a procedure
/// already in this bundle (`crate::dtpp::fetch_and_match_dtpp_charts`) —
/// same shape as `add_airspace` above.
pub fn add_dtpp_charts(
    bundle_path: &Path,
    charts: &[crate::dtpp::MatchedDtppChart],
) -> Result<(), BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;
    for c in charts {
        tx.execute(
            "INSERT INTO dtpp_chart (airport_icao, procedure_ident, chart_name, pdf_url, cycle)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                c.airport_icao,
                c.procedure_ident,
                c.chart_name,
                c.pdf_url,
                c.cycle
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Inserts openAIP-sourced airports and navaids (DESIGN.md §3.1.2).
///
/// Separate from [`add_aixm`] because openAIP carries no runways,
/// waypoints or airways — deliberately, since it does not have them at
/// official completeness. Airspace goes through `add_airspace`, the same
/// bbox-indexed inserter the FAA and AIXM data use.
///
/// `INSERT OR IGNORE` on airports means an ICAO already present from a
/// higher-priority source wins. That is the tier rule holding at the
/// database level as well as in configuration: official data is never
/// overwritten by community data.
///
/// `cycle_id` is recorded as the attribution's effective date — openAIP
/// is a live snapshot with no AIRAC-style effective date of its own, so
/// the cycle it was pulled into is the closest honest answer to "as of
/// when". Records the `data_source` row the same call the AIXM step
/// makes for SIA: permission to bundle openAIP is conditional on
/// crediting it wherever its data appears (DESIGN.md §3.1.2), and until
/// this call existed, `add_openaip` inserted the rows themselves but
/// never the credit — the About page's `/data/attributions` reads
/// `data_source`, so nothing would have shown up there.
pub fn add_openaip(
    bundle_path: &Path,
    airports: &[ff_core::airport::Airport],
    navaids: &[ff_core::navaid::Navaid],
    cycle_id: &str,
) -> Result<OpenAipStats, BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;

    let mut inserted_airports = 0usize;
    for a in airports {
        inserted_airports += tx.execute(
            "INSERT OR IGNORE INTO airport
                 (icao, faa_id, iata, name, lat, lon, elevation_ft, airport_type, fuel_types)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                a.icao,
                a.faa_id,
                a.iata,
                a.name,
                a.lat,
                a.lon,
                a.elevation_ft,
                airport_type_str(a.airport_type),
                a.fuel_types.join(",")
            ],
        )?;
    }

    let mut inserted_navaids = 0usize;
    for n in navaids {
        inserted_navaids += tx.execute(
            "INSERT INTO navaid (ident, navaid_type, lat, lon, elevation_ft, freq_khz, region)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                n.ident,
                navaid_type_str(n.navaid_type),
                n.lat,
                n.lon,
                n.elevation_ft,
                n.freq_khz,
                n.region
            ],
        )?;
    }

    // Record the openAIP attribution (see the doc comment above) so
    // clients can display it. Idempotent, same as the SIA row add_aixm
    // writes.
    tx.execute(
        "INSERT OR REPLACE INTO data_source (name, effective_date, licence, url, attribution)
         VALUES (?1,?2,?3,?4,?5)",
        params![
            "openAIP",
            cycle_id,
            "openAIP terms of use — free use, no re-sale of the raw data",
            "https://www.openaip.net",
            "openAIP contributors",
        ],
    )?;

    tx.commit()?;
    Ok(OpenAipStats {
        airports: inserted_airports,
        navaids: inserted_navaids,
    })
}

/// How close (km) an OurAirports entry may be to an airport another
/// source supplied, of the same kind (heliport or not), before it is
/// taken to be the same field. Measured against openAIP's UK and German
/// data: the two sources put the same farm strip up to ~2.2 km apart.
/// The one common case of distinct fields this close, a hospital helipad
/// near an airport, is kept apart by the kind check.
const OURAIRPORTS_SAME_FIELD_KM: f64 = 2.5;

/// Closer than this (km), the kind is ignored. openAIP types many
/// helipads as airports, so a helipad it lists sits a few metres from
/// OurAirports' copy with a different kind.
const OURAIRPORTS_SAME_SPOT_KM: f64 = 0.5;

/// Adds the OurAirports baseline tier ([`crate::ourairports`]) to a
/// built bundle. Run it after every other source: it never replaces
/// anything.
///
/// An OurAirports airport is treated as one the bundle already has when
/// its key is already present (ICAO codes are unique worldwide), or when
/// an airport of the same kind lies within [`OURAIRPORTS_SAME_FIELD_KM`],
/// which catches the synthetic `OAIP:` keys openAIP gives fields with no
/// ICAO code. Such an airport is not inserted again, but its runways and
/// frequencies are added if the bundle has none for it. That fills in
/// openAIP and SIA airports, whose sources carry no frequencies and, for
/// openAIP, no runways.
///
/// A key that is present but belongs to an airport far away is a
/// collision between two sources' local identifiers, not a match. That
/// OurAirports entry is skipped.
pub fn add_ourairports(
    bundle_path: &Path,
    data: &crate::ourairports::OurAirportsData,
) -> Result<OurAirportsStats, BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;

    // Existing airports, in a ~2 km grid for the proximity check.
    // icao → (lat, lon, heliport, supplied by another source)
    let mut existing: HashMap<String, (f64, f64, bool, bool)> = HashMap::new();
    {
        let mut stmt = tx.prepare("SELECT icao, lat, lon, airport_type FROM airport")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, String>(3)? == "Heliport",
            ))
        })?;
        for row in rows {
            let (icao, lat, lon, heli) = row?;
            existing.insert(icao, (lat, lon, heli, true));
        }
    }
    const CELL_DEG: f64 = 0.02;
    let cell = |lat: f64, lon: f64| ((lat / CELL_DEG).floor() as i32, (lon / CELL_DEG).floor() as i32);
    let mut grid: HashMap<(i32, i32), Vec<String>> = HashMap::new();
    for (icao, (lat, lon, _, _)) in &existing {
        grid.entry(cell(*lat, *lon)).or_default().push(icao.clone());
    }
    let keys_with = |table: &str| -> Result<HashSet<String>, rusqlite::Error> {
        let mut stmt = tx.prepare(&format!("SELECT DISTINCT airport_icao FROM {table}"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect()
    };
    let has_runways = keys_with("runway")?;
    let has_frequencies = keys_with("frequency")?;

    let mut stats = OurAirportsStats::default();
    // OurAirports key → the bundle airport its runways/frequencies go to.
    let mut target: HashMap<&str, String> = HashMap::new();
    for a in &data.airports {
        let heli = a.airport_type == AirportType::Heliport;
        let matched = if let Some(&(lat, lon, _, _)) = existing.get(&a.icao) {
            if haversine_km(a.lat, a.lon, lat, lon) > 10.0 {
                stats.key_collisions += 1;
                continue;
            }
            Some(a.icao.clone())
        } else {
            let (row, col) = cell(a.lat, a.lon);
            let lon_span = (2.0 / a.lat.to_radians().cos().max(0.05)).ceil() as i32;
            let mut best: Option<(f64, &String)> = None;
            for dr in -2..=2 {
                for dc in -lon_span..=lon_span {
                    for icao in grid.get(&(row + dr, col + dc)).into_iter().flatten() {
                        let (lat, lon, other_heli, prior) = existing[icao];
                        let d = haversine_km(a.lat, a.lon, lat, lon);
                        // Against OurAirports' own earlier entries only
                        // the tight radius applies: two of its farm
                        // strips 2 km apart are two strips.
                        let same = d <= OURAIRPORTS_SAME_SPOT_KM
                            || (prior && other_heli == heli && d <= OURAIRPORTS_SAME_FIELD_KM);
                        if same && best.is_none_or(|(b, _)| d < b) {
                            best = Some((d, icao));
                        }
                    }
                }
            }
            best.map(|(_, icao)| icao.clone())
        };
        match matched {
            Some(icao) => {
                stats.already_present += 1;
                target.insert(a.icao.as_str(), icao);
            }
            None => {
                tx.execute(
                    "INSERT INTO airport
                         (icao, faa_id, iata, name, lat, lon, elevation_ft, airport_type, fuel_types)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        a.icao,
                        a.faa_id,
                        a.iata,
                        a.name,
                        a.lat,
                        a.lon,
                        a.elevation_ft,
                        airport_type_str(a.airport_type),
                        a.fuel_types.join(","),
                    ],
                )?;
                stats.airports += 1;
                target.insert(a.icao.as_str(), a.icao.clone());
                // OurAirports has its own near-duplicates and reused
                // codes; later entries are checked against this one too.
                existing.insert(a.icao.clone(), (a.lat, a.lon, heli, false));
                grid.entry(cell(a.lat, a.lon)).or_default().push(a.icao.clone());
            }
        }
    }

    // Two OurAirports entries can match the same bundle airport; only the
    // first one to supply runways (or frequencies) for it does.
    let mut runways_from: HashMap<&str, &str> = HashMap::new();
    for r in &data.runways {
        let Some(icao) = target.get(r.airport_icao.as_str()) else { continue };
        if has_runways.contains(icao)
            || *runways_from.entry(icao.as_str()).or_insert(r.airport_icao.as_str()) != r.airport_icao
        {
            continue;
        }
        tx.execute(
            "INSERT INTO runway (airport_icao, ident, length_ft, width_ft, surface,
                                  le_ident, le_lat, le_lon, le_heading_deg,
                                  he_ident, he_lat, he_lon, he_heading_deg)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                icao,
                r.ident,
                r.length_ft,
                r.width_ft,
                surface_str(r.surface),
                r.low_end.ident,
                r.low_end.lat,
                r.low_end.lon,
                r.low_end.heading_deg,
                r.high_end.ident,
                r.high_end.lat,
                r.high_end.lon,
                r.high_end.heading_deg,
            ],
        )?;
        stats.runways += 1;
    }

    let mut frequencies_from: HashMap<&str, &str> = HashMap::new();
    for f in &data.frequencies {
        let Some(icao) = target.get(f.airport_icao.as_str()) else { continue };
        if has_frequencies.contains(icao)
            || *frequencies_from.entry(icao.as_str()).or_insert(f.airport_icao.as_str())
                != f.airport_icao
        {
            continue;
        }
        tx.execute(
            "INSERT INTO frequency (airport_icao, kind, freq_mhz, remarks) VALUES (?1,?2,?3,?4)",
            params![icao, frequency_kind_str(f.kind), f.freq_mhz, f.remarks],
        )?;
        stats.frequencies += 1;
    }

    tx.execute(
        "INSERT OR REPLACE INTO data_source (name, effective_date, licence, url, attribution)
         VALUES (?1,?2,?3,?4,?5)",
        params![
            "OurAirports",
            chrono::Utc::now().format("%Y-%m-%d").to_string(),
            "Public domain",
            "https://ourairports.com",
            "OurAirports contributors",
        ],
    )?;

    tx.commit()?;
    Ok(stats)
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * 6371.0 * a.sqrt().asin()
}

#[derive(Debug, Default)]
pub struct OurAirportsStats {
    /// Airports new to the bundle.
    pub airports: usize,
    /// OurAirports entries recognised as an airport another source supplied.
    pub already_present: usize,
    /// Entries skipped because their key belongs to a distant airport.
    pub key_collisions: usize,
    pub runways: usize,
    pub frequencies: usize,
}

#[derive(Debug, Default)]
pub struct OpenAipStats {
    pub airports: usize,
    pub navaids: usize,
}

#[derive(Debug, Default)]
pub struct AixmStats {
    /// Net-new airports inserted (ICAOs already present are `INSERT OR
    /// IGNORE`d and not counted).
    pub airports: usize,
    pub runways: usize,
    pub navaids: usize,
    pub waypoints: usize,
    pub airways: usize,
    pub airway_legs: usize,
}

/// Inserts suggested routings (`crate::preferred_routes::fetch_and_parse`)
/// into an existing bundle — plain appends, since `orig_icao`/`dest_icao`
/// were already resolved and validated against this same bundle's
/// `airport` table by the caller, and there's no natural uniqueness key
/// to dedupe on (the same city pair legitimately has many rows: one per
/// altitude/aircraft/direction variant, or one per CDR reroute code).
pub fn add_preferred_routes(
    bundle_path: &Path,
    routes: &[crate::preferred_routes::PreferredRoute],
) -> Result<usize, BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;
    for r in routes {
        tx.execute(
            "INSERT INTO preferred_route
                 (source, orig_icao, dest_icao, route_string, route_type, altitude, aircraft,
                  direction, area, code, dep_fix, coordination_required, nav_equipment,
                  dep_artcc, arr_artcc, seq)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                r.source,
                r.orig_icao,
                r.dest_icao,
                r.route_string,
                r.route_type,
                r.altitude,
                r.aircraft,
                r.direction,
                r.area,
                r.code,
                r.dep_fix,
                r.coordination_required,
                r.nav_equipment,
                r.dep_artcc,
                r.arr_artcc,
                r.seq,
            ],
        )?;
    }
    tx.commit()?;
    Ok(routes.len())
}

/// Inserts parsed non-US AIXM data (`crate::aixm::load`) into an existing
/// bundle — the non-US analog of the FAA inserts in [`build_bundle`], run
/// as a post-build step like `add_airspace` (DESIGN.md §3.1).
///
/// Same integrity discipline as the FAA path: airports use `INSERT OR
/// IGNORE` on the `airport(icao)` primary key (non-US and US ICAO spaces
/// are disjoint, so this is a guard, not an expected collision); runways
/// are filtered to airports present in this batch to keep the foreign key
/// satisfied. Navaids/waypoints append (their `region` column
/// disambiguates same-ident fixes across regions). Airways append with
/// their legs remapped to the freshly-assigned `airway` rowid — a non-US
/// airway ident that happens to match a US one becomes its own row, which
/// the schema allows (no unique constraint on `airway.ident`).
///
/// AIXM carries no airport comm frequencies in the base export (those are
/// separate `Fqy` features, not parsed), so no frequency rows are added.
pub fn add_aixm(bundle_path: &Path, data: &AixmData) -> Result<AixmStats, BundleError> {
    let mut conn = rusqlite::Connection::open(bundle_path)?;
    let tx = conn.transaction()?;

    let mut inserted_airports = 0usize;
    for a in &data.airports {
        inserted_airports += tx.execute(
            "INSERT OR IGNORE INTO airport
                 (icao, faa_id, iata, name, lat, lon, elevation_ft, airport_type, fuel_types)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                a.icao,
                a.faa_id,
                a.iata,
                a.name,
                a.lat,
                a.lon,
                a.elevation_ft,
                airport_type_str(a.airport_type),
                a.fuel_types.join(","),
            ],
        )?;
    }

    let present: HashSet<&str> = data.airports.iter().map(|a| a.icao.as_str()).collect();

    let mut runways = 0usize;
    for r in &data.runways {
        if !present.contains(r.airport_icao.as_str()) {
            continue;
        }
        tx.execute(
            "INSERT INTO runway (airport_icao, ident, length_ft, width_ft, surface,
                                  le_ident, le_lat, le_lon, le_heading_deg,
                                  he_ident, he_lat, he_lon, he_heading_deg)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                r.airport_icao,
                r.ident,
                r.length_ft,
                r.width_ft,
                surface_str(r.surface),
                r.low_end.ident,
                r.low_end.lat,
                r.low_end.lon,
                r.low_end.heading_deg,
                r.high_end.ident,
                r.high_end.lat,
                r.high_end.lon,
                r.high_end.heading_deg,
            ],
        )?;
        runways += 1;
    }

    for n in &data.navaids {
        tx.execute(
            "INSERT INTO navaid (ident, navaid_type, lat, lon, elevation_ft, freq_khz, region)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                n.ident,
                navaid_type_str(n.navaid_type),
                n.lat,
                n.lon,
                n.elevation_ft,
                n.freq_khz,
                n.region
            ],
        )?;
    }

    for w in &data.waypoints {
        tx.execute(
            "INSERT INTO waypoint (ident, lat, lon, region) VALUES (?1,?2,?3,?4)",
            params![w.ident, w.lat, w.lon, w.region],
        )?;
    }

    // Legs reference airway by rowid, so record each AIXM airway's id as
    // it's inserted (independent of any US airways already in the table).
    let mut airway_ids: HashMap<&str, i64> = HashMap::new();
    for a in &data.airways {
        tx.execute(
            "INSERT INTO airway (ident, kind) VALUES (?1,?2)",
            params![a.ident, airway_kind_str(a.kind)],
        )?;
        airway_ids.insert(a.ident.as_str(), tx.last_insert_rowid());
    }
    let mut airway_legs = 0usize;
    for l in &data.airway_legs {
        if let Some(&airway_id) = airway_ids.get(l.airway_ident.as_str()) {
            tx.execute(
                "INSERT INTO airway_leg (airway_id, seq, fix_ident, min_altitude_ft, max_altitude_ft)
                 VALUES (?1,?2,?3,?4,?5)",
                params![airway_id, l.seq, l.fix_ident, l.min_altitude_ft, l.max_altitude_ft],
            )?;
            airway_legs += 1;
        }
    }

    // Record the SIA attribution (Licence Ouverte requires the source name
    // + the data's effective date) so clients can display it. Idempotent.
    tx.execute(
        "INSERT OR REPLACE INTO data_source (name, effective_date, licence, url, attribution)
         VALUES (?1,?2,?3,?4,?5)",
        params![
            "France (SIA)",
            data.effective,
            "Licence Ouverte",
            "https://www.sia.aviation-civile.gouv.fr",
            "Service de l'Information Aéronautique (SIA)",
        ],
    )?;

    tx.commit()?;

    Ok(AixmStats {
        airports: inserted_airports,
        runways,
        navaids: data.navaids.len(),
        waypoints: data.waypoints.len(),
        airways: data.airways.len(),
        airway_legs,
    })
}

/// Parses the NASR extract at `dir` and returns real runway surfaces
/// (keyed by `(airport_icao, runway_ident)`) and communication
/// frequencies for just the requested `icaos`, merging on top of what
/// CIFP alone can provide (DESIGN.md §9.1 — CIFP has no surface type or
/// comm frequencies at all).
type SurfacesByAirportAndRunway = HashMap<(String, String), RunwaySurface>;

fn load_nasr_enrichment(
    dir: &Path,
    icaos: &Option<HashSet<String>>,
) -> Result<(SurfacesByAirportAndRunway, Vec<Frequency>, HashMap<String, String>), BundleError> {
    let airports = parse_apt_base(&fs::read(dir.join("APT_BASE.csv"))?)
        .map_err(|e| BundleError::Parse(format!("APT_BASE.csv: {e}")))?;
    let runways = parse_apt_runway(&fs::read(dir.join("APT_RWY.csv"))?)
        .map_err(|e| BundleError::Parse(format!("APT_RWY.csv: {e}")))?;
    let runway_ends = parse_apt_runway_end(&fs::read(dir.join("APT_RWY_END.csv"))?)
        .map_err(|e| BundleError::Parse(format!("APT_RWY_END.csv: {e}")))?;
    let freqs = parse_frq(&fs::read(dir.join("FRQ.csv"))?)
        .map_err(|e| BundleError::Parse(format!("FRQ.csv: {e}")))?;

    // ARPT_ID (FAA local id, e.g. "SFO") -> our airport_icao (e.g. "KSFO"):
    // APT_RWY/APT_RWY_END/FRQ are keyed by ARPT_ID, not ICAO.
    let wanted_airports: HashMap<String, String> = airports
        .iter()
        .filter_map(|a| {
            let icao = a.icao_id.clone().unwrap_or_else(|| a.arpt_id.clone());
            wanted(icaos, &icao).then(|| (a.arpt_id.clone(), icao))
        })
        .collect();

    // Group the per-airport child rows once, up front — the per-runway
    // "scan every runway end in the country" version of this was fine
    // for a 5-airport region but quadratic (~45k × ~45k) once bundles
    // went nationwide.
    let mut ends_by_arpt: HashMap<&str, Vec<ff_nasr::AptRunwayEndRow>> = HashMap::new();
    for end in &runway_ends {
        ends_by_arpt
            .entry(end.arpt_id.as_str())
            .or_default()
            .push(end.clone());
    }
    let mut freqs_by_facility: HashMap<&str, Vec<ff_nasr::FrqRow>> = HashMap::new();
    for freq in &freqs {
        freqs_by_facility
            .entry(freq.serviced_facility.as_str())
            .or_default()
            .push(freq.clone());
    }
    static NO_ENDS: &[ff_nasr::AptRunwayEndRow] = &[];
    static NO_FREQS: &[ff_nasr::FrqRow] = &[];

    let mut surfaces = HashMap::new();
    for rwy in &runways {
        let Some(icao) = wanted_airports.get(&rwy.arpt_id) else {
            continue;
        };
        let ends = ends_by_arpt
            .get(rwy.arpt_id.as_str())
            .map_or(NO_ENDS, |v| v.as_slice());
        let runway = ff_nasr::runway_from_rows(rwy, ends, icao);
        surfaces.insert((icao.clone(), runway.ident), runway.surface);
    }

    let mut frequencies = Vec::new();
    for (arpt_id, icao) in &wanted_airports {
        let rows = freqs_by_facility
            .get(arpt_id.as_str())
            .map_or(NO_FREQS, |v| v.as_slice());
        frequencies.extend(frequencies_for_airport(rows, arpt_id, icao));
    }

    // Inverted (icao -> arpt_id) for the caller to backfill `Airport.faa_id`
    // — `wanted_airports` above is keyed the other way round because that's
    // what joining runway/frequency rows needs.
    let faa_ids: HashMap<String, String> = wanted_airports
        .iter()
        .map(|(arpt_id, icao)| (icao.clone(), arpt_id.clone()))
        .collect();

    Ok((surfaces, frequencies, faa_ids))
}

fn apply_nasr_surfaces(
    runways: &mut [Runway],
    surfaces: &HashMap<(String, String), RunwaySurface>,
) {
    for runway in runways.iter_mut() {
        if let Some(surface) = surfaces.get(&(runway.airport_icao.clone(), runway.ident.clone())) {
            runway.surface = *surface;
        }
    }
}

fn airport_type_str(t: AirportType) -> &'static str {
    match t {
        AirportType::Airport => "Airport",
        AirportType::Heliport => "Heliport",
        AirportType::Seaplane => "Seaplane",
        AirportType::Ultralight => "Ultralight",
    }
}

fn surface_str(s: RunwaySurface) -> &'static str {
    match s {
        RunwaySurface::Asphalt => "Asphalt",
        RunwaySurface::Concrete => "Concrete",
        RunwaySurface::Turf => "Turf",
        RunwaySurface::Gravel => "Gravel",
        RunwaySurface::Water => "Water",
        RunwaySurface::Other => "Other",
    }
}

fn frequency_kind_str(k: FrequencyKind) -> &'static str {
    match k {
        FrequencyKind::Ctaf => "CTAF",
        FrequencyKind::Unicom => "UNICOM",
        FrequencyKind::Tower => "TWR",
        FrequencyKind::Ground => "GND",
        FrequencyKind::Approach => "APP",
        FrequencyKind::Departure => "DEP",
        FrequencyKind::Atis => "ATIS",
        FrequencyKind::Awos => "AWOS",
        FrequencyKind::Clearance => "CLNC DEL",
        FrequencyKind::Other => "OTHER",
    }
}

fn procedure_kind_str(k: ProcedureKind) -> &'static str {
    match k {
        ProcedureKind::Sid => "SID",
        ProcedureKind::Star => "STAR",
        ProcedureKind::Approach => "APPROACH",
    }
}

fn airway_kind_str(k: AirwayKind) -> &'static str {
    match k {
        AirwayKind::Victor => "VICTOR",
        AirwayKind::Jet => "JET",
        AirwayKind::RnavLow => "RNAV_LOW",
        AirwayKind::RnavHigh => "RNAV_HIGH",
        AirwayKind::Other => "OTHER",
    }
}

fn transition_kind_str(k: TransitionKind) -> &'static str {
    match k {
        TransitionKind::Enroute => "ENROUTE",
        TransitionKind::Common => "COMMON",
        TransitionKind::Approach => "APPROACH",
        TransitionKind::Missed => "MISSED",
    }
}

fn path_and_term_str(p: PathAndTerm) -> String {
    format!("{p:?}")
}

fn altitude_str(a: AltitudeConstraint) -> String {
    match a {
        AltitudeConstraint::At(ft) => format!("At {ft} ft"),
        AltitudeConstraint::AtOrAbove(ft) => format!("At/above {ft} ft"),
        AltitudeConstraint::AtOrBelow(ft) => format!("At/below {ft} ft"),
        AltitudeConstraint::Between { lower, upper } => format!("Between {lower}-{upper} ft"),
    }
}

fn speed_str(s: SpeedConstraint) -> String {
    match s {
        SpeedConstraint::AtOrBelow(kt) => format!("At/below {kt} kt"),
        SpeedConstraint::At(kt) => format!("At {kt} kt"),
    }
}

fn airspace_class_str(c: &AirspaceClass) -> &'static str {
    match c {
        AirspaceClass::A => "A",
        AirspaceClass::B => "B",
        AirspaceClass::C => "C",
        AirspaceClass::D => "D",
        AirspaceClass::E => "E",
        AirspaceClass::F => "F",
        AirspaceClass::G => "G",
        AirspaceClass::SpecialUse(SpecialUseKind::Moa) => "MOA",
        AirspaceClass::SpecialUse(SpecialUseKind::Restricted) => "RESTRICTED",
        AirspaceClass::SpecialUse(SpecialUseKind::Prohibited) => "PROHIBITED",
        AirspaceClass::SpecialUse(SpecialUseKind::Warning) => "WARNING",
        AirspaceClass::SpecialUse(SpecialUseKind::Alert) => "ALERT",
        // Non-US kinds (DESIGN.md §3.1.2). Each gets its own string so a
        // client shows what it actually is, never a generic label.
        AirspaceClass::SpecialUse(SpecialUseKind::Rmz) => "RMZ",
        AirspaceClass::SpecialUse(SpecialUseKind::Tmz) => "TMZ",
        AirspaceClass::SpecialUse(SpecialUseKind::Atz) => "ATZ",
        AirspaceClass::SpecialUse(SpecialUseKind::Glider) => "GLIDER",
        AirspaceClass::SpecialUse(SpecialUseKind::Parachute) => "PARACHUTE",
        AirspaceClass::SpecialUse(SpecialUseKind::LowFlying) => "LOW FLYING",
    }
}

fn altitude_limit_str(a: AltitudeLimit) -> String {
    match a {
        AltitudeLimit::Msl(ft) => format!("MSL:{ft}"),
        AltitudeLimit::Agl(ft) => format!("AGL:{ft}"),
        AltitudeLimit::FlightLevel(fl) => format!("FL{fl}"),
        AltitudeLimit::Surface => "SFC".to_string(),
        AltitudeLimit::Unlimited => "UNLTD".to_string(),
    }
}

/// `Polygon.points` are `(lat, lon)` (see its doc comment); GeoJSON wants
/// `(lon, lat)` and an explicitly closed ring (`Polygon`'s own doc notes
/// its last point implicitly closes with the first, i.e. isn't repeated
/// in storage) — both handled here on the way out to `boundary_geojson`.
fn polygon_geojson(p: &Polygon) -> String {
    let mut coords: Vec<[f64; 2]> = p.points.iter().map(|&(lat, lon)| [lon, lat]).collect();
    if let Some(&first) = coords.first() {
        coords.push(first);
    }
    serde_json::json!({ "type": "Polygon", "coordinates": [coords] }).to_string()
}

fn polygon_bbox(p: &Polygon) -> (f64, f64, f64, f64) {
    let mut min_lat = f64::MAX;
    let mut min_lon = f64::MAX;
    let mut max_lat = f64::MIN;
    let mut max_lon = f64::MIN;
    for &(lat, lon) in &p.points {
        min_lat = min_lat.min(lat);
        min_lon = min_lon.min(lon);
        max_lat = max_lat.max(lat);
        max_lon = max_lon.max(lon);
    }
    (min_lat, min_lon, max_lat, max_lon)
}

fn chart_kind_str(k: ChartKind) -> &'static str {
    match k {
        ChartKind::Sectional => "Sectional",
        ChartKind::TerminalAreaChart => "TerminalAreaChart",
        ChartKind::VfrFlyway => "VfrFlyway",
        ChartKind::WorldAeronauticalChart => "WorldAeronauticalChart",
        ChartKind::IfrEnrouteLow => "IfrEnrouteLow",
        ChartKind::IfrEnrouteHigh => "IfrEnrouteHigh",
        ChartKind::HelicopterRoute => "HelicopterRoute",
        ChartKind::TerminalProcedurePlate => "TerminalProcedurePlate",
    }
}

fn navaid_type_str(t: NavaidType) -> &'static str {
    match t {
        NavaidType::Vor => "Vor",
        NavaidType::VorDme => "VorDme",
        NavaidType::Vortac => "Vortac",
        NavaidType::Ndb => "Ndb",
        NavaidType::Dme => "Dme",
        NavaidType::Tacan => "Tacan",
    }
}

fn turn_direction_str(t: TurnDirection) -> &'static str {
    match t {
        TurnDirection::Left => "L",
        TurnDirection::Right => "R",
        TurnDirection::Either => "E",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ff_core::{Airport, Airway, AirwayLeg, Runway, RunwayEnd};

    fn airport(icao: &str, lat: f64, lon: f64) -> Airport {
        Airport {
            icao: icao.into(),
            faa_id: None,
            iata: None,
            name: format!("{icao} TEST"),
            lat,
            lon,
            elevation_ft: 100,
            airport_type: AirportType::Airport,
            fuel_types: vec![],
        }
    }
    fn count(conn: &rusqlite::Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn add_aixm_inserts_with_fk_integrity_and_ordered_airway_legs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cycle.sqlite");
        // Pre-existing FAA airport, to exercise INSERT OR IGNORE.
        {
            let conn = ff_storage::open(path.to_str().unwrap()).unwrap();
            conn.execute(
                "INSERT INTO airport (icao, faa_id, iata, name, lat, lon, elevation_ft, airport_type, fuel_types)
                 VALUES ('LFRC', NULL, NULL, 'EXISTING', 49.6, -1.4, 100, 'Airport', '')",
                [],
            )
            .unwrap();
        }

        let data = AixmData {
            airports: vec![airport("LFRC", 49.6, -1.4), airport("LFPG", 49.0, 2.5)],
            runways: vec![
                Runway {
                    airport_icao: "LFPG".into(),
                    ident: "09/27".into(),
                    length_ft: 8000,
                    width_ft: 148,
                    surface: RunwaySurface::Concrete,
                    low_end: RunwayEnd {
                        ident: "09".into(),
                        lat: 49.0,
                        lon: 2.5,
                        heading_deg: 90.0,
                    },
                    high_end: RunwayEnd {
                        ident: "27".into(),
                        lat: 49.0,
                        lon: 2.55,
                        heading_deg: 270.0,
                    },
                },
                // References an airport NOT in this batch → skipped (FK).
                Runway {
                    airport_icao: "ZZZZ".into(),
                    ident: "01/19".into(),
                    length_ft: 3000,
                    width_ft: 75,
                    surface: RunwaySurface::Turf,
                    low_end: RunwayEnd {
                        ident: "01".into(),
                        lat: 0.0,
                        lon: 0.0,
                        heading_deg: 10.0,
                    },
                    high_end: RunwayEnd {
                        ident: "19".into(),
                        lat: 0.0,
                        lon: 0.0,
                        heading_deg: 190.0,
                    },
                },
            ],
            airways: vec![Airway {
                ident: "L615".into(),
                kind: AirwayKind::RnavLow,
            }],
            airway_legs: vec![
                AirwayLeg {
                    airway_ident: "L615".into(),
                    seq: 1,
                    fix_ident: "DJL".into(),
                    min_altitude_ft: None,
                    max_altitude_ft: None,
                },
                AirwayLeg {
                    airway_ident: "L615".into(),
                    seq: 2,
                    fix_ident: "LUREN".into(),
                    min_altitude_ft: Some(6500),
                    max_altitude_ft: Some(34500),
                },
                // Orphan leg (no matching airway) → skipped.
                AirwayLeg {
                    airway_ident: "GHOST".into(),
                    seq: 1,
                    fix_ident: "X".into(),
                    min_altitude_ft: None,
                    max_altitude_ft: None,
                },
            ],
            ..Default::default()
        };

        let stats = add_aixm(&path, &data).unwrap();
        assert_eq!(stats.airports, 1, "only LFPG is net-new; LFRC ignored");
        assert_eq!(stats.runways, 1, "ZZZZ runway dropped for FK integrity");
        assert_eq!(stats.airways, 1);
        assert_eq!(stats.airway_legs, 2, "GHOST leg has no airway, skipped");

        let conn = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(count(&conn, "airport"), 2);
        assert_eq!(count(&conn, "runway"), 1);
        assert_eq!(count(&conn, "airway"), 1);
        assert_eq!(count(&conn, "airway_leg"), 2);
        // The collided airport kept its original FAA row.
        let name: String = conn
            .query_row("SELECT name FROM airport WHERE icao='LFRC'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(name, "EXISTING");
        // Legs joined to the right airway rowid, in order.
        let first_fix: String = conn
            .query_row(
                "SELECT fix_ident FROM airway_leg JOIN airway ON airway.id = airway_leg.airway_id
                 WHERE airway.ident='L615' AND seq=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(first_fix, "DJL");
    }

    #[test]
    fn add_ourairports_fills_gaps_without_duplicating() {
        use crate::ourairports::OurAirportsData;
        use ff_core::{AirportType, Frequency, FrequencyKind};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cycle.sqlite");
        {
            let conn = ff_storage::open(path.to_str().unwrap()).unwrap();
            for (icao, lat, lon, kind) in [
                ("EDDF", 50.0333, 8.5706, "Airport"),     // openAIP, no runways
                ("OAIP:DE-1", 49.0, 9.0, "Airport"),      // openAIP field, no ICAO
                ("OAIP:DE-2", 48.0, 10.0, "Airport"),     // openAIP-typed helipad
                ("X001", 10.0, 10.0, "Airport"),          // reused local code
            ] {
                conn.execute(
                    "INSERT INTO airport (icao, name, lat, lon, elevation_ft, airport_type, fuel_types)
                     VALUES (?1, 'EXISTING', ?2, ?3, 0, ?4, '')",
                    params![icao, lat, lon, kind],
                )
                .unwrap();
            }
        }
        let ap = |icao: &str, lat: f64, lon: f64, t: AirportType| Airport {
            airport_type: t,
            ..airport(icao, lat, lon)
        };
        let rwy = |icao: &str| Runway {
            airport_icao: icao.into(),
            ident: "09/27".into(),
            length_ft: 3000,
            width_ft: 60,
            surface: RunwaySurface::Turf,
            low_end: RunwayEnd { ident: "09".into(), lat: 0.0, lon: 0.0, heading_deg: 90.0 },
            high_end: RunwayEnd { ident: "27".into(), lat: 0.0, lon: 0.0, heading_deg: 270.0 },
        };
        let freq = |icao: &str| Frequency {
            airport_icao: icao.into(),
            kind: FrequencyKind::Tower,
            freq_mhz: 118.5,
            remarks: None,
        };
        let data = OurAirportsData {
            airports: vec![
                ap("EDDF", 50.0379, 8.5622, AirportType::Airport), // same ICAO
                ap("DE-0001", 49.01, 9.0, AirportType::Airport),   // ~1.1 km from OAIP:DE-1
                ap("DE-0002", 48.0, 10.001, AirportType::Heliport), // 70 m from OAIP:DE-2
                ap("DE-0003", 49.0, 9.05, AirportType::Heliport),  // 3.6 km away: new
                ap("X001", 40.0, 10.0, AirportType::Airport),      // far: collision
                ap("HKJK", -1.319, 36.925, AirportType::Airport),  // new
                ap("KE-1", -1.32, 36.925, AirportType::Airport),   // 110 m from HKJK
            ],
            runways: vec![rwy("EDDF"), rwy("DE-0001"), rwy("HKJK"), rwy("KE-1"), rwy("X001")],
            frequencies: vec![freq("EDDF"), freq("HKJK")],
        };
        let stats = add_ourairports(&path, &data).unwrap();
        assert_eq!(
            (stats.airports, stats.already_present, stats.key_collisions),
            (2, 4, 1),
            "{stats:?}"
        );

        let conn = rusqlite::Connection::open(&path).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM airport"), 6);
        assert_eq!(count("SELECT COUNT(*) FROM airport WHERE name = 'EXISTING'"), 4);
        // EDDF and the openAIP field get runways; HKJK gets one set, not
        // its near-duplicate's as well; the collision gets none.
        let runways: Vec<String> = conn
            .prepare("SELECT airport_icao FROM runway ORDER BY airport_icao")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(runways, ["EDDF", "HKJK", "OAIP:DE-1"]);
        assert_eq!(count("SELECT COUNT(*) FROM frequency"), 2);
        assert_eq!(count("SELECT COUNT(*) FROM data_source WHERE name = 'OurAirports'"), 1);
    }
}
