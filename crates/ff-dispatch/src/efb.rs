//! Links that open a Brief OFP in the Freeflight EFB (freeflight.butr.cc).
//!
//! The EFB restores a plan from a single `?p=` query param: base64url-encoded JSON
//! (see freeflight apps/web/src/share.ts). Every route point is sent as an explicit
//! lat/lon point rather than as airway tokens, so the link never depends on the EFB's
//! airway coverage, and the aircraft block carries Brief's book figures converted to
//! the EFB's GA-style units (US gallons, lb, kt, fpm).
use crate::{aircraft, geo};
use serde_json::{json, Value};

const KG_PER_LB: f64 = 0.453_592;
/// Jet A / Jet A-1 ≈ 0.80 kg/L; 100LL avgas ≈ 0.72 kg/L
const JET_KG_PER_GAL: f64 = 3.03;
const AVGAS_KG_PER_GAL: f64 = 2.72;

/// EFB base URL: `$EFB_URL`, default https://freeflight.butr.cc
pub fn base() -> String {
    std::env::var("EFB_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://freeflight.butr.cc".into())
        .trim_end_matches('/')
        .to_string()
}

/// Past this a long-haul link risks proxy/CDN URL limits; waypoint names are then dropped.
const URL_BUDGET: usize = 8000;

pub fn url(o: &Value) -> String {
    let mut p = payload(o);
    let mut u = format!("{}/?p={}", base(), b64url(p.to_string().as_bytes()));
    if u.len() > URL_BUDGET {
        for t in p["route"]["middleTokens"].as_array_mut().into_iter().flatten() {
            if let Some(pt) = t["point"].as_object_mut() {
                pt.remove("name");
            }
        }
        u = format!("{}/?p={}", base(), b64url(p.to_string().as_bytes()));
    }
    u
}

/// 4 decimals ≈ 11 m: plenty for a waypoint, and keeps long routes' links short
fn r4(x: f64) -> f64 {
    (x * 1e4).round() / 1e4
}

fn point(ident: &Value, name: &Value, lat: &Value, lon: &Value) -> Value {
    let mut p = json!({
        "ident": ident.as_str().unwrap_or(""),
        "lat": r4(lat.as_f64().unwrap_or(0.0)),
        "lon": r4(lon.as_f64().unwrap_or(0.0)),
    });
    // omitted rather than null when there's nothing useful to show
    if let Some(n) = name.as_str().filter(|n| !n.is_empty() && *n != ident.as_str().unwrap_or("")) {
        p["name"] = json!(n);
    }
    p
}

fn airport(a: &Value) -> Value {
    let mut p = point(&a["icao_code"], &a["name"], &a["pos_lat"], &a["pos_long"]);
    if let Some(e) = a["elevation"].as_f64() {
        p["elevation_ft"] = json!(geo::iround(e));
    }
    p
}

pub fn payload(o: &Value) -> Value {
    let fixes: Vec<&Value> = o["navlog"]["fix"].as_array().into_iter().flatten().collect();
    // drop pseudo points (TOC/TOD) and the airports at either end, which have their own slots
    let middle: Vec<Value> = fixes
        .iter()
        .enumerate()
        .filter(|(i, f)| f["type"] != "PSEUDO" && !((*i == 0 || *i == fixes.len() - 1) && f["type"] == "APT"))
        .map(|(_, f)| json!({ "kind": "point", "point": point(&f["ident"], &f["name"], &f["pos_lat"], &f["pos_long"]) }))
        .collect();

    let mut plan = json!({
        "route": {
            "departure": airport(&o["origin"]),
            "arrival": airport(&o["destination"]),
            "sid": null,
            "star": null,
            "middleTokens": middle,
        },
        "map": map_view(&fixes, o),
    });
    if let Some(ac) = aircraft_block(o) {
        plan["aircraft"] = ac;
    }
    plan
}

/// Camera framing the whole route; no chartKind, so the pilot keeps their own chart choice.
fn map_view(fixes: &[&Value], o: &Value) -> Value {
    let mut pts: Vec<(f64, f64)> = fixes.iter().filter_map(|f| Some((f["pos_lat"].as_f64()?, f["pos_long"].as_f64()?))).collect();
    if pts.is_empty() {
        for a in [&o["origin"], &o["destination"]] {
            if let (Some(la), Some(lo)) = (a["pos_lat"].as_f64(), a["pos_long"].as_f64()) {
                pts.push((la, lo));
            }
        }
    }
    if pts.is_empty() {
        return json!({ "center": { "lat": 0, "lon": 0 }, "zoom": 2 });
    }
    let lons: Vec<f64> = pts.iter().map(|p| p.1).collect();
    let (mut lo_min, mut lo_max) = minmax(&lons);
    // routes across the antimeridian: work in 0..360
    if lo_max - lo_min > 180.0 {
        let shifted: Vec<f64> = lons.iter().map(|l| if *l < 0.0 { l + 360.0 } else { *l }).collect();
        (lo_min, lo_max) = minmax(&shifted);
    }
    let (la_min, la_max) = minmax(&pts.iter().map(|p| p.0).collect::<Vec<_>>());
    let span = (lo_max - lo_min).max((la_max - la_min) * 1.4).max(0.05);
    let zoom = ((360.0 / span).log2() + 0.8).clamp(2.0, 11.0);
    json!({
        "center": { "lat": r4((la_min + la_max) / 2.0), "lon": r4(geo::norm180((lo_min + lo_max) / 2.0)) },
        "zoom": (zoom * 10.0).round() / 10.0,
    })
}

fn minmax(v: &[f64]) -> (f64, f64) {
    v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)))
}

fn aircraft_block(o: &Value) -> Option<Value> {
    let a = &o["aircraft"];
    let code = a["icaocode"].as_str().filter(|s| !s.is_empty())?;
    let ac = aircraft::get(code)?;
    let perf = ac.perf();
    let to_kg = if o["params"]["units"] == "lbs" { KG_PER_LB } else { 1.0 };
    let kg_per_gal = if ac.kind == 'P' { AVGAS_KG_PER_GAL } else { JET_KG_PER_GAL };
    let gal = |v: &Value| v.as_f64().map(|x| (x * to_kg / kg_per_gal).round());
    let lb = |v: &Value| v.as_f64().map(|x| (x * to_kg / KG_PER_LB).round());

    let g = &o["general"];
    let cruise_tas = g["cruise_tas"].as_f64().filter(|t| *t > 0.0)?;
    let burn = gal(&o["fuel"]["avg_fuel_flow"]).filter(|b| *b > 0.0)?;
    let cruise_ft = g["initial_altitude"].as_f64();
    let mid_ft = cruise_ft.unwrap_or(10000.0) / 2.0;
    let clb_tas = geo::cas_to_tas(perf.clb_cas, mid_ft, geo::isa_temp(mid_ft)).0.round();
    let des_tas = geo::cas_to_tas(perf.des_cas, mid_ft, geo::isa_temp(mid_ft)).0.round();
    // Brief's descent model: `ratio` nm per 1000 ft (planner::descent_dist)
    let ratio = match ac.kind { 'J' => 3.1, 'T' => 3.3, _ => 4.0 };
    let des_rate = (des_tas / 60.0 / ratio * 1000.0 / 100.0).round() * 100.0;
    let reg = a["reg"].as_str().filter(|s| !s.is_empty());

    Some(json!({
        "icao_type": a["base_type"].as_str().filter(|s| !s.is_empty()).unwrap_or(code),
        "registration": reg,
        "profile": {
            "name": match reg { Some(r) => format!("{} ({r})", ac.name), None => ac.name.to_string() },
            "cruise_tas_kt": cruise_tas,
            "fuel_burn_gph": burn,
            "cruise_altitude_ft": cruise_ft,
            "climb_rate_fpm": perf.roc,
            "climb_tas_kt": clb_tas,
            "climb_fuel_gph": (ac.ff * perf.clb_ff / kg_per_gal).round(),
            "descent_rate_fpm": des_rate,
            "descent_tas_kt": des_tas,
            "descent_fuel_gph": (ac.ff * perf.des_ff / kg_per_gal).round(),
            "taxi_fuel_gal": gal(&o["fuel"]["taxi"]),
            "fuel_capacity_gal": gal(&o["fuel"]["max_tanks"]),
            "reserve_minutes": o["fuel"]["reserve_minutes"],
            "max_gross_weight_lb": lb(&o["weights"]["max_tow"]),
            "forward_cg_limit_in": null,
            "aft_cg_limit_in": null,
        },
    }))
}

/// base64url without padding (RFC 4648 §5), as share.ts's fromBase64Url expects
pub fn b64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}
