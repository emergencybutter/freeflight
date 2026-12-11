//! The worldwide baseline tier: every airport, runway and airport
//! frequency in **OurAirports** (DESIGN.md §3.1.4), for the parts of the
//! world no better source covers.
//!
//! # Why a third tier
//!
//! The official-AIXM tier (France) and the openAIP tier (a list of named
//! states) are added a country at a time, so most of the world had no
//! airports at all: a route to Nairobi or Sydney could not even be
//! started. OurAirports is one download for the whole planet and is
//! **public domain**, so it needs no per-country licence review. It is
//! community-maintained, though, so it only ever *fills gaps*:
//!
//! - It runs **last**. An airport another source already supplied is
//!   never replaced; see [`crate::bundle::add_ourairports`] for how
//!   duplicates are recognised.
//! - The countries in [`AUTHORITATIVE_COUNTRIES`] are skipped outright:
//!   the FAA's NASR already lists every public and private US facility,
//!   so OurAirports could only add stale copies there.
//! - Closed airports and balloonports are dropped.
//!
//! What it adds beyond airports: runways and frequencies. openAIP and the
//! SIA export carry neither (or only runways), so the same rows also fill
//! in airports that the higher tiers supplied **without** any.
//!
//! # Runway geometry
//!
//! About two thirds of OurAirports runways have no threshold coordinates.
//! The map draws a runway as a line between its two ends, so those ends
//! are reconstructed from the airport's reference point, the runway's
//! length and its heading (from the data, else from the runway number).
//! That gives the right orientation and length but can be off by a few
//! hundred metres in position. Helipads and runways with no usable
//! heading get both ends on the reference point.

use ff_core::airport::{
    Airport, AirportType, Frequency, FrequencyKind, Runway, RunwayEnd, RunwaySurface,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use thiserror::Error;

const BASE_URL: &str = "https://davidmegginson.github.io/ourairports-data";

/// Countries whose authoritative source is complete enough that
/// OurAirports could only add duplicates: the US and the territories
/// NASR covers.
pub const AUTHORITATIVE_COUNTRIES: &[&str] = &["US", "PR", "VI", "GU", "AS", "MP", "UM"];

#[derive(Debug, Error)]
pub enum OurAirportsError {
    #[error("download of {file} failed: {source}")]
    Fetch {
        file: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("couldn't read {file}: {source}")]
    Csv {
        file: &'static str,
        #[source]
        source: csv::Error,
    },
}

/// The converted dataset, ready for [`crate::bundle::add_ourairports`].
#[derive(Debug, Default)]
pub struct OurAirportsData {
    pub airports: Vec<Airport>,
    pub runways: Vec<Runway>,
    pub frequencies: Vec<Frequency>,
}

/// Whether `FF_OURAIRPORTS` turns the step off. It is on by default:
/// unlike openAIP it needs no key.
pub fn enabled() -> bool {
    !matches!(
        std::env::var("FF_OURAIRPORTS").as_deref().map(str::trim),
        Ok("0") | Ok("off") | Ok("false")
    )
}

/// Downloads the three CSV files and converts them.
pub fn fetch() -> Result<OurAirportsData, OurAirportsError> {
    let client = crate::fetch::http_client();
    let get = |file: &'static str| -> Result<Vec<u8>, OurAirportsError> {
        let fetch_err = |source| OurAirportsError::Fetch { file, source };
        let resp = client
            .get(format!("{BASE_URL}/{file}"))
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(fetch_err)?;
        Ok(resp.bytes().map_err(fetch_err)?.to_vec())
    };
    let airports = get("airports.csv")?;
    let runways = get("runways.csv")?;
    let frequencies = get("airport-frequencies.csv")?;
    parse(&airports[..], &runways[..], &frequencies[..])
}

/// Parses and converts the three files, read from anywhere (the tests and
/// the bundle-patching example pass local copies).
pub fn parse(
    airports: impl Read,
    runways: impl Read,
    frequencies: impl Read,
) -> Result<OurAirportsData, OurAirportsError> {
    let raw_airports: Vec<RawAirport> = read_csv("airports.csv", airports)?;
    let raw_runways: Vec<RawRunway> = read_csv("runways.csv", runways)?;
    let raw_frequencies: Vec<RawFrequency> = read_csv("airport-frequencies.csv", frequencies)?;

    let mut out = OurAirportsData::default();
    // OurAirports' own ident → the key the airport is stored under, plus
    // its reference point for runway reconstruction.
    let mut kept: HashMap<String, (String, f64, f64)> = HashMap::new();
    for raw in &raw_airports {
        if let Some(airport) = airport(raw) {
            kept.insert(raw.ident.clone(), (airport.icao.clone(), airport.lat, airport.lon));
            out.airports.push(airport);
        }
    }
    for raw in &raw_runways {
        if let Some((key, lat, lon)) = kept.get(&raw.airport_ident) {
            if let Some(r) = runway(raw, key, *lat, *lon) {
                out.runways.push(r);
            }
        }
    }
    for raw in &raw_frequencies {
        if let Some((key, _, _)) = kept.get(&raw.airport_ident) {
            if let Some(f) = frequency(raw, key) {
                out.frequencies.push(f);
            }
        }
    }
    Ok(out)
}

fn read_csv<T: for<'de> Deserialize<'de>>(
    file: &'static str,
    input: impl Read,
) -> Result<Vec<T>, OurAirportsError> {
    csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(input)
        .deserialize()
        .collect::<Result<_, _>>()
        .map_err(|source| OurAirportsError::Csv { file, source })
}

#[derive(Debug, Deserialize)]
struct RawAirport {
    ident: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    latitude_deg: Option<f64>,
    longitude_deg: Option<f64>,
    elevation_ft: Option<f64>,
    iso_country: String,
    #[serde(default)]
    icao_code: String,
    #[serde(default)]
    iata_code: String,
}

#[derive(Debug, Deserialize)]
struct RawRunway {
    airport_ident: String,
    length_ft: Option<f64>,
    width_ft: Option<f64>,
    surface: String,
    closed: Option<u8>,
    le_ident: String,
    le_latitude_deg: Option<f64>,
    le_longitude_deg: Option<f64>,
    #[serde(rename = "le_heading_degT")]
    le_heading_deg_t: Option<f64>,
    he_ident: String,
    he_latitude_deg: Option<f64>,
    he_longitude_deg: Option<f64>,
    #[serde(rename = "he_heading_degT")]
    he_heading_deg_t: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawFrequency {
    airport_ident: String,
    #[serde(rename = "type")]
    kind: String,
    description: String,
    frequency_mhz: Option<f64>,
}

fn nonempty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_uppercase())
}

fn airport(a: &RawAirport) -> Option<Airport> {
    let airport_type = match a.kind.as_str() {
        "large_airport" | "medium_airport" | "small_airport" => AirportType::Airport,
        "heliport" => AirportType::Heliport,
        "seaplane_base" => AirportType::Seaplane,
        _ => return None, // closed, balloonport
    };
    if AUTHORITATIVE_COUNTRIES.contains(&a.iso_country.as_str()) {
        return None;
    }
    let (lat, lon) = (a.latitude_deg?, a.longitude_deg?);
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) || (lat == 0.0 && lon == 0.0)
    {
        return None;
    }
    // The ICAO code when there is one, else OurAirports' ident: the GPS
    // code where one exists (what a pilot would type), else its own
    // "CC-1234" id, which cannot collide with an ICAO code.
    let icao = nonempty(&a.icao_code).or_else(|| nonempty(&a.ident))?;
    Some(Airport {
        icao,
        faa_id: None,
        iata: nonempty(&a.iata_code),
        name: a.name.trim().to_string(),
        lat,
        lon,
        elevation_ft: a.elevation_ft.map(|e| e.round() as i32).unwrap_or(0),
        airport_type,
        fuel_types: Vec::new(),
    })
}

fn runway(r: &RawRunway, key: &str, lat: f64, lon: f64) -> Option<Runway> {
    if r.closed == Some(1) {
        return None;
    }
    let le = r.le_ident.trim().to_uppercase();
    let he = r.he_ident.trim().to_uppercase();
    if le.is_empty() && he.is_empty() {
        return None;
    }
    let length_ft = r.length_ft.unwrap_or(0.0).max(0.0);
    let ident = if he.is_empty() { le.clone() } else { format!("{le}/{he}") };

    let heading = r
        .le_heading_deg_t
        .or(r.he_heading_deg_t.map(|h| h + 180.0))
        .or_else(|| heading_from_ident(&le))
        .or_else(|| heading_from_ident(&he).map(|h| h + 180.0))
        .map(|h| h.rem_euclid(360.0));

    let surveyed = match (r.le_latitude_deg, r.le_longitude_deg, r.he_latitude_deg, r.he_longitude_deg) {
        (Some(a), Some(b), Some(c), Some(d)) => Some(((a, b), (c, d))),
        _ => None,
    };
    let ((le_lat, le_lon), (he_lat, he_lon)) = match (surveyed, heading) {
        (Some(ends), _) => ends,
        (None, Some(h)) if length_ft > 0.0 => {
            let half_m = length_ft * 0.3048 / 2.0;
            (offset(lat, lon, h + 180.0, half_m), offset(lat, lon, h, half_m))
        }
        _ => ((lat, lon), (lat, lon)),
    };
    let le_heading = heading.unwrap_or(0.0);
    Some(Runway {
        airport_icao: key.to_string(),
        ident,
        length_ft: length_ft.round() as u32,
        width_ft: r.width_ft.unwrap_or(0.0).max(0.0).round() as u32,
        surface: surface(&r.surface),
        low_end: RunwayEnd { ident: le, lat: le_lat, lon: le_lon, heading_deg: le_heading },
        high_end: RunwayEnd {
            ident: he,
            lat: he_lat,
            lon: he_lon,
            heading_deg: r.he_heading_deg_t.unwrap_or((le_heading + 180.0).rem_euclid(360.0)),
        },
    })
}

/// "09L" → 90°, "N" → 0°. Magnetic rather than true, which is close
/// enough to orient a runway drawn without surveyed thresholds.
fn heading_from_ident(ident: &str) -> Option<f64> {
    let digits: String = ident.chars().take_while(char::is_ascii_digit).collect();
    if !digits.is_empty() {
        let n: u32 = digits.parse().ok()?;
        return (1..=36).contains(&n).then(|| f64::from(n) * 10.0);
    }
    match ident {
        "N" => Some(0.0),
        "NE" => Some(45.0),
        "E" => Some(90.0),
        "SE" => Some(135.0),
        "S" => Some(180.0),
        "SW" => Some(225.0),
        "W" => Some(270.0),
        "NW" => Some(315.0),
        _ => None,
    }
}

/// The point `dist_m` metres from (`lat`, `lon`) on bearing `bearing_deg`.
fn offset(lat: f64, lon: f64, bearing_deg: f64, dist_m: f64) -> (f64, f64) {
    const R: f64 = 6_371_000.0;
    let (phi1, lambda1, theta, delta) =
        (lat.to_radians(), lon.to_radians(), bearing_deg.to_radians(), dist_m / R);
    let phi2 = (phi1.sin() * delta.cos() + phi1.cos() * delta.sin() * theta.cos()).asin();
    let lambda2 = lambda1
        + (theta.sin() * delta.sin() * phi1.cos()).atan2(delta.cos() - phi1.sin() * phi2.sin());
    (phi2.to_degrees(), (lambda2.to_degrees() + 540.0).rem_euclid(360.0) - 180.0)
}

/// OurAirports surfaces are free text in many languages ("ASPH-G",
/// "CONC", "GRASS / SOD", "PIÇARRA"); match on the common stems.
fn surface(s: &str) -> RunwaySurface {
    let s = s.trim().to_uppercase();
    let has = |stems: &[&str]| stems.iter().any(|p| s.contains(p));
    if has(&["WAT"]) {
        RunwaySurface::Water
    } else if has(&["CON", "PEM"]) && !has(&["ASP", "BIT"]) {
        RunwaySurface::Concrete
    } else if has(&["ASP", "BIT", "TAR", "PAVED", "MAC"]) || s == "PAV" {
        RunwaySurface::Asphalt
    } else if has(&["TURF", "GRS", "GRASS", "GRE", "SOD"]) {
        RunwaySurface::Turf
    } else if has(&["GRV", "GVL", "GRAVEL", "DIRT", "EARTH", "SAND", "CLAY", "SOIL", "COR", "LAT", "PI"]) {
        RunwaySurface::Gravel
    } else {
        RunwaySurface::Other
    }
}

fn frequency(f: &RawFrequency, key: &str) -> Option<Frequency> {
    let mhz = f.frequency_mhz?;
    // Airport comms are VHF airband or military UHF; the ~5% of rows
    // outside both are kHz values, HF or typos.
    if !((108.0..=137.0).contains(&mhz) || (225.0..=400.0).contains(&mhz)) {
        return None;
    }
    let kind = match f.kind.trim().to_uppercase().as_str() {
        "CTAF" | "MF" | "ATF" => FrequencyKind::Ctaf,
        "UNIC" | "UNICOM" | "A/G" | "A/A" | "RDO" | "RADIO" => FrequencyKind::Unicom,
        "TWR" | "TOWER" => FrequencyKind::Tower,
        "GND" | "GROUND" => FrequencyKind::Ground,
        "APP" | "ARR" | "DIR" => FrequencyKind::Approach,
        "DEP" => FrequencyKind::Departure,
        "ATIS" | "D-ATIS" => FrequencyKind::Atis,
        "AWOS" | "ASOS" | "AWIS" => FrequencyKind::Awos,
        "CLD" | "DEL" | "CLNC" => FrequencyKind::Clearance,
        _ => FrequencyKind::Other,
    };
    let remarks = match (f.kind.trim(), f.description.trim()) {
        ("", "") => None,
        (k, "") => Some(k.to_string()),
        ("", d) => Some(d.to_string()),
        (k, d) if d.eq_ignore_ascii_case(k) => Some(d.to_string()),
        (k, d) => Some(format!("{k} — {d}")),
    };
    Some(Frequency { airport_icao: key.to_string(), kind, freq_mhz: mhz, remarks })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AIRPORTS: &str = "\"id\",\"ident\",\"type\",\"name\",\"latitude_deg\",\"longitude_deg\",\"elevation_ft\",\"continent\",\"iso_country\",\"iso_region\",\"municipality\",\"scheduled_service\",\"icao_code\",\"iata_code\",\"gps_code\",\"local_code\",\"home_link\",\"wikipedia_link\",\"keywords\"
1,\"HKJK\",\"large_airport\",\"Jomo Kenyatta International Airport\",-1.319239,36.925015,5330,\"AF\",\"KE\",\"KE-110\",\"Nairobi\",\"yes\",\"HKJK\",\"NBO\",\"HKJK\",,,,
2,\"KE-0042\",\"small_airport\",\"Some Farm Strip\",-0.5,36.5,,\"AF\",\"KE\",\"KE-200\",,\"no\",,,,,,,
3,\"00AK\",\"small_airport\",\"Lowell Field\",59.94,-151.69,450,\"NA\",\"US\",\"US-AK\",,\"no\",,,\"00AK\",\"00AK\",,,
4,\"XX-1\",\"closed\",\"Gone Field\",10,10,,\"AF\",\"KE\",\"KE-1\",,\"no\",,,,,,,
5,\"KE-0043\",\"heliport\",\"No Position\",,,,\"AF\",\"KE\",\"KE-1\",,\"no\",,,,,,,
";
    const RUNWAYS: &str = "\"id\",\"airport_ref\",\"airport_ident\",\"length_ft\",\"width_ft\",\"surface\",\"lighted\",\"closed\",\"le_ident\",\"le_latitude_deg\",\"le_longitude_deg\",\"le_elevation_ft\",\"le_heading_degT\",\"le_displaced_threshold_ft\",\"he_ident\",\"he_latitude_deg\",\"he_longitude_deg\",\"he_elevation_ft\",\"he_heading_degT\",\"he_displaced_threshold_ft\"
1,1,\"HKJK\",13507,150,\"ASP\",1,0,\"06\",-1.33,36.91,,59,,\"24\",-1.31,36.94,,239,
2,2,\"KE-0042\",3000,60,\"GRASS / SOD\",0,0,\"09\",,,,,,\"27\",,,,,
3,2,\"KE-0042\",1000,60,\"DIRT\",0,1,\"18\",,,,,,\"36\",,,,,
4,3,\"00AK\",2500,70,\"GRVL\",0,0,\"N\",,,,,,\"S\",,,,,
";
    const FREQS: &str = "\"id\",\"airport_ref\",\"airport_ident\",\"type\",\"description\",\"frequency_mhz\"
1,1,\"HKJK\",\"TWR\",\"TWR\",118.7
2,1,\"HKJK\",\"ATIS\",\"ATIS\",127.2
3,2,\"KE-0042\",\"A/G\",\"Farm radio\",123.5
4,2,\"KE-0042\",\"NDB\",,3.32
";

    fn data() -> OurAirportsData {
        parse(AIRPORTS.as_bytes(), RUNWAYS.as_bytes(), FREQS.as_bytes()).unwrap()
    }

    #[test]
    fn keeps_open_non_us_airports_with_a_position() {
        let d = data();
        let keys: Vec<_> = d.airports.iter().map(|a| a.icao.as_str()).collect();
        assert_eq!(keys, ["HKJK", "KE-0042"]);
        let jkia = &d.airports[0];
        assert_eq!(jkia.iata.as_deref(), Some("NBO"));
        assert_eq!(jkia.elevation_ft, 5330);
        assert_eq!(d.airports[1].elevation_ft, 0);
    }

    #[test]
    fn surveyed_runway_ends_are_used_as_is() {
        let d = data();
        let r = d.runways.iter().find(|r| r.airport_icao == "HKJK").unwrap();
        assert_eq!(r.ident, "06/24");
        assert_eq!(r.surface, RunwaySurface::Asphalt);
        assert_eq!((r.low_end.lat, r.low_end.lon), (-1.33, 36.91));
        assert_eq!(r.high_end.heading_deg, 239.0);
    }

    #[test]
    fn unsurveyed_runway_is_rebuilt_around_the_reference_point() {
        let d = data();
        let strips: Vec<_> = d.runways.iter().filter(|r| r.airport_icao == "KE-0042").collect();
        assert_eq!(strips.len(), 1, "the closed runway is dropped");
        let r = strips[0];
        assert_eq!(r.surface, RunwaySurface::Turf);
        assert_eq!((r.low_end.heading_deg, r.high_end.heading_deg), (90.0, 270.0));
        // Runway 09 starts west of the reference point and 27 east of it,
        // 3000 ft (914 m) apart, on the same latitude.
        assert!(r.low_end.lon < 36.5 && r.high_end.lon > 36.5);
        assert!((r.low_end.lat - -0.5).abs() < 1e-6 && (r.high_end.lat - -0.5).abs() < 1e-6);
        let metres = (r.high_end.lon - r.low_end.lon).to_radians() * 6_371_000.0 * (-0.5f64).to_radians().cos();
        assert!((metres - 914.4).abs() < 1.0, "{metres}");
    }

    #[test]
    fn frequencies_are_classified_and_out_of_band_rows_dropped() {
        let d = data();
        let kinds: Vec<_> = d.frequencies.iter().map(|f| (f.airport_icao.as_str(), f.kind)).collect();
        assert_eq!(
            kinds,
            [
                ("HKJK", FrequencyKind::Tower),
                ("HKJK", FrequencyKind::Atis),
                ("KE-0042", FrequencyKind::Unicom)
            ]
        );
        assert_eq!(d.frequencies[0].remarks.as_deref(), Some("TWR"));
        assert_eq!(d.frequencies[2].remarks.as_deref(), Some("A/G — Farm radio"));
    }

    #[test]
    fn heading_comes_from_the_runway_number_when_not_published() {
        assert_eq!(heading_from_ident("09L"), Some(90.0));
        assert_eq!(heading_from_ident("36"), Some(360.0));
        assert_eq!(heading_from_ident("H1"), None);
        assert_eq!(heading_from_ident("NW"), Some(315.0));
    }

    #[test]
    fn surfaces_match_common_spellings() {
        assert_eq!(surface("ASPH-G"), RunwaySurface::Asphalt);
        assert_eq!(surface("CONC"), RunwaySurface::Concrete);
        assert_eq!(surface("ASPH/ CONC"), RunwaySurface::Asphalt);
        assert_eq!(surface("GRVL"), RunwaySurface::Gravel);
        assert_eq!(surface("GRE"), RunwaySurface::Turf);
        assert_eq!(surface("WATER-E"), RunwaySurface::Water);
        assert_eq!(surface("UNK"), RunwaySurface::Other);
    }
}
