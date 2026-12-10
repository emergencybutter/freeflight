//! Flight planning: vertical profile, navlog simulation with winds aloft, fuel policy,
//! weights, runway and alternate selection, ICAO ATC flight plan, and OFP assembly.
use crate::aircraft::{self, Aircraft};
use crate::data::{self, Airport};
use crate::geo::{self, iround, jround, Pt};
use crate::router::{self, Node};
use crate::weather::{self, WindsAloft, Wind};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;

const KG_TO_LB: f64 = 2.20462;
pub const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

/// A planning error caused by the request (HTTP 400).
#[derive(Debug)]
pub struct PlanError(pub String);
impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
fn err<T>(msg: impl Into<String>) -> Result<T, PlanError> {
    Err(PlanError(msg.into()))
}

/// Request parameters (keys lower-cased, values trimmed; empty values dropped).
#[derive(Clone, Debug, Default)]
pub struct Params(pub HashMap<String, String>);
impl Params {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.get(k).map(|s| s.trim()).filter(|s| !s.is_empty())
    }
    pub fn num(&self, k: &str) -> Option<f64> {
        self.get(k).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite())
    }
    /// A value that may be "auto" (or empty) meaning "let dispatch decide"
    fn manual(&self, k: &str) -> Option<&str> {
        self.get(k).filter(|s| !s.eq_ignore_ascii_case("auto"))
    }
    pub fn set(&mut self, k: &str, v: impl Into<String>) {
        self.0.insert(k.to_string(), v.into());
    }
}

fn rnd() -> f64 {
    rand::random::<f64>()
}
fn round_to(x: f64, decimals: i32) -> f64 {
    let m = 10f64.powi(decimals);
    jround(x * m) / m
}

// ---------------- helpers ----------------
/// Semicircular rule (RVSM). East (000-179): odd thousands; west (180-359): even thousands.
pub fn direction_fl(max_fl: f64, mag_course: f64, kind: char) -> i64 {
    let east = mag_course < 180.0;
    let mut levels: Vec<i64> = (30..=410).step_by(10).filter(|fl| ((fl / 10) % 2 == 1) == east).collect();
    levels.extend(if east { [450, 490] } else { [430, 470] });
    let ok = levels.iter().copied().filter(|&l| l as f64 <= max_fl).max();
    if kind == 'P' {
        return ok.unwrap_or(0).max(if east { 30 } else { 40 });
    }
    ok.unwrap_or(levels[0])
}

fn optimum_fl(ac: &Aircraft, weight: f64) -> f64 {
    let f = ((weight - ac.oew) / (ac.mtow - ac.oew)).clamp(0.0, 1.0);
    // fl_light at ~35% load ratio, fl_heavy at MTOW
    let k = ((f - 0.35) / 0.65).clamp(0.0, 1.0);
    ac.fl_light + (ac.fl_heavy - ac.fl_light) * k
}

/// Climb (minutes, distance nm)
fn climb_model(ac: &Aircraft, from_ft: f64, to_ft: f64) -> (f64, f64) {
    let p = ac.perf();
    let minutes = (to_ft - from_ft).max(0.0) / p.roc;
    let mid = (from_ft + to_ft) / 2.0;
    let cas = if mid < 10000.0 { p.clb_cas.min(250.0) } else { p.clb_cas };
    let mut tas = geo::cas_to_tas(cas, mid, geo::isa_temp(mid)).0;
    if !ac.is_jet() {
        tas = tas.min(ac.tas * 0.85);
    }
    (minutes, minutes / 60.0 * tas)
}
fn descent_dist(ac: &Aircraft, from_ft: f64, to_ft: f64) -> f64 {
    let ratio = match ac.kind { 'J' => 3.1, 'T' => 3.3, _ => 4.0 };
    (from_ft - to_ft).max(0.0) / 1000.0 * ratio + if ac.is_jet() { 12.0 } else { 6.0 }
}
pub fn max_feasible_fl(ac: &Aircraft, dist_nm: f64, elev_a: f64, elev_b: f64) -> f64 {
    let mut fl = (ac.ceil / 10.0).floor() * 10.0;
    while fl >= 30.0 {
        let ft = fl * 100.0;
        // short-sector cap for jets: ATC rarely gives high levels on short hops
        let capped = ac.is_jet() && fl > 120.0 + dist_nm * 0.75;
        // keep at least ~20% of the sector in cruise
        if !capped && climb_model(ac, elev_a, ft).1 + descent_dist(ac, ft, elev_b) <= dist_nm * 0.8 {
            return fl;
        }
        fl -= 10.0;
    }
    30f64.max(((elev_a.max(elev_b) + 2000.0) / 1000.0).ceil() * 10.0)
}

#[derive(Clone, Debug)]
pub struct RwyPick {
    pub id: String,
    pub hdg: f64,
    pub len: f64,
    pub elev: f64,
    pub head: i64,
    pub cross: i64,
}

fn leading_int(s: &str) -> Option<i64> {
    let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    d.parse().ok()
}

fn pick_runway(apt: &Airport, wind: Option<&Wind>, ac: &Aircraft, requested: Option<&str>) -> Option<RwyPick> {
    let db = data::db();
    struct End { id: String, hdg: f64, len: f64, hard: bool, elev: f64 }
    let mut ends = Vec::new();
    for r in &apt.rwy {
        for e in &r.ends {
            let hdg = match e.hdg {
                Some(h) => h,
                None => match leading_int(&e.id) {
                    Some(n) => geo::norm360(n as f64 * 10.0 + db.mag_var(apt.pt())),
                    None => continue,
                },
            };
            ends.push(End { id: e.id.clone(), hdg, len: r.len, hard: r.hard == 1, elev: e.elev.unwrap_or(apt.elev) });
        }
    }
    if ends.is_empty() {
        return None;
    }
    let comp = |e: &End| -> (i64, i64) {
        match wind {
            Some(Wind { dir: Some(d), spd, .. }) if *spd > 0.0 => {
                let (h, c) = geo::wind_components(e.hdg, *d, *spd);
                (iround(h), iround(c.abs()))
            }
            _ => (0, 0),
        }
    };
    let out = |e: &End| {
        let (head, cross) = comp(e);
        RwyPick { id: e.id.clone(), hdg: e.hdg, len: e.len, elev: e.elev, head, cross }
    };
    if let Some(req) = requested {
        if let Some(m) = ends.iter().find(|e| e.id.eq_ignore_ascii_case(req)) {
            return Some(out(m));
        }
    }
    let mut pool: Vec<&End> = ends.iter().filter(|e| e.len >= ac.min_rwy && (e.hard || ac.kind == 'P' || ac.icao == "C208")).collect();
    if pool.is_empty() {
        pool = ends.iter().collect();
    }
    let calm = match wind {
        Some(Wind { dir: Some(_), spd, .. }) => *spd < 5.0,
        _ => true,
    };
    pool.sort_by(|a, b| {
        if calm {
            b.len.total_cmp(&a.len)
        } else {
            comp(b).0.cmp(&comp(a).0).then(b.len.total_cmp(&a.len))
        }
    });
    Some(out(pool[0]))
}

pub struct AltCand {
    pub apt: &'static Airport,
    pub dist: f64,
    score: f64,
}

pub fn choose_alternates(dest: &Airport, ac: &Aircraft, exclude: &[&str]) -> Vec<AltCand> {
    let db = data::db();
    let mut res: Vec<AltCand> = Vec::new();
    let big = ac.is_jet() && ac.wake != "L";
    for radius in [200.0, 350.0, 600.0] {
        for (i, d) in db.apt_grid.within(dest.pt(), radius) {
            let a = &db.airports[i];
            if a.icao == dest.icao || exclude.contains(&a.icao.as_str()) || d < 25.0 || res.iter().any(|r| r.apt.icao == a.icao) {
                continue;
            }
            if a.lng < ac.min_rwy * 0.85 {
                continue;
            }
            if big && (a.t == "S" || !a.rwy.iter().any(|r| r.hard == 1 && r.len >= ac.min_rwy * 0.85)) {
                continue;
            }
            let mut s = -(d - 90.0).abs() / 15.0 + if a.sched == 1 { 4.0 } else { 0.0 } + match a.t.as_str() { "L" => 3.0, "M" => 1.0, _ => 0.0 };
            if d > 250.0 {
                s -= (d - 250.0) / 30.0;
            }
            res.push(AltCand { apt: a, dist: d, score: s });
        }
        if res.len() >= 3 {
            break;
        }
    }
    res.sort_by(|a, b| b.score.total_cmp(&a.score));
    res.truncate(4);
    res
}

/// Departure (off-block) time in epoch seconds.
/// Supports dep_time=ISO (UTC if no offset), or date=21NOV26 + deph/depm (SimBrief style).
fn parse_departure(p: &Params) -> i64 {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
    let now = Utc::now().timestamp();
    if let Some(s) = p.get("dep_time") {
        if let Ok(t) = DateTime::parse_from_rfc3339(s) {
            return t.timestamp();
        }
        for f in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
            if let Ok(t) = NaiveDateTime::parse_from_str(s.trim_end_matches('Z'), f) {
                return t.and_utc().timestamp();
            }
        }
    }
    let today = Utc::now().date_naive();
    let mut date = today;
    if let Some(d) = p.get("date") {
        let re = Regex::new(r"^(\d{1,2})([A-Z]{3})(\d{2,4})$").unwrap();
        if let Some(m) = re.captures(&d.to_uppercase()) {
            if let Some(mo) = MONTHS.iter().position(|x| *x == &m[2]) {
                let y: i32 = m[3].parse().unwrap_or(0);
                let y = if m[3].len() == 2 { 2000 + y } else { y };
                if let Some(nd) = NaiveDate::from_ymd_opt(y, mo as u32 + 1, m[1].parse().unwrap_or(1)) {
                    date = nd;
                }
            }
        }
    }
    if let Some(h) = p.num("deph") {
        let midnight = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let mut t = midnight + (h * 3600.0) as i64 + (p.num("depm").unwrap_or(0.0) * 60.0) as i64;
        if p.get("date").is_none() && t < now - 3600 {
            t += 86400; // next occurrence
        }
        return t;
    }
    ((now + 45 * 60) as f64 / 300.0).ceil() as i64 * 300 // now + 45 min, rounded to 5 min
}

fn selcal() -> String {
    let mut letters: Vec<char> = "ABCDEFGHJKLMPQRS".chars().collect();
    let mut pick = || letters.remove((rnd() * letters.len() as f64) as usize);
    let mut pair = || {
        let mut p = [pick(), pick()];
        p.sort();
        p.iter().collect::<String>()
    };
    let a = pair();
    let b = pair();
    format!("{a}-{b}")
}

pub fn utc(sec: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(sec, 0).unwrap_or_default()
}
fn fmt_date_icao(sec: i64) -> String {
    use chrono::Datelike;
    let d = utc(sec);
    format!("{:02}{}{:02}", d.day(), MONTHS[d.month0() as usize], d.year() % 100)
}

// ---------------- winds along the route ----------------
pub struct WindSampler {
    w: WindsAloft,
    map: Vec<usize>,
}
impl WindSampler {
    fn sample(&self, i: usize, ft: f64, t: f64) -> weather::Wx {
        self.w.sample(self.map[i.min(self.map.len() - 1)], ft, t)
    }
}

/// Sample at most ~60 points spread along the route; map every point to its nearest sample.
async fn wind_sampler(pts: &[Node], dep: f64, est: f64) -> WindSampler {
    let n = pts.len();
    let stride = (n as f64 / 60.0).ceil().max(1.0) as usize;
    let mut s_idx: Vec<usize> = (0..n).step_by(stride).collect();
    if s_idx.last() != Some(&(n - 1)) {
        s_idx.push(n - 1);
    }
    let sample_pts: Vec<Pt> = s_idx.iter().map(|&i| pts[i].pt()).collect();
    let w = weather::winds_aloft(&sample_pts, dep, dep + est).await;
    let map = (0..n).map(|i| ((i as f64 / stride as f64).round() as usize).min(s_idx.len() - 1)).collect();
    WindSampler { w, map }
}

// ---------------- profile / navlog simulation ----------------
#[derive(Clone, Debug)]
struct SimFix {
    node: Node,
    d: f64,
    wind_src: usize,
}

#[derive(Clone, Debug, Default)]
struct Leg {
    node: Option<Node>,
    d: f64,
    stage: &'static str,
    alt: f64,
    leg_dist: f64,
    course: f64,
    heading: f64,
    tas: f64,
    gs: f64,
    cas: f64,
    mach: Option<f64>,
    wind_dir: f64,
    wind_spd: f64,
    wind_comp: f64,
    oat: f64,
    isa_dev: f64,
    ff: f64,
    leg_time: f64,
    leg_fuel: f64,
    cum_time: f64,
    cum_fuel: f64,
    step_to: Option<i64>,
}
impl Leg {
    fn node(&self) -> &Node {
        self.node.as_ref().unwrap()
    }
}

struct Step {
    at: String,
    fl: i64,
}

struct Sim {
    legs: Vec<Leg>,
    total: f64,
    burn: f64,
    time: f64,
    steps: Vec<Step>,
    init_fl: i64,
    final_fl: i64,
}

struct SimInput<'a> {
    ac: &'a Aircraft,
    pts: &'a [Node],
    init_fl: i64,
    elev_a: f64,
    elev_b: f64,
    tow: f64,
    dep: f64,
    winds: &'a WindSampler,
    mach: f64,
    step_climbs: bool,
}

fn simulate(inp: &SimInput) -> Sim {
    let SimInput { ac, pts, init_fl, elev_a, elev_b, tow, dep, winds, mach, step_climbs } = *inp;
    let p = ac.perf();
    let mut cum = vec![0.0];
    for i in 1..pts.len() {
        cum.push(cum[i - 1] + geo::distance(pts[i - 1].pt(), pts[i].pt()));
    }
    let total = *cum.last().unwrap();
    let cruise_ft = init_fl as f64 * 100.0;
    let d_toc = climb_model(ac, elev_a, cruise_ft).1.min(total * 0.5);
    let d_tod = d_toc.max(total - descent_dist(ac, cruise_ft, elev_b));

    // Insert TOC/TOD pseudo waypoints
    let insert_at = |dist: f64, ident: &str| -> Option<(usize, SimFix)> {
        for i in 1..pts.len() {
            if cum[i] >= dist {
                let seg = cum[i] - cum[i - 1];
                let f = if seg > 0.0 { (dist - cum[i - 1]) / seg } else { 0.0 };
                let pos = geo::intermediate(pts[i - 1].pt(), pts[i].pt(), f);
                let name = if ident == "TOC" { "TOP OF CLIMB" } else { "TOP OF DESCENT" };
                let via = if pts[i].via.is_empty() { "DCT".to_string() } else { pts[i].via.clone() };
                let node = Node { ident: ident.into(), name: name.into(), typ: "PSEUDO".into(), lat: pos.lat, lon: pos.lon, via, freq: None };
                return Some((i, SimFix { node, d: dist, wind_src: i }));
            }
        }
        None
    };
    let mut pseudo = Vec::new();
    if total > 20.0 {
        pseudo.extend(insert_at(d_toc, "TOC"));
        pseudo.extend(insert_at(d_tod, "TOD"));
    }
    let mut fixes: Vec<SimFix> = Vec::new();
    for i in 0..pts.len() {
        for (idx, f) in &pseudo {
            if *idx == i {
                fixes.push(f.clone());
            }
        }
        fixes.push(SimFix { node: pts[i].clone(), d: cum[i], wind_src: i });
    }
    fixes.sort_by(|a, b| a.d.total_cmp(&b.d));

    let (mut w, mut t, mut burn, mut cur_ft, mut last_level_d) = (tow, dep, 0.0, cruise_ft, d_toc);
    let mut steps = Vec::new();
    let mut legs: Vec<Leg> = Vec::new();
    let n = fixes.len();
    for i in 0..n {
        let fx = &fixes[i];
        if i == 0 {
            legs.push(Leg { node: Some(fx.node.clone()), d: fx.d, stage: "CLB", alt: elev_a, ..Default::default() });
            continue;
        }
        let prev = &fixes[i - 1];
        let dist = fx.d - prev.d;
        let mid_d = (prev.d + fx.d) / 2.0;
        let stage = if mid_d < d_toc { "CLB" } else if mid_d > d_tod { "DSC" } else { "CRZ" };
        // Step climb decision at the start of a cruise leg (hysteresis: optimum must be
        // 1000 ft above the next level, and >= 250 nm since the last level change)
        if step_climbs && stage == "CRZ" && ac.is_jet() && d_tod - prev.d > 500.0 && prev.d - last_level_d >= 250.0 {
            let opt = optimum_fl(ac, w);
            let cand = cur_ft + 2000.0;
            if cand / 100.0 + 10.0 <= opt && cand / 100.0 <= ac.ceil.min(430.0) {
                cur_ft = cand;
                last_level_d = prev.d;
                let fl = (cand / 100.0) as i64;
                steps.push(Step { at: prev.node.ident.clone(), fl });
                legs.last_mut().unwrap().step_to = Some(fl);
            }
        }
        let alt_at = |d: f64, cur_ft: f64| -> f64 {
            if d <= d_toc {
                elev_a + (cruise_ft - elev_a) * if d_toc > 0.0 { d / d_toc } else { 1.0 }
            } else if d >= d_tod {
                elev_b + (cur_ft - elev_b) * ((total - d) / (total - d_tod).max(1.0)).max(0.0)
            } else {
                cur_ft
            }
        };
        let alt_start = legs.last().unwrap().alt;
        let alt_end = match fx.node.ident.as_str() {
            _ if fx.node.typ == "PSEUDO" && fx.node.ident == "TOC" => cruise_ft,
            _ if fx.node.typ == "PSEUDO" && fx.node.ident == "TOD" => cur_ft,
            _ if i == n - 1 => elev_b,
            _ => alt_at(fx.d, cur_ft),
        };
        let alt_mid = (alt_start + alt_end) / 2.0;
        let course = geo::bearing(prev.node.pt(), fx.node.pt());
        let wx = winds.sample(fx.wind_src, alt_mid.max(1500.0), t);
        let (tas, mach_now, cas);
        if stage == "CRZ" {
            tas = if ac.is_jet() { geo::mach_to_tas(mach, wx.temp) } else { ac.tas };
            cas = geo::tas_to_cas(tas, alt_mid, wx.temp);
            mach_now = if ac.is_jet() { Some(mach) } else { None };
        } else {
            let base = if stage == "CLB" { p.clb_cas } else { p.des_cas };
            cas = if alt_mid < 10000.0 { base.min(250.0) } else { base };
            let (mut t2, m2) = geo::cas_to_tas(cas, alt_mid, wx.temp);
            if ac.is_jet() && m2 > mach {
                t2 = geo::mach_to_tas(mach, wx.temp);
            }
            if !ac.is_jet() {
                t2 = t2.min(ac.tas * if stage == "CLB" { 0.85 } else { 1.05 });
            }
            tas = t2;
            mach_now = Some(tas / geo::speed_of_sound(wx.temp));
        }
        let tri = geo::wind_triangle(course, tas, wx.dir, wx.spd);
        let gs = tri.gs.max(40.0);
        let sec = dist / gs * 3600.0;
        let wf = w / ac.w_ref();
        let mut ff = ac.ff * wf;
        if stage == "CRZ" && ac.is_jet() {
            ff *= (mach / ac.mach).powf(2.5);
        }
        if stage == "CLB" {
            ff = ac.ff * p.clb_ff * wf.sqrt();
        }
        if stage == "DSC" {
            ff = ac.ff * p.des_ff;
        }
        let isa_dev = wx.temp - geo::isa_temp(alt_mid);
        ff *= 1.0 + (isa_dev * 0.002).clamp(-0.03, 0.05);
        let fuel = ff * sec / 3600.0;
        w -= fuel;
        burn += fuel;
        t += sec;
        legs.push(Leg {
            node: Some(fx.node.clone()), d: fx.d, stage, alt: jround(alt_end), leg_dist: dist, course, heading: tri.hdg, tas, gs, cas,
            mach: mach_now, wind_dir: wx.dir, wind_spd: wx.spd, wind_comp: tri.comp, oat: wx.temp, isa_dev, ff,
            leg_time: sec, leg_fuel: fuel, cum_time: t - dep, cum_fuel: burn, step_to: None,
        });
    }
    Sim { legs, total, burn, time: t - dep, steps, init_fl, final_fl: (cur_ft / 100.0) as i64 }
}

/// Worst distance (nm) from a suitable airport anywhere along the route (ETOPS check)
fn max_dist_from_airports(pts: &[Node], ac: &Aircraft) -> f64 {
    let db = data::db();
    let min_len = 6500f64.max(ac.min_rwy * 0.8);
    let suitable = |i: &usize| {
        let a = &db.airports[*i];
        a.lng >= min_len && a.t != "S"
    };
    let mut worst: f64 = 0.0;
    for i in 1..pts.len() {
        let (a, b) = (pts[i - 1].pt(), pts[i].pt());
        let seg = geo::distance(a, b);
        let mut s = 0.0;
        while s < seg {
            let p = geo::intermediate(a, b, s / seg);
            let near = db.apt_grid.within(p, 420.0).into_iter().find(|(i, _)| suitable(i))
                .or_else(|| db.apt_grid.within(p, 1500.0).into_iter().find(|(i, _)| suitable(i)));
            worst = worst.max(near.map_or(1500.0, |x| x.1));
            s += 60.0;
        }
    }
    worst
}

struct Fuel {
    taxi: f64,
    contingency: f64,
    alternate: f64,
    reserve: f64,
    extra: f64,
    min_to: f64,
    plan_to: f64,
    ramp: f64,
    hold_ff: f64,
}

fn opt_str(s: &Option<String>) -> Value {
    s.as_ref().map_or(Value::Null, |x| Value::String(x.clone()))
}
fn opt_i(v: Option<f64>) -> Value {
    v.map_or(Value::Null, |x| json!(iround(x)))
}

// ---------------- main entry ----------------
pub async fn plan(p: &Params, fun: Option<Value>) -> Result<Value, PlanError> {
    let db = data::db();
    let orig = db.airport(p.get("orig").unwrap_or("")).ok_or_else(|| PlanError(format!("Unknown departure airport \"{}\"", p.get("orig").unwrap_or(""))))?;
    let dest = db.airport(p.get("dest").unwrap_or("")).ok_or_else(|| PlanError(format!("Unknown arrival airport \"{}\"", p.get("dest").unwrap_or(""))))?;
    if orig.icao == dest.icao {
        return err("Departure and arrival must differ");
    }
    let type_code = p.get("type").unwrap_or("A20N");
    let ac = aircraft::get(type_code).ok_or_else(|| PlanError(format!("Unknown aircraft type \"{type_code}\". See /api/aircraft for the list.")))?;

    let mut warnings: Vec<String> = Vec::new();
    let mut remarks: Vec<String> = Vec::new();
    let gc_dist = geo::distance(orig.pt(), dest.pt());
    if gc_dist > ac.range * 1.05 {
        return err(format!("{}-{} is {} nm, beyond the {} range of ~{} nm", orig.icao, dest.icao, iround(gc_dist), ac.icao, ac.range));
    }

    let dep_sec = parse_departure(p);
    let lbs = p.get("units").is_some_and(|u| u.eq_ignore_ascii_case("LBS"));
    let units = if lbs { "LBS" } else { "KGS" };
    let in_kg = if lbs { 1.0 / KG_TO_LB } else { 1.0 };
    let ci = p.num("civalue").map(|v| v.clamp(0.0, 999.0)).unwrap_or(if ac.is_jet() { 30.0 } else { 0.0 });
    let mach = if ac.is_jet() { (ac.mach + (ci - 30.0) * 0.0004).clamp(ac.mach - 0.02, ac.mach + 0.02) } else { 0.0 };

    // ---- Alternates & weather (METAR/TAF runs in parallel with the route lookup) ----
    let alts = choose_alternates(dest, ac, &[&orig.icao]);
    let mut altn: Option<&Airport> = None;
    if let Some(a) = p.manual("altn") {
        altn = db.airport(a);
        if altn.is_none() {
            warnings.push(format!("Alternate {a} not found — selected automatically."));
        }
    }
    if altn.is_none() {
        altn = alts.first().map(|a| a.apt);
    }
    let mut wx_ids = vec![orig.icao.clone(), dest.icao.clone()];
    wx_ids.extend(altn.map(|a| a.icao.clone()));
    wx_ids.extend(alts.iter().skip(1).take(2).map(|a| a.apt.icao.clone()));
    let (wx_all, route) = tokio::join!(
        weather::metar_taf(&wx_ids),
        router::find_route(orig, dest, ac, p.get("route"), p.get("routesource")),
    );
    warnings.extend(route.notes.iter().cloned());

    let mut pts: Vec<Node> = vec![Node::airport(orig, "")];
    pts.extend(route.nodes.iter().cloned());
    pts.push(Node::airport(dest, "DCT"));
    let route_dist: f64 = pts.windows(2).map(|w| geo::distance(w[0].pt(), w[1].pt())).sum();
    if route_dist > gc_dist * 1.6 + 50.0 {
        warnings.push(format!("Route distance ({} nm) is much longer than great circle ({} nm).", iround(route_dist), iround(gc_dist)));
    }

    let none = weather::Report::default();
    let wx_o = wx_all.get(&orig.icao).unwrap_or(&none);
    let wx_d = wx_all.get(&dest.icao).unwrap_or(&none);
    let wx_a = altn.and_then(|a| wx_all.get(&a.icao));
    let rwy_o = pick_runway(orig, wx_o.wind.as_ref(), ac, p.get("origrwy"));
    let rwy_d = pick_runway(dest, wx_d.wind.as_ref(), ac, p.get("destrwy"));
    let rwy_a = altn.and_then(|a| pick_runway(a, wx_a.and_then(|w| w.wind.as_ref()), ac, None));
    if let Some(r) = &rwy_o {
        if r.len < ac.min_rwy {
            warnings.push(format!("Departure runway {} ({} ft) is shorter than the typical {} MTOW requirement ({} ft) — check takeoff performance.", r.id, r.len, ac.icao, ac.min_rwy));
        }
        if r.head < -8 {
            remarks.push(format!("Departure tailwind {} kt on runway {}.", -r.head, r.id));
        }
    }
    if let Some(r) = &rwy_d {
        if r.len < ac.min_rwy * 0.8 {
            warnings.push(format!("Arrival runway {} ({} ft) is short for the {}.", r.id, r.len, ac.icao));
        }
        if r.cross >= 20 {
            remarks.push(format!("Destination crosswind {} kt on runway {}.", r.cross, r.id));
        }
    }
    for (lbl, w) in [("Departure", wx_o), ("Destination", wx_d)] {
        if w.flt_cat == "IFR" || w.flt_cat == "LIFR" {
            remarks.push(format!("{lbl} currently {} conditions.", w.flt_cat));
        }
        if let Some(wd) = &w.wind {
            if wd.gust >= 25.0 {
                remarks.push(format!("{lbl} wind gusting {} kt.", wd.gust));
            }
        }
    }
    if let Some(e) = &wx_o.error {
        warnings.push(format!("Weather reports unavailable: {e}"));
    }

    // ---- Payload ----
    let load_factor = 0.72 + rnd() * 0.24;
    let mut pax = match p.manual("pax").and_then(|v| v.parse::<f64>().ok()) {
        Some(v) => jround(v).clamp(0.0, ac.pax),
        None => jround(ac.pax * load_factor),
    };
    let mut cargo = match p.manual("cargo").and_then(|v| v.parse::<f64>().ok()) {
        Some(v) => (v * in_kg).max(0.0),
        None => jround(ac.cargo * (0.2 + rnd() * 0.5)),
    };
    if let Some(t) = p.num("cargo_tonnes") {
        cargo = t * 1000.0;
    }

    let elev_a = rwy_o.as_ref().map_or(orig.elev, |r| r.elev);
    let elev_b = rwy_d.as_ref().map_or(dest.elev, |r| r.elev);
    let mag_course = geo::norm360(geo::bearing(orig.pt(), dest.pt()) - db.mag_var(orig.pt()));
    let user_fl: Option<i64> = p.manual("fl").and_then(|s| {
        let v: f64 = s.trim_start_matches(['F', 'L', 'f', 'l']).parse().ok()?;
        let fl = iround(v / if v > 1000.0 { 100.0 } else { 1.0 });
        (fl > 0).then_some(fl)
    });
    let step_climbs = !matches!(p.get("stepclimbs"), Some("0") | Some("false"));
    let cont_pct = p.num("contpct").map(|v| (if v > 1.0 { v / 100.0 } else { v }).clamp(0.0, 0.2)).unwrap_or(0.05);
    let resv_min = p.num("resvrule").unwrap_or(if ac.kind == 'P' { 45.0 } else { 30.0 });
    let extra_in = p.num("addedfuel").map_or(0.0, |v| v * in_kg);
    let taxi_out_min = p.num("taxiout").filter(|v| *v != 0.0).unwrap_or(if ac.is_jet() { if orig.t == "L" { 15.0 } else { 10.0 } } else { 6.0 });
    let taxi_in_min = p.num("taxiin").filter(|v| *v != 0.0).unwrap_or(if ac.is_jet() { if dest.t == "L" { 8.0 } else { 5.0 } } else { 4.0 });
    let off_sec = dep_sec as f64 + taxi_out_min * 60.0;

    // Initial estimates for the wind sampling window
    let cruise_tas_guess = if ac.is_jet() { ac.mach * 575.0 } else { ac.tas };
    let est_sec = route_dist / cruise_tas_guess * 3600.0 + 1800.0;

    // Alternate leg (dest -> altn)
    let altn_route = altn.map(|a| {
        let mut r = router::generate_route(dest, a, ac);
        r.text = router::route_text(&r.nodes, "", "");
        r
    });
    let alt_pts: Option<Vec<Node>> = altn.zip(altn_route.as_ref()).map(|(a, r)| {
        let mut v = vec![Node::airport(dest, "")];
        v.extend(r.nodes.iter().cloned());
        v.push(Node::airport(a, "DCT"));
        v
    });
    let (winds, alt_winds) = match &alt_pts {
        Some(ap) => {
            let (w, aw) = tokio::join!(wind_sampler(&pts, off_sec, est_sec), wind_sampler(ap, dep_sec as f64 + est_sec, 3600.0));
            (w, Some(aw))
        }
        None => (wind_sampler(&pts, off_sec, est_sec).await, None),
    };
    if !winds.w.live {
        warnings.push(format!("Winds aloft unavailable{}; planned with ISA, zero wind.", winds.w.error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()));
    }

    let max_fl = max_feasible_fl(ac, route_dist, elev_a, elev_b);
    let elev_altn = altn.map(|a| rwy_a.as_ref().map_or(a.elev, |r| r.elev)).unwrap_or(0.0);
    let pax_unit = ac.pax_wt() + ac.bag_wt();
    let mut limited_by = "";
    let (mut payload, mut zfw, mut tow) = (0.0, 0.0, 0.0);
    let mut init_fl = 0;
    let mut alt_sim: Option<(Sim, i64)> = None;
    let mut fuel: Option<Fuel> = None;
    let stepping = step_climbs && user_fl.is_none();

    // Iterate: trip fuel depends on weight, weight depends on fuel.
    let mut tow_guess = ac.oew + pax * pax_unit + cargo + ac.ff * (est_sec / 3600.0) * 1.4;
    for _ in 0..5 {
        payload = pax * pax_unit + cargo;
        zfw = ac.oew + payload;
        let opt_fl = optimum_fl(ac, tow_guess.min(ac.mtow));
        init_fl = match user_fl {
            Some(u) => u.min(ac.ceil as i64),
            None => direction_fl(opt_fl.min(max_fl).min(ac.ceil), mag_course, ac.kind),
        };
        let s = simulate(&SimInput { ac, pts: &pts, init_fl, elev_a, elev_b, tow: tow_guess, dep: off_sec, winds: &winds, mach, step_climbs: stepping });
        let trip = s.burn;
        let ldw_est = tow_guess - trip;
        alt_sim = None;
        if let (Some(a), Some(ap), Some(aw)) = (altn, &alt_pts, &alt_winds) {
            let alt_dist: f64 = ap.windows(2).map(|w| geo::distance(w[0].pt(), w[1].pt())).sum();
            let cap = if ac.is_jet() { 250.0 } else { ac.fl_light };
            let alt_fl = direction_fl(max_feasible_fl(ac, alt_dist, elev_b, elev_altn).min(cap), geo::norm360(geo::bearing(dest.pt(), a.pt()) - db.mag_var(dest.pt())), ac.kind);
            let mut as_ = simulate(&SimInput { ac, pts: ap, init_fl: alt_fl, elev_a: elev_b, elev_b: elev_altn, tow: ldw_est, dep: dep_sec as f64 + s.time, winds: aw, mach, step_climbs: false });
            as_.burn += ac.ff * 0.08; // missed approach allowance
            alt_sim = Some((as_, alt_fl));
        }
        let altn_fuel = alt_sim.as_ref().map_or(0.0, |a| a.0.burn);
        let hold_ff = ac.ff * ac.perf().hold_ff * ((ldw_est - altn_fuel) / ac.w_ref());
        let reserve = hold_ff * resv_min / 60.0;
        let contingency = (trip * cont_pct).max(hold_ff * 5.0 / 60.0);
        let taxi = ac.taxi_ff() * taxi_out_min;
        let min_to = trip + contingency + altn_fuel + reserve;
        let mut extra = extra_in;
        // Capacity check: if fuel exceeds tanks, trim extra fuel first.
        if min_to + extra + taxi > ac.fuel {
            extra = (ac.fuel - min_to - taxi).max(0.0);
        }
        let f = Fuel { taxi, contingency, alternate: altn_fuel, reserve, extra, min_to, plan_to: min_to + extra, ramp: min_to + extra + taxi, hold_ff };
        if f.ramp > ac.fuel * 1.0001 {
            return err(format!("Required fuel ({} kg) exceeds {} tank capacity ({} kg) on this route. Choose a longer-range aircraft.", iround(f.ramp), ac.icao, ac.fuel));
        }
        // Structural limits: trim cargo, then passengers
        let tow_limit = ac.mtow.min(ac.mlw + trip).min(ac.mzfw + f.plan_to);
        let mut excess = zfw + f.plan_to - tow_limit;
        if excess > 1.0 {
            limited_by = if ac.mtow <= ac.mlw + trip && ac.mtow <= ac.mzfw + f.plan_to {
                "MTOW"
            } else if ac.mlw + trip < ac.mzfw + f.plan_to {
                "MLW"
            } else {
                "MZFW"
            };
            let cut = cargo.min(excess);
            cargo -= cut;
            excess -= cut;
            if excess > 0.0 {
                pax = (pax - (excess / pax_unit).ceil()).max(0.0);
            }
            payload = pax * pax_unit + cargo;
            zfw = ac.oew + payload;
            if zfw + f.plan_to > tow_limit + 1.0 && pax == 0.0 && cargo == 0.0 {
                return err(format!("{} cannot carry enough fuel for this sector within its weight limits.", ac.icao));
            }
        }
        tow = zfw + f.plan_to;
        fuel = Some(f);
        let done = (tow - tow_guess).abs() < 20.0;
        tow_guess = tow;
        if done {
            break;
        }
    }
    let fuel = fuel.expect("fuel computed");
    if !limited_by.is_empty() {
        warnings.push(format!("Payload reduced to respect {limited_by}."));
    }
    // Final simulation with the settled weight
    let sim = simulate(&SimInput { ac, pts: &pts, init_fl, elev_a, elev_b, tow, dep: off_sec, winds: &winds, mach, step_climbs: stepping });

    // ---- ETOPS check (twins over remote areas) ----
    let remote_nm = max_dist_from_airports(&pts, ac);
    let is_etops = ac.is_jet() && !["B748", "A388"].contains(&ac.icao) && remote_nm > 400.0;
    if is_etops {
        remarks.push(format!("ETOPS sector: route reaches {} nm from the nearest suitable airport.", iround(remote_nm)));
    }

    // ---- Units ----
    let u = if lbs { KG_TO_LB } else { 1.0 };
    let wt = |v: f64| json!(iround(v * u));

    // ---- Navlog ----
    let min_remaining_final = fuel.contingency + fuel.alternate + fuel.reserve;
    let navlog: Vec<Value> = sim
        .legs
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let n = l.node();
            let mv = db.mag_var(n.pt());
            let first = i == 0;
            let some = |v: f64| if first { Value::Null } else { json!(iround(v)) };
            let freq = n.freq.map_or(String::new(), |f| if f >= 1000.0 { format!("{:.2}", f / 1000.0) } else { format!("{f}") });
            json!({
                "ident": n.ident, "name": n.name, "type": n.typ, "icao_region": "", "frequency": freq,
                "pos_lat": round_to(n.lat, 6), "pos_long": round_to(n.lon, 6), "stage": l.stage,
                "via_airway": if first { "SID".to_string() } else if n.via.is_empty() { "DCT".to_string() } else { n.via.clone() },
                "is_sid_star": 0, "distance": iround(l.leg_dist), "distance_total": iround(l.d), "distance_remaining": iround(sim.total - l.d),
                "track_true": some(l.course), "track_mag": some(geo::norm360(l.course - mv)),
                "heading_true": some(l.heading), "heading_mag": some(geo::norm360(l.heading - mv)),
                "altitude_feet": iround(l.alt), "ind_airspeed": some(l.cas), "true_airspeed": some(l.tas),
                "mach": l.mach.filter(|m| *m != 0.0).map(|m| round_to(m, 3)), "groundspeed": some(l.gs),
                "wind_dir": some(l.wind_dir), "wind_spd": some(l.wind_spd), "wind_component": some(l.wind_comp),
                "oat": some(l.oat), "oat_isa_dev": some(l.isa_dev),
                "time_leg": iround(l.leg_time), "time_total": iround(l.cum_time),
                "fuel_flow": if first { Value::Null } else { wt(l.ff) }, "fuel_leg": wt(l.leg_fuel), "fuel_totalused": wt(l.cum_fuel),
                "fuel_plan_onboard": wt(fuel.plan_to - l.cum_fuel),
                "fuel_min_onboard": wt(min_remaining_final + (sim.burn - l.cum_fuel)),
                "step_climb_to": l.step_to, "mag_var": round_to(mv, 1),
            })
        })
        .collect();

    // ---- Times ----
    let out = dep_sec;
    let on = off_sec + sim.time;
    let inn = on + taxi_in_min * 60.0;
    let cruise_legs: Vec<&Leg> = sim.legs.iter().filter(|l| l.stage == "CRZ").collect();
    let crz_dist: f64 = cruise_legs.iter().map(|l| l.leg_dist).sum();
    let avg_wind_comp = if cruise_legs.is_empty() { 0.0 } else { cruise_legs.iter().map(|l| l.wind_comp * l.leg_dist).sum::<f64>() / crz_dist.max(1.0) };
    let (avg_wind_dir, avg_wind_spd) = if cruise_legs.is_empty() {
        (0, 0)
    } else {
        let (mut uu, mut vv) = (0.0, 0.0);
        for l in &cruise_legs {
            let r = l.wind_dir.to_radians();
            uu += -l.wind_spd * r.sin();
            vv += -l.wind_spd * r.cos();
        }
        let k = cruise_legs.len() as f64;
        (iround(geo::norm360((-uu / k).atan2(-vv / k).to_degrees())), iround((uu / k).hypot(vv / k)))
    };
    let avg_isa = if cruise_legs.is_empty() { 0.0 } else { cruise_legs.iter().map(|l| l.isa_dev).sum::<f64>() / cruise_legs.len() as f64 };
    let air_dist: f64 = sim.legs.iter().map(|l| if l.leg_time > 0.0 { l.tas * l.leg_time / 3600.0 } else { 0.0 }).sum();
    if avg_wind_comp.abs() >= 60.0 {
        remarks.push(format!("Strong {} component averaging {} kt in cruise.", if avg_wind_comp < 0.0 { "headwind" } else { "tailwind" }, iround(avg_wind_comp).abs()));
    }
    if !sim.steps.is_empty() {
        let s: Vec<String> = sim.steps.iter().map(|s| format!("FL{} at {}", s.fl, s.at)).collect();
        remarks.push(format!("Step climbs planned: {}.", s.join(", ")));
    }

    // ---- Identity ----
    let airline_code = p.get("airline").unwrap_or("").to_uppercase();
    let airline = db.airlines.get(&airline_code);
    let fltnum = p.get("fltnum").map(String::from).unwrap_or_else(|| ((100.0 + rnd() * 8900.0).floor() as i64).to_string());
    let reg = p.get("reg").unwrap_or("").to_uppercase();
    let callsign: String = match p.get("callsign") {
        Some(c) => c.to_string(),
        None if !airline_code.is_empty() => format!("{airline_code}{fltnum}"),
        None if !reg.is_empty() => reg.replace('-', ""),
        None => format!("BRIEF{}", &fltnum[fltnum.len().saturating_sub(2)..]),
    }
    .to_uppercase()
    .chars()
    .take(7)
    .collect();
    let sel = selcal();

    // ---- ATC flight plan (ICAO items 7-19) ----
    let speed_group = if ac.is_jet() { format!("M{:03}", iround(mach * 100.0)) } else { format!("N{:04}", iround(ac.tas)) };
    let level_group = if init_fl >= 10 { format!("F{init_fl:03}") } else { format!("A{init_fl:03}") };
    let mut atc_toks: Vec<String> = route.text.split(' ').map(String::from).collect();
    // Embed step climbs: FIX/M079F370
    for s in &sim.steps {
        if let Some(t) = atc_toks.iter_mut().find(|t| **t == s.at) {
            *t = format!("{}/{}F{:03}", s.at, speed_group, s.fl);
        }
    }
    let atc_route = atc_toks.join(" ");
    let eet = geo::hhmm(sim.time);
    let pbn = ac.perf().pbn;
    let item18: Vec<String> = [
        if pbn.is_empty() { String::new() } else { format!("PBN/{pbn}") },
        format!("DOF/{}", utc(off_sec as i64).format("%y%m%d")),
        if reg.is_empty() { String::new() } else { format!("REG/{}", reg.replace('-', "")) },
        format!("SEL/{}", sel.replace('-', "")),
        airline.map_or(String::new(), |a| format!("OPR/{}", a.icao)),
        "RMK/TCAS".to_string(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let item18 = item18.join(" ");
    let fpl = format!(
        "(FPL-{callsign}-I{}\n-{}/{}-{}\n-{}{}\n-{speed_group}{level_group} {atc_route}\n-{}{eet}{}{}\n-{item18})",
        if airline_code.is_empty() { "G" } else { "S" },
        ac.icao, ac.wake, ac.perf().equip,
        orig.icao, geo::hhmm(out.rem_euclid(86400) as f64),
        dest.icao,
        altn.map_or(String::new(), |a| format!(" {}", a.icao)),
        alts.get(1).map_or(String::new(), |a| format!(" {}", a.apt.icao)),
    );

    let apt_out = |a: &Airport, rwy: Option<&RwyPick>, w: Option<&weather::Report>| -> Value {
        json!({
            "icao_code": a.icao, "iata_code": a.iata, "name": a.name, "city": a.city, "country": a.country,
            "pos_lat": a.lat, "pos_long": a.lon, "elevation": a.elev,
            "airport_type": match a.t.as_str() { "L" => "large", "M" => "medium", _ => "small" },
            "plan_rwy": rwy.map_or(String::new(), |r| r.id.clone()), "rwy_length": rwy.map(|r| r.len),
            "rwy_heading_true": rwy.map(|r| iround(r.hdg)), "rwy_headwind": rwy.map(|r| r.head), "rwy_crosswind": rwy.map(|r| r.cross),
            "runways": a.rwy.iter().map(|r| json!({
                "ident": r.ends.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join("/"),
                "length": r.len, "width": r.wid, "surface": r.surf,
            })).collect::<Vec<_>>(),
            "metar": w.map_or(Value::Null, |w| opt_str(&w.metar)), "taf": w.map_or(Value::Null, |w| opt_str(&w.taf)),
            "flight_category": w.and_then(|w| (!w.flt_cat.is_empty()).then(|| w.flt_cat.clone())),
        })
    };

    let alternate = match (altn, &altn_route) {
        (Some(a), Some(ar)) => {
            let mut v = apt_out(a, rwy_a.as_ref(), wx_a);
            let m = v.as_object_mut().unwrap();
            m.insert("distance".into(), json!(iround(geo::distance(dest.pt(), a.pt()))));
            m.insert("route".into(), json!(ar.text));
            m.insert("cruise_altitude".into(), alt_sim.as_ref().map_or(Value::Null, |s| json!(s.1 * 100)));
            m.insert("burn".into(), alt_sim.as_ref().map_or(Value::Null, |s| wt(s.0.burn)));
            m.insert("ete".into(), alt_sim.as_ref().map_or(Value::Null, |s| json!(iround(s.0.time))));
            v
        }
        _ => Value::Null,
    };
    let alternate_options: Vec<Value> = alts
        .iter()
        .skip(1)
        .map(|x| json!({ "icao_code": x.apt.icao, "name": x.apt.name, "distance": iround(x.dist), "metar": wx_all.get(&x.apt.icao).map_or(Value::Null, |w| opt_str(&w.metar)) }))
        .collect();
    let alternate_navlog = alt_sim.as_ref().map_or(Value::Null, |(s, _)| {
        json!({ "fix": s.legs.iter().map(|l| json!({
            "ident": l.node().ident, "pos_lat": round_to(l.node().lat, 6), "pos_long": round_to(l.node().lon, 6), "stage": l.stage,
            "altitude_feet": iround(l.alt), "distance": iround(l.leg_dist), "time_total": iround(l.cum_time), "fuel_totalused": wt(l.cum_fuel),
        })).collect::<Vec<_>>() })
    });
    let mut stepclimb = vec![format!("{}/{}", orig.icao, level_group)];
    stepclimb.extend(sim.steps.iter().map(|s| format!("{}/F{:03}", s.at, s.fl)));
    let cruise_tas = if ac.is_jet() { cruise_legs.first().map_or(ac.mach * 575.0, |l| l.tas) } else { ac.tas };
    let endurance = if sim.burn > 0.0 { fuel.plan_to / (sim.burn / sim.time) } else { 0.0 };
    let avg_ff = if sim.time > 0.0 { sim.burn / (sim.time / 3600.0) } else { 0.0 };
    let altn_time = alt_sim.as_ref().map_or(0, |s| iround(s.0.time));

    Ok(json!({
        "params": {
            "request_id": null, "static_id": p.get("static_id"), "user_id": p.get("username").or(p.get("userid")),
            "time_generated": chrono::Utc::now().timestamp(), "units": units.to_lowercase(),
            "airac": if route.cycle.is_empty() { "OPEN".to_string() } else { route.cycle.clone() }, "ofp_layout": "BRIEF",
            "route_source": route.source, "route_source_name": route.source_name, "route_source_url": route.source_url,
            "winds_source": winds.w.source, "generator": "brief-dispatcher 1.0 (rust)",
        },
        "general": {
            "icao_airline": airline_code, "airline_name": airline.map_or("", |a| a.name.as_str()), "flight_number": fltnum, "callsign": callsign,
            "is_etops": if is_etops { 1 } else { 0 }, "cruise_profile": if ac.is_jet() { format!("CI {ci}") } else { "NORMAL".into() }, "costindex": ci,
            "initial_altitude": sim.init_fl * 100, "final_altitude": sim.final_fl * 100, "stepclimb_string": stepclimb.join(" "),
            "avg_temp_dev": iround(avg_isa), "avg_wind_comp": iround(avg_wind_comp), "avg_wind_dir": avg_wind_dir, "avg_wind_spd": avg_wind_spd,
            "gc_distance": iround(gc_dist), "route_distance": iround(sim.total), "air_distance": iround(air_dist),
            "total_burn": wt(sim.burn), "cruise_tas": iround(cruise_tas),
            "cruise_mach": if ac.is_jet() { json!(round_to(mach, 3)) } else { Value::Null }, "passengers": pax as i64,
            "route": route.text, "route_ifps": atc_route, "sid_ident": route.sid, "star_ident": route.star,
            "etops_max_distance": iround(remote_nm), "dx_rmk": remarks, "warnings": warnings,
        },
        "origin": apt_out(orig, rwy_o.as_ref(), Some(wx_o)),
        "destination": apt_out(dest, rwy_d.as_ref(), Some(wx_d)),
        "alternate": alternate,
        "alternate_options": alternate_options,
        "navlog": { "fix": navlog },
        "alternate_navlog": alternate_navlog,
        "aircraft": {
            "icaocode": ac.icao, "base_type": ac.icao, "name": ac.name, "engines": ac.engines, "reg": reg, "selcal": sel,
            "equip": ac.perf().equip, "wake": ac.wake, "max_passengers": ac.pax as i64, "fuelfact": 1, "ceiling": ac.ceil * 100.0,
        },
        "fuel": {
            "taxi": wt(fuel.taxi), "enroute_burn": wt(sim.burn), "contingency": wt(fuel.contingency), "alternate_burn": wt(fuel.alternate),
            "reserve": wt(fuel.reserve), "etops": 0, "extra": wt(fuel.extra), "min_takeoff": wt(fuel.min_to), "plan_takeoff": wt(fuel.plan_to),
            "plan_ramp": wt(fuel.ramp), "plan_landing": wt(fuel.plan_to - sim.burn), "avg_fuel_flow": wt(avg_ff),
            "max_tanks": wt(ac.fuel), "contingency_pct": cont_pct, "reserve_minutes": resv_min,
        },
        "times": {
            "est_time_enroute": iround(sim.time), "sched_time_enroute": ((sim.time / 300.0).ceil() * 300.0) as i64,
            "sched_out": out, "sched_off": iround(off_sec), "sched_on": iround(on), "sched_in": iround(inn), "sched_block": iround(inn - out as f64),
            "est_out": out, "est_off": iround(off_sec), "est_on": iround(on), "est_in": iround(inn), "est_block": iround(inn - out as f64),
            "taxi_out": iround(taxi_out_min * 60.0), "taxi_in": iround(taxi_in_min * 60.0),
            "contfuel_time": opt_i((fuel.hold_ff > 0.0).then(|| fuel.contingency / (fuel.hold_ff / 3600.0))), "reserve_time": iround(resv_min * 60.0),
            "altn_time": altn_time, "endurance": iround(endurance), "date_of_flight": fmt_date_icao(off_sec as i64),
        },
        "weights": {
            "oew": wt(ac.oew), "pax_count": pax as i64, "bag_count": pax as i64, "pax_weight": wt(ac.pax_wt()), "bag_weight": wt(ac.bag_wt()),
            "cargo": wt(cargo), "payload": wt(payload), "est_zfw": wt(zfw), "max_zfw": wt(ac.mzfw), "est_tow": wt(zfw + fuel.plan_to), "max_tow": wt(ac.mtow),
            "est_ldw": wt(zfw + fuel.plan_to - sim.burn), "max_ldw": wt(ac.mlw), "est_ramp": wt(zfw + fuel.ramp),
            "limited_by": if limited_by.is_empty() { Value::Null } else { json!(limited_by) },
        },
        "atc": {
            "callsign": callsign, "flightplan_text": fpl, "route": route.text, "route_ifps": atc_route, "initial_spd": speed_group, "initial_alt": level_group,
            "section18": item18, "flight_rules": "I", "flight_type": if airline_code.is_empty() { "G" } else { "S" },
        },
        "weather": {
            "orig_metar": wx_o.metar, "orig_taf": wx_o.taf, "dest_metar": wx_d.metar, "dest_taf": wx_d.taf,
            "altn_metar": wx_a.and_then(|w| w.metar.clone()), "altn_taf": wx_a.and_then(|w| w.taf.clone()),
        },
        "fun": fun,
    }))
}
