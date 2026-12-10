//! Route sourcing, in priority order:
//!   1. Route string supplied by the user (resolved against navaids, learned fixes, coordinates)
//!   2. Real routes filed on Flight Plan Database (real AIRAC airways), cached on disk
//!   3. Built-in generator: VOR-to-VOR along the great circle, NAT-style lat/lon points over oceans
use crate::aircraft::Aircraft;
use crate::data::{self, Airport, Fix};
use crate::geo::{self, Pt};
use crate::weather::{short_err, HTTP};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

const FPDB: &str = "https://api.flightplandatabase.com";
static AIRWAY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[A-Z]{1,2}\d{1,4}|[A-Z]\d{1,3}[A-Z]?|U[A-Z]\d{1,4})$").unwrap());
static PROC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{2,5}\d[A-Z]$").unwrap()); // SID/STAR names like BPK7G
static JUNK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[_/]|^(T-?O-?[CD]|TOC|TOD)$").unwrap());
static NUMCOORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?\d+(\.\d+)?_[+-]?-?\d").unwrap());
static ARINC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}[NSEW]$").unwrap());
static TRACK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{1,2}$").unwrap());

#[derive(Clone, Debug)]
pub struct Node {
    pub ident: String,
    pub name: String,
    pub typ: String,
    pub lat: f64,
    pub lon: f64,
    pub via: String,
    pub freq: Option<f64>,
}
impl Node {
    pub fn pt(&self) -> Pt {
        geo::pt(self.lat, self.lon)
    }
    pub fn airport(a: &Airport, via: &str) -> Node {
        Node { ident: a.icao.clone(), name: a.name.clone(), typ: "APT".into(), lat: a.lat, lon: a.lon, via: via.into(), freq: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Route {
    pub source: String,
    pub source_name: String,
    pub source_url: Option<String>,
    pub cycle: String,
    pub nodes: Vec<Node>,
    pub notes: Vec<String>,
    pub sid: String,
    pub star: String,
    pub text: String,
}

// ---------- Flight Plan Database ----------
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Candidate {
    id: Value,
    #[serde(default)]
    distance: f64,
    #[serde(rename = "maxAltitude", default)]
    max_altitude: f64,
    #[serde(default)]
    waypoints: f64,
    #[serde(default)]
    popularity: f64,
    #[serde(default)]
    likes: f64,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedPlan {
    id: Value,
    #[serde(default)]
    cycle: String,
    nodes: Vec<Value>,
    #[serde(default)]
    user: String,
    #[serde(rename = "createdAt", default)]
    created_at: Value,
    #[serde(default)]
    tags: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CacheFile {
    fetched: f64,
    #[serde(default)]
    candidates: Vec<Candidate>,
    plan: Option<CachedPlan>,
}

fn cache_file(o: &str, d: &str) -> PathBuf {
    data::root().join("cache").join("routes").join(format!("{o}-{d}.json"))
}
fn now_ms() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64
}
fn read_cache(o: &str, d: &str) -> Option<CacheFile> {
    let c: CacheFile = serde_json::from_str(&std::fs::read_to_string(cache_file(o, d)).ok()?).ok()?;
    let ttl = if c.plan.is_some() { 60.0 * 86400e3 } else { 3.0 * 86400e3 }; // negative results expire sooner
    (now_ms() - c.fetched < ttl).then_some(c)
}
fn write_cache(o: &str, d: &str, candidates: &[Candidate], plan: Option<&CachedPlan>) {
    let f = cache_file(o, d);
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let c = CacheFile { fetched: now_ms(), candidates: candidates.to_vec(), plan: plan.cloned() };
    if let Ok(s) = serde_json::to_string(&c) {
        let _ = std::fs::write(f, s);
    }
}

async fn fpdb(path: &str) -> Result<Value, String> {
    let mut req = HTTP.get(format!("{FPDB}{path}")).header("Accept", "application/json").timeout(Duration::from_secs(12));
    if let Ok(key) = std::env::var("FPDB_API_KEY") {
        if !key.is_empty() {
            req = req.basic_auth(key, Some(""));
        }
    }
    let res = req.send().await.map_err(|e| short_err(&e))?;
    match res.status().as_u16() {
        429 => Err("Flight Plan Database rate limit reached".into()),
        s if !(200..300).contains(&s) => Err(format!("Flight Plan Database HTTP {s}")),
        _ => res.json().await.map_err(|e| short_err(&e)),
    }
}

/// Fetch the best real route between two airports
async fn real_route(orig: &Airport, dest: &Airport, ac: &Aircraft) -> Result<Option<Route>, String> {
    let cache = read_cache(&orig.icao, &dest.icao);
    let candidates: Vec<Candidate> = match &cache {
        Some(c) => c.candidates.clone(),
        None => {
            let list = fpdb(&format!("/search/plans?fromICAO={}&toICAO={}&limit=20&sort=popularity", orig.icao, dest.icao)).await?;
            let mut cands: Vec<Candidate> = serde_json::from_value(list).unwrap_or_default();
            for c in &mut cands {
                c.notes = c.notes.chars().take(300).collect();
            }
            if cands.is_empty() {
                write_cache(&orig.icao, &dest.icao, &[], None);
                return Ok(None);
            }
            cands
        }
    };
    if candidates.is_empty() {
        return Ok(None);
    }
    let gc = geo::distance(orig.pt(), dest.pt());
    let is_prop = !ac.is_jet();
    let low_airways_no = Regex::new(r"(?i)low airways: no").unwrap();
    let mut scored: Vec<(&Candidate, f64)> = candidates
        .iter()
        .filter(|p| p.distance <= gc * 1.4 + 40.0 && (p.waypoints > 2.0 || gc < 80.0))
        .map(|p| {
            let slack = if gc < 300.0 { 0.15 } else { 0.04 }; // SIDs/STARs legitimately add distance on short sectors
            let mut s = p.popularity.ln_1p() * 0.3 + p.likes.min(10.0) * 0.3 - (p.distance / gc - 1.0 - slack).max(0.0) * 15.0;
            s += p.waypoints.min(2.0 + gc / 40.0) * 0.5; // enough waypoints to be a real route
            if !p.tags.iter().any(|t| t == "generated") {
                s += 1.0; // human-filed
            }
            if is_prop {
                s -= (p.max_altitude - (ac.ceil * 100.0 + 4000.0)).max(0.0) / 4000.0;
            } else if low_airways_no.is_match(&p.notes) {
                s += 1.0;
            }
            (p, s)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let Some(&(best, _)) = scored.first() else { return Ok(None) };

    let plan = match cache.as_ref().and_then(|c| c.plan.clone()).filter(|p| p.id == best.id) {
        Some(p) => p,
        None => {
            let full = fpdb(&format!("/plan/{}", best.id)).await?;
            let plan = CachedPlan {
                id: full["id"].clone(),
                cycle: full["cycle"]["ident"].as_str().unwrap_or("").trim().to_string(),
                nodes: full["route"]["nodes"].as_array().cloned().unwrap_or_default(),
                user: full["user"]["username"].as_str().unwrap_or("").to_string(),
                created_at: full["createdAt"].clone(),
                tags: full["tags"].clone(),
            };
            write_cache(&orig.icao, &dest.icao, &candidates, Some(&plan));
            plan
        }
    };
    let nodes = normalize_nodes(&plan.nodes);
    let db = data::db();
    for n in &nodes {
        if matches!(n.typ.as_str(), "FIX" | "VOR" | "NDB") {
            db.add_fix(Fix { ident: n.ident.clone(), lat: n.lat, lon: n.lon, typ: n.typ.clone() }, true);
        }
    }
    db.save_fixes();
    let id = match &plan.id {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    Ok(Some(Route {
        source: "fpdb".into(),
        source_name: "Flight Plan Database (real filed route)".into(),
        source_url: Some(format!("https://flightplandatabase.com/plan/{id}")),
        cycle: plan.cycle,
        nodes,
        ..Default::default()
    }))
}

/// Clean up nodes coming from the route database: coordinate idents, NAT tracks, odd airway names
fn normalize_nodes(raw: &[Value]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for n in raw {
        let typ0 = n["type"].as_str().unwrap_or("");
        let (Some(lat), Some(lon)) = (n["lat"].as_f64(), n["lon"].as_f64()) else { continue };
        if typ0 == "APT" {
            continue;
        }
        let ident0 = n["ident"].as_str().unwrap_or("");
        let is_coord = typ0 == "LATLON" || NUMCOORD_RE.is_match(ident0) || ARINC_RE.is_match(ident0);
        if !is_coord && (JUNK_RE.is_match(ident0) || typ0 == "FIR") {
            continue; // pseudo/junk nodes (T_O_C, TOD, FIR boundaries...)
        }
        let (mut ident, mut typ) = (ident0.to_string(), typ0.to_string());
        if is_coord {
            ident = geo::icao_coord(lat, lon);
            typ = "LATLON".into();
        }
        let mut via = "DCT".to_string();
        if let Some(vi) = n["via"]["ident"].as_str().filter(|s| !s.is_empty()) {
            let vt = n["via"]["type"].as_str().unwrap_or("");
            if vt == "NAT" || vt == "PACOTS" {
                if TRACK_RE.is_match(vi) {
                    via = format!("NAT{vi}");
                }
            } else if AIRWAY_RE.is_match(vi) {
                via = vi.to_string();
            }
        }
        let p = geo::pt(lat, lon);
        if let Some(prev) = out.last_mut() {
            if geo::distance(prev.pt(), p) < 1.0 {
                if prev.via == "DCT" {
                    prev.via = via;
                }
                continue;
            }
        }
        out.push(Node { ident, name: n["name"].as_str().unwrap_or("").to_string(), typ, lat, lon, via, freq: None });
    }
    out
}

/// Resolve a user supplied route string
pub fn parse_route_string(s: &str, orig: &Airport, dest: &Airport) -> Route {
    let db = data::db();
    let mut notes = Vec::new();
    let upper = s.to_uppercase().replace(['+', ','], " ");
    let mut toks: Vec<String> = upper
        .split_whitespace()
        .map(|t| t.split('/').next().unwrap_or("").to_string())
        .filter(|t| !t.is_empty() && t != "DCT" && t != "SID" && t != "STAR")
        .collect();
    if toks.first() == Some(&orig.icao) {
        toks.remove(0);
    }
    if toks.last() == Some(&dest.icao) {
        toks.pop();
    }
    let mut nodes: Vec<Node> = Vec::new();
    let (mut via, mut prev, mut sid, mut star) = ("DCT".to_string(), orig.pt(), String::new(), String::new());
    let last = toks.len().saturating_sub(1);
    for (i, t) in toks.iter().enumerate() {
        if PROC_RE.is_match(t) && (i == 0 || i == last) {
            if i == 0 { sid = t.clone() } else { star = t.clone() }
            continue;
        }
        let r = db.resolve_ident(t, Some(prev));
        if AIRWAY_RE.is_match(t) && r.is_none() {
            via = t.clone();
            continue;
        }
        let Some(r) = r else {
            notes.push(format!("Waypoint {t} not found in open navdata — skipped"));
            continue;
        };
        if geo::distance(prev, r.pt()) > 2500.0 {
            notes.push(format!("Waypoint {t} resolved too far away — skipped"));
            continue;
        }
        nodes.push(Node { ident: t.clone(), name: r.name.clone(), typ: r.typ.clone(), lat: r.lat, lon: r.lon, via: via.clone(), freq: r.freq });
        prev = r.pt();
        via = "DCT".into();
    }
    if nodes.iter().any(|n| n.via != "DCT") {
        notes.push("Airway segments drawn as direct legs between entry and exit fixes (no open airway database).".into());
    }
    Route { source: "user".into(), source_name: "User route".into(), nodes, notes, sid, star, ..Default::default() }
}

// ---------- Built-in fallback generator ----------
pub fn generate_route(orig: &Airport, dest: &Airport, ac: &Aircraft) -> Route {
    let db = data::db();
    let (op, dp) = (orig.pt(), dest.pt());
    let total = geo::distance(op, dp);
    let mut nodes: Vec<Node> = Vec::new();
    let mut route = Route { source: "generated".into(), source_name: "Direct (short sector)".into(), ..Default::default() };
    if total < 50.0 {
        return route;
    }
    route.source_name = "Built-in router (navaids + coordinates)".into();
    let prop = !ac.is_jet();
    let leg_max = if prop { 160f64.min(60f64.max(total / 4.0)) } else { 280f64.min(80f64.max(total / 5.0)) };
    let leg_min = (leg_max * 0.4).min(50.0);
    let corridor = 25f64.max(120f64.min(total * 0.08));
    let end_buffer = 60f64.min(total * 0.2);
    let mut cur = op;
    let mut used: HashSet<usize> = HashSet::new();
    for _ in 0..400 {
        let remaining = geo::distance(cur, dp);
        if remaining < leg_max * 0.8 + end_buffer {
            break;
        }
        let mut best: Option<usize> = None;
        let mut best_score = f64::NEG_INFINITY;
        for (i, d) in db.vor_grid.within(cur, leg_max) {
            if d < leg_min || used.contains(&i) {
                continue;
            }
            let n = &db.navaids[i];
            let np = geo::pt(n.lat, n.lon);
            let to_dest = geo::distance(np, dp);
            let progress = remaining - to_dest;
            if progress < d * 0.75 || to_dest < end_buffer {
                continue;
            }
            if nodes.is_empty() && geo::distance(np, op) < 30f64.min(total * 0.15) {
                continue;
            }
            let (xt, _) = geo::cross_along(op, dp, np);
            if xt.abs() > corridor {
                continue;
            }
            let bonus = if n.typ == "VORTAC" || n.typ == "VOR-DME" { 5.0 } else { 0.0 };
            let score = progress - xt.abs() * 0.6 - (d - progress) * 2.0 + bonus;
            if score > best_score {
                best_score = score;
                best = Some(i);
            }
        }
        if let Some(i) = best {
            used.insert(i);
            let n = &db.navaids[i];
            let typ = if n.typ.starts_with("VOR") || n.typ == "TACAN" { "VOR".to_string() } else { n.typ.clone() };
            nodes.push(Node { ident: n.id.clone(), name: n.name.clone(), typ, lat: n.lat, lon: n.lon, via: "DCT".into(), freq: n.freq });
            cur = geo::pt(n.lat, n.lon);
            continue;
        }
        // Oceanic / remote: coordinate waypoint at the next 10° meridian (E-W) or 5° parallel (N-S)
        let brg = geo::bearing(cur, dp);
        let ew = brg.to_radians().sin().abs() > 0.55;
        let mut wp: Option<Pt> = None;
        let steps = (remaining - end_buffer).min(900.0);
        let mut prev_pt = cur;
        let mut s = 20.0;
        while s <= steps {
            let p = geo::intermediate(cur, dp, s / remaining);
            if s >= 150.0 {
                if ew && (p.lon / 10.0).floor() != (prev_pt.lon / 10.0).floor() && (p.lon - prev_pt.lon).abs() < 180.0 {
                    let mer = geo::jround(p.lon / 10.0) * 10.0;
                    let lat = geo::lat_at_lon(cur, dp, mer).unwrap_or(p.lat);
                    wp = Some(geo::pt(geo::jround(lat), mer));
                    break;
                }
                if !ew && (p.lat / 5.0).floor() != (prev_pt.lat / 5.0).floor() {
                    wp = Some(geo::pt(geo::jround(p.lat / 5.0) * 5.0, geo::jround(p.lon)));
                    break;
                }
            }
            prev_pt = p;
            s += 10.0;
        }
        let wp = match wp {
            Some(w) => w,
            None => {
                if remaining < 600.0 + end_buffer {
                    break;
                }
                let p = geo::intermediate(cur, dp, 500.0 / remaining);
                geo::pt(geo::jround(p.lat), geo::jround(p.lon))
            }
        };
        if geo::distance(wp, dp) < end_buffer || geo::distance(cur, wp) < 30.0 {
            break;
        }
        nodes.push(Node { ident: geo::icao_coord(wp.lat, wp.lon), name: String::new(), typ: "LATLON".into(), lat: wp.lat, lon: wp.lon, via: "DCT".into(), freq: None });
        cur = wp;
    }
    route.nodes = nodes;
    route
}

/// Collapse a node list into an ICAO-style route string: FIX AWY FIX DCT FIX ...
pub fn route_text(nodes: &[Node], sid: &str, star: &str) -> String {
    if nodes.is_empty() {
        return "DCT".into();
    }
    let mut t: Vec<&str> = Vec::new();
    if !sid.is_empty() {
        t.push(sid);
    }
    t.push(&nodes[0].ident);
    for i in 1..nodes.len() {
        let n = &nodes[i];
        if n.via != "DCT" && nodes.get(i + 1).is_some_and(|x| x.via == n.via) {
            continue; // inside the same airway / NAT track
        }
        t.push(if n.via.is_empty() { "DCT" } else { &n.via });
        t.push(&n.ident);
    }
    if !star.is_empty() {
        t.push(star);
    }
    t.join(" ")
}

pub async fn find_route(orig: &Airport, dest: &Airport, ac: &Aircraft, route: Option<&str>, source: Option<&str>) -> Route {
    let mut notes = Vec::new();
    let mut r: Option<Route> = None;
    if let Some(s) = route.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("AUTO")) {
        let pr = parse_route_string(s, orig, dest);
        notes.extend(pr.notes.iter().cloned());
        r = Some(pr);
    }
    if r.is_none() && source != Some("generated") {
        match real_route(orig, dest, ac).await {
            Ok(Some(x)) => r = Some(x),
            Ok(None) => notes.push("No real filed route found for this city pair; generated one from navaids.".into()),
            Err(e) => notes.push(format!("Real-route lookup unavailable ({e}); generated route from navaids.")),
        }
    }
    let mut r = r.unwrap_or_else(|| generate_route(orig, dest, ac));
    r.notes = notes;
    r.text = route_text(&r.nodes, &r.sid, &r.star);
    r
}
