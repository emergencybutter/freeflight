//! Compiled navigation database (db/*.json): airports, navaids, real city pairs, airlines,
//! plus fixes learned from real routes (cache/fixes.json).
use crate::geo::{self, Pt};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RwyEnd {
    pub id: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub hdg: Option<f64>,
    pub elev: Option<f64>,
    #[serde(default)]
    pub disp: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Runway {
    pub len: f64,
    pub wid: f64,
    pub surf: String,
    pub hard: u8,
    pub lit: u8,
    pub ends: Vec<RwyEnd>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Airport {
    pub icao: String,
    pub iata: String,
    pub name: String,
    pub city: String,
    pub country: String,
    pub lat: f64,
    pub lon: f64,
    pub elev: f64,
    /// L(arge) / M(edium) / S(mall)
    pub t: String,
    pub sched: u8,
    pub rwy: Vec<Runway>,
    #[serde(default)]
    pub lng: f64,
}
impl Airport {
    pub fn pt(&self) -> Pt {
        geo::pt(self.lat, self.lon)
    }
    pub fn rank(&self) -> u8 {
        match self.t.as_str() {
            "L" => 0,
            "M" => 1,
            _ => 2,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Navaid {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub typ: String,
    pub freq: Option<f64>,
    pub lat: f64,
    pub lon: f64,
    pub var: Option<f64>,
    pub ctry: String,
    #[serde(rename = "use")]
    pub usage: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Airline {
    pub icao: String,
    pub iata: String,
    pub name: String,
    pub callsign: String,
    pub country: String,
    pub iso: String,
    pub active: u8,
}

/// A real airline city pair
#[derive(Clone, Debug)]
pub struct CityPair {
    pub o: String,
    pub d: String,
    pub al: Vec<String>,
    pub eq: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fix {
    pub ident: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(rename = "type", default = "fix_type")]
    pub typ: String,
}
fn fix_type() -> String {
    "FIX".into()
}

/// A resolved waypoint
#[derive(Clone, Debug)]
pub struct Resolved {
    pub name: String,
    pub typ: String,
    pub lat: f64,
    pub lon: f64,
    pub freq: Option<f64>,
}
impl Resolved {
    pub fn pt(&self) -> Pt {
        geo::pt(self.lat, self.lon)
    }
}

/// 1x1 degree bucket grid for nearest-neighbour searches. Stores item indices.
#[derive(Default)]
pub struct Grid {
    cells: HashMap<(i32, i32), Vec<(usize, Pt)>>,
}
impl Grid {
    fn key(lat: f64, lon: f64) -> (i32, i32) {
        (lat.floor() as i32, geo::norm180(lon).floor() as i32)
    }
    pub fn add(&mut self, idx: usize, p: Pt) {
        self.cells.entry(Self::key(p.lat, p.lon)).or_default().push((idx, p));
    }
    /// All items within `radius_nm` of p, nearest first: (index, distance)
    pub fn within(&self, p: Pt, radius_nm: f64) -> Vec<(usize, f64)> {
        let mut out = Vec::new();
        let d_lat = (radius_nm / 60.0).ceil() as i32 + 1;
        let cos_lat = (p.lat.to_radians()).cos().max(0.05);
        let d_lon = ((radius_nm / (60.0 * cos_lat)).ceil() as i32 + 1).min(180);
        let (la0, lo0) = (p.lat.floor() as i32, p.lon.floor() as i32);
        let mut seen = HashSet::new();
        for la in (la0 - d_lat)..=(la0 + d_lat) {
            if !(-90..=89).contains(&la) {
                continue;
            }
            for lo in (lo0 - d_lon)..=(lo0 + d_lon) {
                let k = (la, geo::norm180(lo as f64 + 0.5).floor() as i32);
                if !seen.insert(k) {
                    continue;
                }
                if let Some(c) = self.cells.get(&k) {
                    for &(i, q) in c {
                        let d = geo::distance(p, q);
                        if d <= radius_nm {
                            out.push((i, d));
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }
}

pub struct Db {
    pub airports: Vec<Airport>,
    by_icao: HashMap<String, usize>,
    by_iata: HashMap<String, usize>,
    pub navaids: Vec<Navaid>,
    navaids_by_id: HashMap<String, Vec<usize>>,
    pub vor_grid: Grid,
    pub apt_grid: Grid,
    var_grid: Grid,
    pub routes: Vec<CityPair>,
    pub routes_by_orig: HashMap<String, Vec<usize>>,
    pub routes_by_dest: HashMap<String, Vec<usize>>,
    pub airlines: HashMap<String, Airline>,
    fixes: RwLock<HashMap<String, Vec<Fix>>>,
    fixes_dirty: AtomicBool,
}

static DB: OnceLock<Db> = OnceLock::new();

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Sets the dispatch data directory (holding db/, cache/, ofps/, raw/). Must be called before
/// anything touches the data; later calls are ignored.
pub fn set_root(dir: PathBuf) {
    let _ = ROOT.set(dir);
}

/// The dispatch data directory: whatever [`set_root`] chose, else `$FF_DISPATCH_DIR`, else
/// `data/dispatch` under the workspace (the default ff-api data dir layout).
pub fn root() -> PathBuf {
    ROOT.get_or_init(|| {
        std::env::var_os("FF_DISPATCH_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/dispatch"))
    })
    .clone()
}
pub fn db_dir() -> PathBuf {
    root().join("db")
}
fn fixes_file() -> PathBuf {
    root().join("cache").join("fixes.json")
}

fn load<T: for<'de> Deserialize<'de>>(name: &str) -> Result<T, String> {
    let f = db_dir().join(name);
    let text = std::fs::read_to_string(&f)
        .map_err(|_| format!("Missing {}. Run \"cargo run --release -p ff-dispatch -- setup\" first to download and compile the navigation data.", f.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", f.display()))
}

/// Load the database once (idempotent).
pub fn init() -> Result<&'static Db, String> {
    if let Some(d) = DB.get() {
        return Ok(d);
    }
    let d = Db::load()?;
    Ok(DB.get_or_init(|| d))
}

/// The loaded database. Panics if `init` was not called.
pub fn db() -> &'static Db {
    DB.get().expect("data::init() not called")
}

impl Db {
    fn load() -> Result<Db, String> {
        let airports: Vec<Airport> = load("airports.json")?;
        let mut by_icao = HashMap::new();
        let mut by_iata = HashMap::new();
        let mut apt_grid = Grid::default();
        for (i, a) in airports.iter().enumerate() {
            by_icao.insert(a.icao.clone(), i);
            apt_grid.add(i, a.pt());
            if !a.iata.is_empty() && (!by_iata.contains_key(&a.iata) || a.sched == 1) {
                by_iata.insert(a.iata.clone(), i);
            }
        }
        let navaids: Vec<Navaid> = load("navaids.json")?;
        let mut navaids_by_id: HashMap<String, Vec<usize>> = HashMap::new();
        let (mut vor_grid, mut var_grid) = (Grid::default(), Grid::default());
        for (i, n) in navaids.iter().enumerate() {
            navaids_by_id.entry(n.id.clone()).or_default().push(i);
            let p = geo::pt(n.lat, n.lon);
            if n.var.is_some() {
                var_grid.add(i, p);
            }
            // VOR family used by the fallback router (enroute-capable)
            if (n.typ.contains("VOR") || n.typ.contains("TACAN")) && n.usage != "TERMINAL" {
                vor_grid.add(i, p);
            }
        }
        let raw: Vec<(String, String, String, String)> = load("routes.json")?;
        let split = |s: &str| s.split(' ').filter(|x| !x.is_empty()).map(String::from).collect::<Vec<_>>();
        let routes: Vec<CityPair> = raw.into_iter().map(|(o, d, al, eq)| CityPair { al: split(&al), eq: split(&eq), o, d }).collect();
        let mut routes_by_orig: HashMap<String, Vec<usize>> = HashMap::new();
        let mut routes_by_dest: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in routes.iter().enumerate() {
            routes_by_orig.entry(r.o.clone()).or_default().push(i);
            routes_by_dest.entry(r.d.clone()).or_default().push(i);
        }
        let airlines: HashMap<String, Airline> = load("airlines.json")?;
        let db = Db {
            airports, by_icao, by_iata, navaids, navaids_by_id, vor_grid, apt_grid, var_grid,
            routes, routes_by_orig, routes_by_dest, airlines,
            fixes: RwLock::new(HashMap::new()), fixes_dirty: AtomicBool::new(false),
        };
        if let Ok(text) = std::fs::read_to_string(fixes_file()) {
            if let Ok(list) = serde_json::from_str::<Vec<Fix>>(&text) {
                for f in list {
                    db.add_fix(f, false);
                }
            }
        }
        Ok(db)
    }

    pub fn airport(&self, code: &str) -> Option<&Airport> {
        let code = code.trim().to_uppercase();
        if code.is_empty() {
            return None;
        }
        self.by_icao
            .get(&code)
            .or_else(|| if code.len() == 3 { self.by_iata.get(&code) } else { None })
            .map(|&i| &self.airports[i])
    }

    pub fn search_airports(&self, q: &str, limit: usize) -> Vec<&Airport> {
        let q = q.trim().to_uppercase();
        if q.is_empty() {
            return vec![];
        }
        let exact = self.airport(&q);
        let mut matches: Vec<&Airport> = self
            .airports
            .iter()
            .filter(|a| !exact.is_some_and(|e| std::ptr::eq(*a, e)))
            .filter(|a| a.icao.starts_with(&q) || a.iata == q || a.name.to_uppercase().contains(&q) || a.city.to_uppercase().contains(&q))
            .collect();
        matches.sort_by(|a, b| b.sched.cmp(&a.sched).then(a.rank().cmp(&b.rank())));
        exact.into_iter().chain(matches).take(limit).collect()
    }

    /// Magnetic variation (east positive) by inverse-distance weighting of nearby navaids
    pub fn mag_var(&self, p: Pt) -> f64 {
        for r in [150.0, 400.0, 1200.0] {
            let near = self.var_grid.within(p, r);
            if !near.is_empty() {
                let (mut s, mut w) = (0.0, 0.0);
                for &(i, d) in near.iter().take(6) {
                    let k = 1.0 / d.max(1.0).powi(2);
                    s += self.navaids[i].var.unwrap_or(0.0) * k;
                    w += k;
                }
                return s / w;
            }
        }
        0.0
    }

    /// Resolve a waypoint identifier near a reference position
    pub fn resolve_ident(&self, ident: &str, near: Option<Pt>) -> Option<Resolved> {
        let mut cands = Vec::new();
        for &i in self.navaids_by_id.get(ident).into_iter().flatten() {
            let n = &self.navaids[i];
            cands.push(Resolved { name: n.name.clone(), typ: n.typ.clone(), lat: n.lat, lon: n.lon, freq: n.freq });
        }
        for f in self.fixes.read().unwrap().get(ident).into_iter().flatten() {
            cands.push(Resolved { name: String::new(), typ: f.typ.clone(), lat: f.lat, lon: f.lon, freq: None });
        }
        if let Some(&i) = self.by_icao.get(ident) {
            let a = &self.airports[i];
            cands.push(Resolved { name: a.name.clone(), typ: "APT".into(), lat: a.lat, lon: a.lon, freq: None });
        }
        if cands.is_empty() {
            return geo::parse_icao_coord(ident)
                .map(|c| Resolved { name: String::new(), typ: "LATLON".into(), lat: c.lat, lon: c.lon, freq: None });
        }
        match near {
            None => cands.into_iter().next(),
            Some(n) => cands.into_iter().min_by(|x, y| geo::distance(n, x.pt()).total_cmp(&geo::distance(n, y.pt()))),
        }
    }

    pub fn add_fix(&self, f: Fix, persist: bool) {
        if f.ident.is_empty() {
            return;
        }
        let mut fixes = self.fixes.write().unwrap();
        let l = fixes.entry(f.ident.clone()).or_default();
        if l.iter().any(|x| geo::distance(geo::pt(x.lat, x.lon), geo::pt(f.lat, f.lon)) < 2.0) {
            return;
        }
        l.push(f);
        if persist {
            self.fixes_dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn save_fixes(&self) {
        if !self.fixes_dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let all: Vec<Fix> = self.fixes.read().unwrap().values().flatten().cloned().collect();
        let file = fixes_file();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string(&all) {
            let _ = std::fs::write(file, s);
        }
    }
}
