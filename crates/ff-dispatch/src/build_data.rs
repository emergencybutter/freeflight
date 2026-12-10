//! Downloads (if missing) and compiles the open datasets used by the dispatcher.
//!   OurAirports (public domain): airports, runways, navaids
//!   OpenFlights (ODbL):          real airline city pairs + airlines
//! Output: <dispatch dir>/db/*.json
use crate::data::{self, Airline, Airport, Navaid, RwyEnd, Runway};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

const SOURCES: &[(&str, &str)] = &[
    ("airports.csv", "https://davidmegginson.github.io/ourairports-data/airports.csv"),
    ("runways.csv", "https://davidmegginson.github.io/ourairports-data/runways.csv"),
    ("navaids.csv", "https://davidmegginson.github.io/ourairports-data/navaids.csv"),
    ("routes.dat", "https://raw.githubusercontent.com/jpatokal/openflights/master/data/routes.dat"),
    ("airlines.dat", "https://raw.githubusercontent.com/jpatokal/openflights/master/data/airlines.dat"),
    ("countries.dat", "https://raw.githubusercontent.com/jpatokal/openflights/master/data/countries.dat"),
];

fn raw_dir() -> PathBuf {
    data::root().join("raw")
}

async fn download(force: bool) -> Result<(), String> {
    std::fs::create_dir_all(raw_dir()).map_err(|e| e.to_string())?;
    for (file, url) in SOURCES {
        let dest = raw_dir().join(file);
        if !force && dest.exists() {
            continue;
        }
        print!("Downloading {file} ... ");
        let res = reqwest::get(*url).await.map_err(|e| format!("{url}: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("{url}: HTTP {}", res.status().as_u16()));
        }
        let bytes = res.bytes().await.map_err(|e| format!("{url}: {e}"))?;
        std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
        println!("ok");
    }
    Ok(())
}

/// RFC4180-ish CSV parser (quotes, escaped quotes, commas in fields).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field, mut q) = (Vec::new(), String::new(), false);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if q {
            if c == '"' {
                if it.peek() == Some(&'"') {
                    field.push('"');
                    it.next();
                } else {
                    q = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            q = true;
        } else if c == ',' {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if c != '\r' {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn read_raw(file: &str) -> Result<String, String> {
    let p = raw_dir().join(file);
    let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_table(file: &str) -> Result<Vec<HashMap<String, String>>, String> {
    let mut rows = parse_csv(&read_raw(file)?);
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let head = rows.remove(0);
    Ok(rows
        .into_iter()
        .filter(|r| r.len() == head.len())
        .map(|r| head.iter().cloned().zip(r).collect())
        .collect())
}

fn num(v: Option<&String>) -> Option<f64> {
    let v = v?;
    if v.is_empty() || v == "\\N" { None } else { v.parse().ok() }
}
fn r5(v: f64) -> f64 {
    crate::geo::jround(v * 1e5) / 1e5
}
/// ICAO codes that OurAirports is missing, keyed by its `ident` (usually the FAA LID).
/// Without one of the three code columns holding a 4-letter code the airport is skipped.
const ICAO_OVERRIDES: &[(&str, &str)] = &[
    ("KEB", "PAAW"), // Nanwalek (English Bay), Alaska
];

fn is_icao(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_uppercase())
}

fn build() -> Result<(), String> {
    let db = data::db_dir();
    std::fs::create_dir_all(&db).map_err(|e| e.to_string())?;
    let write = |name: &str, json: String| std::fs::write(db.join(name), json).map_err(|e| e.to_string());

    // ---------- Airports ----------
    let mut airports: HashMap<String, Airport> = HashMap::new();
    let mut by_ref: HashMap<String, String> = HashMap::new();
    let rank = |t: &str| "LMS".find(t).unwrap_or(3);
    for a in read_table("airports.csv")? {
        let t = match a["type"].as_str() {
            "large_airport" => "L",
            "medium_airport" => "M",
            "small_airport" => "S",
            _ => continue,
        };
        let icao = match ICAO_OVERRIDES.iter().find(|(id, _)| *id == a["ident"]) {
            Some((_, code)) => code.to_string(),
            None => [&a["icao_code"], &a["gps_code"], &a["ident"]].into_iter().find(|c| is_icao(c)).cloned().unwrap_or_default(),
        };
        if !is_icao(&icao) {
            continue;
        }
        if let Some(prev) = airports.get(&icao) {
            // keep the "bigger" one on ICAO collisions
            if rank(&prev.t) <= rank(t) {
                continue;
            }
        }
        let ap = Airport {
            icao: icao.clone(), iata: a["iata_code"].clone(), name: a["name"].clone(), city: a["municipality"].clone(), country: a["iso_country"].clone(),
            lat: r5(a["latitude_deg"].parse().unwrap_or(0.0)), lon: r5(a["longitude_deg"].parse().unwrap_or(0.0)),
            elev: num(a.get("elevation_ft")).unwrap_or(0.0), t: t.into(), sched: (a["scheduled_service"] == "yes") as u8, rwy: vec![], lng: 0.0,
        };
        airports.insert(icao.clone(), ap);
        by_ref.insert(a["id"].clone(), icao);
    }

    // ---------- Runways ----------
    const HARD: [&str; 8] = ["ASP", "CON", "PEM", "BIT", "TAR", "PAV", "ASF", "PER"];
    for r in read_table("runways.csv")? {
        let Some(ap) = by_ref.get(&r["airport_ref"]).and_then(|i| airports.get_mut(i)) else { continue };
        if r["closed"] == "1" {
            continue;
        }
        let Some(len) = num(r.get("length_ft")).filter(|l| *l > 0.0) else { continue };
        if r["le_ident"].is_empty() || r["le_ident"].starts_with('H') {
            continue;
        }
        let surf = r["surface"].to_uppercase();
        let end = |p: &str| RwyEnd {
            id: r[&format!("{p}_ident")].clone(),
            lat: num(r.get(&format!("{p}_latitude_deg"))),
            lon: num(r.get(&format!("{p}_longitude_deg"))),
            hdg: num(r.get(&format!("{p}_heading_degT"))),
            elev: num(r.get(&format!("{p}_elevation_ft"))),
            disp: num(r.get(&format!("{p}_displaced_threshold_ft"))).unwrap_or(0.0),
        };
        let mut ends = vec![end("le")];
        if !r["he_ident"].is_empty() {
            ends.push(end("he"));
        }
        ap.rwy.push(Runway {
            len, wid: num(r.get("width_ft")).unwrap_or(0.0), hard: HARD.iter().any(|h| surf.contains(h)) as u8,
            surf: if surf.is_empty() { "UNK".into() } else { surf }, lit: (r["lighted"] == "1") as u8, ends,
        });
    }
    // Drop airports without any runway info
    let mut out: Vec<Airport> = airports.into_values().filter(|a| !a.rwy.is_empty()).collect();
    out.sort_by(|a, b| a.icao.cmp(&b.icao));
    for a in &mut out {
        a.lng = a.rwy.iter().map(|r| r.len).fold(0.0, f64::max);
    }
    write("airports.json", serde_json::to_string(&out).unwrap())?;
    println!("airports: {}", out.len());

    // ---------- Navaids ----------
    const NAV: [&str; 7] = ["VOR", "VOR-DME", "VORTAC", "NDB", "NDB-DME", "TACAN", "DME"];
    let navaids: Vec<Navaid> = read_table("navaids.csv")?
        .into_iter()
        .filter(|n| NAV.contains(&n["type"].as_str()) && !n["ident"].is_empty())
        .map(|n| Navaid {
            id: n["ident"].clone(), name: n["name"].clone(), typ: n["type"].clone(), freq: num(n.get("frequency_khz")),
            lat: r5(n["latitude_deg"].parse().unwrap_or(0.0)), lon: r5(n["longitude_deg"].parse().unwrap_or(0.0)),
            var: num(n.get("magnetic_variation_deg")), ctry: n["iso_country"].clone(), usage: n.get("usageType").cloned().unwrap_or_default(),
        })
        .collect();
    write("navaids.json", serde_json::to_string(&navaids).unwrap())?;
    println!("navaids: {}", navaids.len());

    // ---------- Airlines ----------
    let mut country_iso: HashMap<String, String> = HashMap::new();
    for r in parse_csv(&read_raw("countries.dat")?) {
        if let [name, iso, ..] = r.as_slice() {
            if !iso.is_empty() && iso != "\\N" {
                country_iso.insert(name.clone(), iso.clone());
            }
        }
    }
    let mut airlines: BTreeMap<String, Airline> = BTreeMap::new();
    let mut airline_by_id: HashMap<String, Airline> = HashMap::new();
    for row in parse_csv(&read_raw("airlines.dat")?) {
        if row.len() < 8 {
            continue;
        }
        let (id, name, iata, icao, callsign, country, active) = (&row[0], &row[1], &row[3], &row[4], &row[5], &row[6], &row[7]);
        if !(icao.len() == 3 && icao.bytes().all(|b| b.is_ascii_uppercase())) {
            continue;
        }
        let al = Airline {
            icao: icao.clone(), iata: if iata != "\\N" && iata != "-" { iata.clone() } else { String::new() }, name: name.clone(),
            callsign: if callsign != "\\N" { callsign.clone() } else { String::new() }, country: country.clone(),
            iso: country_iso.get(country).cloned().unwrap_or_default(), active: (active == "Y") as u8,
        };
        airline_by_id.insert(id.clone(), al.clone());
        if airlines.get(icao).is_none_or(|prev| al.active == 1 && prev.active == 0) {
            airlines.insert(icao.clone(), al);
        }
    }

    // ---------- Real routes (city pairs) ----------
    let mut iata_to: HashMap<&str, &Airport> = HashMap::new();
    for ap in &out {
        if ap.iata.is_empty() {
            continue;
        }
        let better = match iata_to.get(ap.iata.as_str()) {
            None => true,
            Some(prev) => (ap.sched == 1 && prev.sched == 0) || rank(&ap.t) < rank(&prev.t),
        };
        if better {
            iata_to.insert(&ap.iata, ap);
        }
    }
    struct P { o: String, d: String, al: BTreeSet<String>, eq: BTreeSet<String> }
    let mut pairs: Vec<P> = Vec::new();
    let mut pair_idx: HashMap<String, usize> = HashMap::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    for row in parse_csv(&read_raw("routes.dat")?) {
        if row.len() < 9 || row[7] != "0" {
            continue;
        }
        let (Some(a), Some(b)) = (iata_to.get(row[2].as_str()), iata_to.get(row[4].as_str())) else { continue };
        if a.icao == b.icao {
            continue;
        }
        let key = format!("{}-{}", a.icao, b.icao);
        let i = *pair_idx.entry(key).or_insert_with(|| {
            pairs.push(P { o: a.icao.clone(), d: b.icao.clone(), al: BTreeSet::new(), eq: BTreeSet::new() });
            pairs.len() - 1
        });
        // IATA codes are reused over time; only trust operators based in one of the endpoint countries
        if let Some(al) = airline_by_id.get(&row[1]) {
            if al.iso.is_empty() || al.iso == a.country || al.iso == b.country {
                pairs[i].al.insert(al.icao.clone());
                used.insert(al.icao.clone());
            }
        }
        for e in row[8].split(' ').filter(|e| !e.is_empty()) {
            pairs[i].eq.insert(e.to_string());
        }
    }
    let join = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(" ");
    let routes: Vec<(String, String, String, String)> = pairs.iter().map(|p| (p.o.clone(), p.d.clone(), join(&p.al), join(&p.eq))).collect();
    write("routes.json", serde_json::to_string(&routes).unwrap())?;
    println!("city pairs: {}", routes.len());

    airlines.retain(|k, v| used.contains(k) || v.active == 1);
    write("airlines.json", serde_json::to_string(&airlines).unwrap())?;
    println!("airlines: {}", airlines.len());
    Ok(())
}

pub async fn run(force: bool) -> Result<(), String> {
    download(force).await?;
    build()?;
    println!("Data ready in {}", data::db_dir().display());
    Ok(())
}
