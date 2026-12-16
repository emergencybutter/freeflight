//! Offline unit tests (no network): geodesy, flight levels, fallback router, surprise picker.
//! Require the compiled data (`cargo run --release -- setup`).
use crate::planner::Params;
use crate::{aircraft, data, fun, geo, planner, router};

fn db() -> &'static data::Db {
    data::init().expect("navigation data missing: run `cargo run --release -p ff-dispatch -- setup`")
}
fn apt(code: &str) -> &'static data::Airport {
    db().airport(code).unwrap()
}

#[test]
fn great_circle_lhr_jfk() {
    let d = geo::distance(apt("EGLL").pt(), apt("KJFK").pt());
    assert!((d - 2999.0).abs() < 15.0, "got {d}");
}

#[test]
fn isa_and_speed_conversions() {
    assert_eq!(geo::isa_temp(0.0).round(), 15.0);
    assert_eq!(geo::isa_temp(40000.0), -56.5);
    let tas = geo::mach_to_tas(0.78, geo::isa_temp(35000.0));
    assert!(tas > 440.0 && tas < 460.0, "TAS {tas}");
    let (t2, _) = geo::cas_to_tas(250.0, 10000.0, geo::isa_temp(10000.0));
    assert!(t2 > 285.0 && t2 < 300.0, "TAS {t2}");
}

#[test]
fn wind_triangle_headwind() {
    let r = geo::wind_triangle(90.0, 450.0, 90.0, 50.0);
    assert!((r.gs - 400.0).abs() < 0.5);
    assert!((r.hdg - 90.0).abs() < 0.1);
}

#[test]
fn icao_coordinates_round_trip() {
    assert_eq!(geo::icao_coord(50.0, -30.0), "50N030W");
    assert_eq!(geo::parse_icao_coord("50N030W"), Some(geo::pt(50.0, -30.0)));
    assert_eq!(geo::parse_icao_coord("5030N"), Some(geo::pt(50.0, -30.0)));
    let p = geo::parse_icao_coord("5030N02000W").unwrap();
    assert!((p.lat - 50.5).abs() < 1e-9 && (p.lon + 20.0).abs() < 1e-9);
    assert_eq!(geo::parse_icao_coord("DVR"), None);
}

#[test]
fn semicircular_rule() {
    assert_eq!(planner::direction_fl(380.0, 90.0, 'J'), 370);
    assert_eq!(planner::direction_fl(380.0, 270.0, 'J'), 380);
    assert_eq!(planner::direction_fl(420.0, 45.0, 'J'), 410);
}

#[test]
fn fallback_router_oceanic() {
    db();
    let r = router::generate_route(apt("KSFO"), apt("PHNL"), aircraft::get("B789").unwrap());
    assert!(r.nodes.len() >= 3);
    assert!(r.nodes.iter().any(|n| n.typ == "LATLON"));
}

#[test]
fn fallback_router_over_land() {
    db();
    let r = router::generate_route(apt("EDDF"), apt("LIRF"), aircraft::get("A320").unwrap());
    assert!(r.nodes.len() >= 2);
    assert!(r.nodes.iter().all(|n| n.typ != "LATLON"));
    let text = router::route_text(&r.nodes, "", "");
    let re = regex::Regex::new(r"^[A-Z]{2,3}( DCT [A-Z]{2,3})+$").unwrap();
    assert!(re.is_match(&text), "{text}");
}

#[test]
fn user_route_strings() {
    db();
    let r = router::parse_route_string("EGLL DVR DCT 50N010W KJFK", apt("EGLL"), apt("KJFK"));
    let ids: Vec<&str> = r.nodes.iter().map(|n| n.ident.as_str()).collect();
    assert_eq!(ids, ["DVR", "50N010W"]);
}

#[test]
fn surprise_respects_constraints() {
    db();
    let mut p = Params::default();
    p.set("type", "AT76");
    p.set("maxdur", "2");
    for _ in 0..20 {
        let s = fun::surprise(&p).unwrap();
        let d = geo::distance(apt(s["orig"].as_str().unwrap()).pt(), apt(s["dest"].as_str().unwrap()).pt());
        assert_eq!(s["type"], "AT76");
        assert!(d <= aircraft::get("AT76").unwrap().range, "{s} {d}");
    }
    let mut p = Params::default();
    p.set("theme", "mountain");
    let s = fun::surprise(&p).unwrap();
    assert!(s["orig"].is_string() && s["dest"].is_string() && s["type"].is_string());
}

#[test]
fn efb_base64url_matches_rfc4648() {
    use crate::efb::b64url;
    assert_eq!(b64url(b""), "");
    assert_eq!(b64url(b"f"), "Zg");
    assert_eq!(b64url(b"fo"), "Zm8");
    assert_eq!(b64url(b"foo"), "Zm9v");
    assert_eq!(b64url(b"foob"), "Zm9vYg");
    assert_eq!(b64url(&[0xfb, 0xff, 0xbf]), "-_-_");
}

#[test]
fn efb_payload_shape() {
    let o = serde_json::json!({
        "params": { "units": "lbs" },
        "origin": { "icao_code": "KJFK", "name": "Kennedy", "pos_lat": 40.63945, "pos_long": -73.77932, "elevation": 13 },
        "destination": { "icao_code": "EGLL", "name": "Heathrow", "pos_lat": 51.4706, "pos_long": -0.461941, "elevation": 83 },
        "navlog": { "fix": [
            { "ident": "KJFK", "name": "Kennedy", "type": "APT", "pos_lat": 40.63945, "pos_long": -73.77932 },
            { "ident": "TOC", "name": "TOP OF CLIMB", "type": "PSEUDO", "pos_lat": 41.0, "pos_long": -72.0 },
            { "ident": "50N050W", "name": "", "type": "LATLON", "pos_lat": 50.0, "pos_long": -50.0 },
            { "ident": "EGLL", "name": "Heathrow", "type": "APT", "pos_lat": 51.4706, "pos_long": -0.461941 },
        ]},
        "aircraft": { "icaocode": "B77W", "base_type": "B77W", "reg": "" },
        "general": { "cruise_tas": 481, "initial_altitude": 37000 },
        "fuel": { "avg_fuel_flow": 15400, "taxi": 1060, "max_tanks": 320000, "reserve_minutes": 30 },
        "weights": { "max_tow": 775000 },
    });
    let p = crate::efb::payload(&o);
    let r = &p["route"];
    assert_eq!(r["departure"]["ident"], "KJFK");
    assert_eq!(r["departure"]["elevation_ft"], 13);
    assert_eq!(r["arrival"]["ident"], "EGLL");
    let mid = r["middleTokens"].as_array().unwrap();
    assert_eq!(mid.len(), 1, "airports and pseudo points are excluded");
    assert_eq!(mid[0]["point"]["ident"], "50N050W");
    assert!(mid[0]["point"].get("name").is_none());
    assert!(p["map"]["chartKind"].is_null() && p["map"].get("chartKind").is_none());
    let prof = &p["aircraft"]["profile"];
    assert_eq!(p["aircraft"]["icao_type"], "B77W");
    assert_eq!(prof["cruise_tas_kt"], 481.0);
    // 15400 lb/h of Jet A ≈ 2305 US gal/h
    let gph = prof["fuel_burn_gph"].as_f64().unwrap();
    assert!((2250.0..2350.0).contains(&gph), "{gph}");
    assert_eq!(prof["max_gross_weight_lb"], 775000.0);
    assert!(crate::efb::url(&o).starts_with("https://freeflight.butr.cc/?p=") || std::env::var("EFB_URL").is_ok());
}

#[test]
fn surprise_picks_aircraft_first_and_fits_one_to_three_hours() {
    db();
    let mut types = std::collections::HashSet::new();
    for theme in ["random", "random", "airline", "scenic", "island", "shorthop"] {
        for _ in 0..12 {
            let mut p = Params::default();
            p.set("theme", theme);
            let s = fun::surprise(&p).unwrap_or_else(|e| panic!("{theme}: {e}"));
            let ac = aircraft::get(s["type"].as_str().unwrap()).unwrap();
            let d = geo::distance(apt(s["orig"].as_str().unwrap()).pt(), apt(s["dest"].as_str().unwrap()).pt());
            let h = fun::est_hours(ac, d);
            let max = if theme == "shorthop" { 1.25 } else { 3.0 };
            assert!((1.0..=max).contains(&h), "{theme} {s}: {h:.2} h");
            types.insert(ac.icao.clone());
        }
    }
    // the aircraft is drawn first, so the whole fleet gets flown, not just the "right size" types
    assert!(types.len() >= 8, "only {types:?}");
}

#[test]
fn surprise_airline_strictly_matches_aircraft_type() {
    let d = db();
    let route_has_type = |orig: &str, dest: &str, ac: &aircraft::Aircraft| -> bool {
        d.routes_by_orig
            .get(orig)
            .into_iter()
            .flat_map(|v| v.iter().map(|&i| &d.routes[i]))
            .find(|r| r.d == dest)
            .is_some_and(|r| !ac.eq.is_empty() && r.eq.iter().any(|e| ac.eq.contains(&e.as_str())))
    };

    // Real airline route theme must always match the aircraft's equipment list.
    for _ in 0..40 {
        let mut p = Params::default();
        p.set("theme", "airline");
        let s = fun::surprise(&p).unwrap();
        let ac = aircraft::get(s["type"].as_str().unwrap()).unwrap();
        let orig = s["orig"].as_str().unwrap();
        let dest = s["dest"].as_str().unwrap();
        assert!(!s["airline"].as_str().unwrap().is_empty(), "{s}");
        assert!(route_has_type(orig, dest, ac), "mismatched equipment for {s}");
    }

    // Specifically test A380-800 on airline theme (with a wide enough window to include real A380 routes).
    for _ in 0..10 {
        let mut p = Params::default();
        p.set("theme", "airline");
        p.set("type", "A388");
        p.set("maxdur", "14");
        let s = fun::surprise(&p).unwrap();
        let ac = aircraft::get("A388").unwrap();
        assert!(route_has_type(s["orig"].as_str().unwrap(), s["dest"].as_str().unwrap(), ac), "{s}");
    }

    // GA aircraft should never be matched to a "real airline route".
    let mut p = Params::default();
    p.set("theme", "airline");
    p.set("type", "C172");
    assert!(fun::surprise(&p).is_err());

    // Across any theme, never claim an airline operates a route for real unless the type matches.
    for theme in ["random", "scenic", "city", "shorthop", "longhaul"] {
        for _ in 0..10 {
            let mut p = Params::default();
            p.set("theme", theme);
            p.set("type", "A388");
            if let Ok(s) = fun::surprise(&p) {
                let al = s["airline"].as_str().unwrap();
                let blurb = s["blurb"].as_str().unwrap();
                let ac = aircraft::get("A388").unwrap();
                if !al.is_empty() || blurb.contains("operates this route for real") {
                    assert!(
                        route_has_type(s["orig"].as_str().unwrap(), s["dest"].as_str().unwrap(), ac),
                        "false real-airline claim on {theme}: {s}"
                    );
                }
            }
        }
    }
}

#[test]
fn acdata_builds_a_pilots_own_aircraft() {
    use crate::aircraft::{from_acdata, resolve, AcData};
    // An SR22 isn't a built-in type: light-piston defaults, figures from the record.
    let sr22 = AcData {
        icao_type: Some("sr22".into()),
        name: Some("Cirrus SR22".into()),
        registration: Some("n123ab".into()),
        cruise_tas_kt: Some(170.0),
        cruise_fuel_gph: Some(17.0),
        fuel_capacity_gal: Some(92.0),
        max_gross_weight_lb: Some(3600.0),
        max_cruise_altitude_ft: Some(12000.0),
    };
    let ac = from_acdata(&sr22).unwrap();
    assert_eq!(ac.icao, "SR22");
    assert_eq!(ac.name, "N123AB (Cirrus SR22)");
    assert_eq!(ac.kind, 'P');
    assert_eq!(ac.tas, 170.0);
    assert!((ac.ff - 17.0 * 2.72).abs() < 1e-9);
    assert!((ac.mtow - 3600.0 * 0.453_592).abs() < 1e-6);
    assert_eq!(ac.ceil, 120.0);
    // 92 gal at 17 gph is 5.4 h, less 45 min reserve, at 170 kt
    assert!((ac.range - 792.0).abs() <= 1.0, "{}", ac.range);

    // A built-in type supplies what the record lacks (engines, empty-weight ratio, ceiling).
    let c172 = AcData { icao_type: Some("C172".into()), cruise_tas_kt: Some(115.0), cruise_fuel_gph: Some(9.0), fuel_capacity_gal: Some(53.0), ..Default::default() };
    let ac = from_acdata(&c172).unwrap();
    let base = aircraft::get("C172").unwrap();
    assert_eq!(ac.engines, base.engines);
    assert_eq!(ac.mtow, base.mtow);
    assert_eq!(ac.ceil, base.ceil);

    // Missing essentials are an error naming the aircraft, not a guess.
    let e = from_acdata(&AcData { registration: Some("N1".into()), ..Default::default() }).err().unwrap();
    assert!(e.contains("N1") && e.contains("cruise TAS"), "{e}");

    // acdata wins over type in a request.
    let mut p = Params::default();
    p.set("type", "B738");
    p.set("acdata", r#"{"icao_type":"C172","cruise_tas_kt":115,"cruise_fuel_gph":9,"fuel_capacity_gal":53}"#);
    assert_eq!(resolve(&p).unwrap().icao, "C172");
}
