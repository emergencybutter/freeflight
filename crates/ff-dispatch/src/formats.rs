//! Output formats built from a stored OFP (JSON): text OFP, XML, MSFS .pln, X-Plane .fms.
use crate::geo;
use serde_json::{Number, Value};

// ---------- small helpers over JSON values ----------
/// Number formatted like JavaScript's String(n)
pub fn js_num(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}
/// String form of a value ('' for null)
fn s(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(x) => x.clone(),
        Value::Number(n) => js_num(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}
fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}
fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

/// Replace integral floats by integers (11000.0 -> 11000) so JSON looks like the JS original.
pub fn tidy(v: &mut Value) {
    match v {
        Value::Number(num) => {
            if let Some(f) = num.as_f64() {
                if num.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 {
                    *num = Number::from(f as i64);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(tidy),
        Value::Object(o) => o.values_mut().for_each(tidy),
        _ => {}
    }
}

fn pad(x: impl AsRef<str>, w: usize) -> String {
    let t: String = x.as_ref().chars().take(w).collect();
    format!("{t:<w$}")
}
fn lpad(x: impl AsRef<str>, w: usize) -> String {
    let t = format!("{:>w$}", x.as_ref());
    let c: Vec<char> = t.chars().collect();
    c[c.len() - w..].iter().collect()
}
fn z(x: f64, w: usize) -> String {
    format!("{:0>w$}", geo::iround(x).max(0))
}
fn utc(sec: f64) -> String {
    crate::planner::utc(sec as i64).format("%H%M").to_string()
}
fn hhmm(v: &Value) -> String {
    geo::hhmm(n(v))
}
fn pm(x: f64) -> char {
    if x >= 0.0 { 'P' } else { 'M' }
}

pub fn wrap(text: &str, width: usize, indent: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in text.split_whitespace() {
        let cand = if cur.is_empty() { w.to_string() } else { format!("{cur} {w}") };
        if cand.chars().count() > width && !cur.is_empty() {
            lines.push(std::mem::replace(&mut cur, w.to_string()));
        } else {
            cur = cand;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines.iter().enumerate().map(|(i, l)| if i > 0 { format!("{indent}{l}") } else { l.clone() }).collect::<Vec<_>>().join("\n")
}

// ---------------- Text OFP ----------------
pub fn ofp_text(o: &Value) -> String {
    let (g, f, t, w) = (&o["general"], &o["fuel"], &o["times"], &o["weights"]);
    let (org, dst, alt) = (&o["origin"], &o["destination"], &o["alternate"]);
    let u = s(&o["params"]["units"]).to_uppercase();
    let mut l: Vec<String> = Vec::new();
    let hr = "-".repeat(69);
    l.push(format!("{:>45}", format!("[ OFP {} ]", s(&o["params"]["request_id"]))));
    l.push(String::new());
    l.push(format!("{}  {}-{}  {}  {}", s(&g["callsign"]), s(&org["icao_code"]), s(&dst["icao_code"]), s(&o["aircraft"]["icaocode"]), s(&o["aircraft"]["reg"])).trim().to_string());
    l.push(format!(
        "{}  {}/{} {}  {}/{} {}",
        s(&t["date_of_flight"]), s(&org["icao_code"]), or(&s(&org["iata_code"]), "---"), utc(n(&t["sched_out"])),
        s(&dst["icao_code"]), or(&s(&dst["iata_code"]), "---"), utc(n(&t["sched_in"]))
    ));
    l.push(format!("{} {}", pad(s(&org["name"]), 33), s(&dst["name"])));
    l.push(String::new());
    let gen = crate::planner::utc(n(&o["params"]["time_generated"]) as i64).format("%Y-%m-%d %H:%M");
    l.push(format!("OFP GENERATED {gen}Z   UNITS {u}   AIRAC {}", s(&o["params"]["airac"])));
    l.push(hr.clone());
    l.push(format!(
        "STD {}Z  OFF {}Z  ON {}Z  STA {}Z  BLOCK {}",
        utc(n(&t["sched_out"])), utc(n(&t["sched_off"])), utc(n(&t["sched_on"])), utc(n(&t["sched_in"])), hhmm(&t["sched_block"])
    ));
    l.push(format!(
        "AIR TIME {}   GND DIST {}NM   AIR DIST {}NM   G/C {}NM",
        hhmm(&t["est_time_enroute"]), s(&g["route_distance"]), s(&g["air_distance"]), s(&g["gc_distance"])
    ));
    let mach = g["cruise_mach"].as_f64().filter(|m| *m != 0.0).map(|m| format!(" M{}", &format!("{m:.2}")[1..])).unwrap_or_default();
    let (wc, isa) = (n(&g["avg_wind_comp"]), n(&g["avg_temp_dev"]));
    l.push(format!(
        "CRZ {}{mach}  TAS {}  INIT FL{}  AVG WIND {}/{}  AVG W/C {}{}  ISA {}{}",
        s(&g["cruise_profile"]), s(&g["cruise_tas"]), z(n(&g["initial_altitude"]) / 100.0, 3), z(n(&g["avg_wind_dir"]), 3), z(n(&g["avg_wind_spd"]), 3),
        pm(wc), z(wc.abs(), 3), pm(isa), z(isa.abs(), 2)
    ));
    let altn_code = if alt.is_null() { "NIL".to_string() } else { s(&alt["icao_code"]) };
    l.push(format!(
        "DEP RWY {}   ARR RWY {}   ALTN {altn_code}   SELCAL {}{}",
        or(&s(&org["plan_rwy"]), "--"), or(&s(&dst["plan_rwy"]), "--"), s(&o["aircraft"]["selcal"]),
        if n(&g["is_etops"]) != 0.0 { "   ETOPS" } else { "" }
    ));
    l.push(hr.clone());
    l.push(format!("{:<26}{:>8}    TIME", "FUEL PLAN", u));
    let row = |l: &mut Vec<String>, lbl: &str, v: &Value, tm: Option<&Value>| {
        l.push(format!("{}{}{}", pad(lbl, 26), lpad(s(v), 8), tm.map(|t| format!("    {}", hhmm(t))).unwrap_or_default()));
    };
    row(&mut l, &format!("TRIP {}", s(&dst["icao_code"])), &f["enroute_burn"], Some(&t["est_time_enroute"]));
    row(&mut l, &format!("CONT {}%", geo::iround(n(&f["contingency_pct"]) * 100.0)), &f["contingency"], Some(&t["contfuel_time"]));
    row(&mut l, &format!("ALTN {}", if alt.is_null() { String::new() } else { s(&alt["icao_code"]) }), &f["alternate_burn"], Some(&t["altn_time"]));
    row(&mut l, "FINRES", &f["reserve"], Some(&t["reserve_time"]));
    l.push(format!("{}--------", pad("", 26)));
    row(&mut l, "MINIMUM T/OFF FUEL", &f["min_takeoff"], None);
    row(&mut l, "EXTRA", &f["extra"], None);
    row(&mut l, "T/OFF FUEL", &f["plan_takeoff"], Some(&t["endurance"]));
    row(&mut l, "TAXI", &f["taxi"], Some(&t["taxi_out"]));
    row(&mut l, "BLOCK FUEL", &f["plan_ramp"], None);
    l.push(format!("PIC EXTRA ......   ACTUAL BLOCK ......   MAX TANKS {}", s(&f["max_tanks"])));
    l.push(hr.clone());
    l.push(format!("{:<18}{:>9}{:>10}", "WEIGHTS", "EST", "MAX"));
    let wr = |l: &mut Vec<String>, lbl: &str, e: &Value, m: &Value| l.push(format!("{}{}{}", pad(lbl, 18), lpad(s(e), 9), lpad(s(m), 10)));
    wr(&mut l, "PAX", &w["pax_count"], &Value::Null);
    wr(&mut l, "CARGO", &w["cargo"], &Value::Null);
    wr(&mut l, "PAYLOAD", &w["payload"], &Value::Null);
    wr(&mut l, "ZFW", &w["est_zfw"], &w["max_zfw"]);
    wr(&mut l, "TOW", &w["est_tow"], &w["max_tow"]);
    wr(&mut l, "LAW", &w["est_ldw"], &w["max_ldw"]);
    if !w["limited_by"].is_null() {
        l.push(format!("*** PAYLOAD LIMITED BY {} ***", s(&w["limited_by"])));
    }
    l.push(hr.clone());
    l.push(wrap(
        &format!("{}/{} {} {}/{}", s(&org["icao_code"]), s(&org["plan_rwy"]), s(&o["atc"]["route"]), s(&dst["icao_code"]), s(&dst["plan_rwy"])),
        69,
        "",
    ));
    l.push(hr.clone());
    let rmk = g["dx_rmk"].as_array().cloned().unwrap_or_default();
    let wrn = g["warnings"].as_array().cloned().unwrap_or_default();
    if !rmk.is_empty() || !wrn.is_empty() {
        l.push("DISPATCHER REMARKS".into());
        for r in &rmk {
            l.push(format!(" - {}", wrap(&s(r), 66, "   ")));
        }
        for r in &wrn {
            l.push(format!(" * {}", wrap(&s(r), 66, "   ")));
        }
        l.push(hr.clone());
    }
    // Navlog
    l.push("AWY       WAYPOINT  FL   MT  TT  WIND    COMP  TAS  GS   DIS  REM  ETE   TOT  FUEL  ".into());
    l.push("                    OAT  ISA                               ".into());
    for x in o["navlog"]["fix"].as_array().into_iter().flatten() {
        let alt_ft = n(&x["altitude_feet"]);
        let fl = if alt_ft >= 18000.0 || x["stage"] == "CRZ" || geo::jround(alt_ft / 100.0) * 100.0 >= 1000.0 { z(alt_ft / 100.0, 3) } else { "GND".into() };
        let opt3 = |k: &str| if x[k].is_null() { String::new() } else { z(n(&x[k]), 3) };
        let wind = if x["wind_dir"].is_null() { "       ".to_string() } else { format!("{}/{}", z(n(&x["wind_dir"]), 3), z(n(&x["wind_spd"]), 3)) };
        let comp = if x["wind_component"].is_null() { String::new() } else { format!("{}{}", pm(n(&x["wind_component"])), z(n(&x["wind_component"]).abs(), 3)) };
        let leg = hhmm(&x["time_leg"]);
        l.push(format!(
            "{} {} {}  {} {} {} {}  {}  {}  {} {}  {}  {} {}",
            pad(s(&x["via_airway"]), 9), pad(s(&x["ident"]), 9), lpad(fl, 3), lpad(opt3("track_mag"), 3), lpad(opt3("track_true"), 3),
            wind, lpad(comp, 4), lpad(s(&x["true_airspeed"]), 3), lpad(s(&x["groundspeed"]), 3),
            lpad(s(&x["distance"]), 4), lpad(s(&x["distance_remaining"]), 4), lpad(&leg[2.min(leg.len())..], 2), hhmm(&x["time_total"]),
            lpad(format!("{:.1}", n(&x["fuel_plan_onboard"]) / 1000.0), 5)
        ));
        if !x["oat"].is_null() {
            let (oat, dev) = (n(&x["oat"]), n(&x["oat_isa_dev"]));
            let step = if x["step_climb_to"].is_null() { String::new() } else { format!("   STEP CLIMB TO FL{}", s(&x["step_climb_to"])) };
            let name = s(&x["name"]);
            let name = if !name.is_empty() && x["type"] != "PSEUDO" { format!("   {name}") } else { String::new() };
            l.push(format!("{}{}  {}{step}{name}", pad("", 20), lpad(format!("{}{}", pm(oat), z(oat.abs(), 2)), 3), lpad(format!("{}{}", pm(dev), z(dev.abs(), 2)), 3)));
        }
    }
    l.push(hr.clone());
    if !alt.is_null() {
        l.push(format!("ALTERNATE {}  {}", s(&alt["icao_code"]), s(&alt["name"])));
        l.push(format!(
            "DIST {}NM  FL{}  BURN {}  TIME {}  RWY {}",
            s(&alt["distance"]), z(n(&alt["cruise_altitude"]) / 100.0, 3), s(&alt["burn"]), hhmm(&alt["ete"]), s(&alt["plan_rwy"])
        ));
        l.push(format!("ROUTE {} {} {}", s(&dst["icao_code"]), s(&alt["route"]), s(&alt["icao_code"])));
        let opts = o["alternate_options"].as_array().cloned().unwrap_or_default();
        if !opts.is_empty() {
            let v: Vec<String> = opts.iter().map(|x| format!("{} ({}NM)", s(&x["icao_code"]), s(&x["distance"]))).collect();
            l.push(format!("OTHER OPTIONS: {}", v.join("  ")));
        }
        l.push(hr.clone());
    }
    l.push("WEATHER".into());
    let wx = |l: &mut Vec<String>, lbl: String, m: &Value, tf: &Value| {
        l.push(lbl);
        l.push(format!("  {}", wrap(or(&s(m), "METAR NOT AVAILABLE"), 66, "  ")));
        if !s(tf).is_empty() {
            l.push(format!("  {}", wrap(&s(tf), 66, "  ")));
        }
    };
    let ow = &o["weather"];
    wx(&mut l, format!("{} DEPARTURE", s(&org["icao_code"])), &ow["orig_metar"], &ow["orig_taf"]);
    wx(&mut l, format!("{} DESTINATION", s(&dst["icao_code"])), &ow["dest_metar"], &ow["dest_taf"]);
    if !alt.is_null() {
        wx(&mut l, format!("{} ALTERNATE", s(&alt["icao_code"])), &ow["altn_metar"], &ow["altn_taf"]);
    }
    l.push(hr.clone());
    l.push("ATC FLIGHT PLAN".into());
    l.push(s(&o["atc"]["flightplan_text"]));
    l.push(hr);
    let url = s(&o["params"]["route_source_url"]);
    l.push(format!("ROUTE SOURCE: {}{}", s(&o["params"]["route_source_name"]), if url.is_empty() { String::new() } else { format!(" {url}") }));
    l.push(format!("WINDS: {}", s(&o["params"]["winds_source"])));
    l.push("FOR FLIGHT SIMULATION USE ONLY. NOT FOR REAL WORLD NAVIGATION.".into());
    l.push("END OF OFP".into());
    l.join("\n")
}

// ---------------- XML ----------------
pub fn esc(x: &str) -> String {
    x.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
pub fn to_xml(obj: &Value) -> String {
    fn walk(out: &mut Vec<String>, k: &str, v: &Value, ind: usize) {
        let sp = "  ".repeat(ind);
        match v {
            Value::Null => out.push(format!("{sp}<{k}/>")),
            Value::Array(a) => a.iter().for_each(|it| walk(out, k, it, ind)),
            Value::Object(m) => {
                out.push(format!("{sp}<{k}>"));
                for (kk, vv) in m {
                    walk(out, kk, vv, ind + 1);
                }
                out.push(format!("{sp}</{k}>"));
            }
            other => out.push(format!("{sp}<{k}>{}</{k}>", esc(&s(other)))),
        }
    }
    let mut out = vec![r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_string()];
    walk(&mut out, "OFP", obj, 0);
    out.join("\n")
}

// ---------------- MSFS / FSX .pln ----------------
fn dms(lat: f64, lon: f64, alt: f64) -> String {
    let f = |v: f64, pos: char, neg: char| {
        let h = if v >= 0.0 { pos } else { neg };
        let v = v.abs();
        let d = v.floor();
        let mf = (v - d) * 60.0;
        let m = mf.floor();
        format!("{h}{}° {}' {:.2}\"", d as i64, m as i64, (mf - m) * 60.0)
    };
    format!("{},{},+{:06}.00", f(lat, 'N', 'S'), f(lon, 'E', 'W'), geo::iround(alt))
}

fn route_fixes(o: &Value) -> Vec<&Value> {
    o["navlog"]["fix"].as_array().into_iter().flatten().filter(|x| x["type"] != "PSEUDO").collect()
}

pub fn pln(o: &Value) -> String {
    let fixes = route_fixes(o);
    let ty = |x: &Value| {
        let t = s(&x["type"]);
        if t == "APT" {
            "Airport"
        } else if t.contains("VOR") || t.contains("TACAN") || t.contains("DME") {
            "VOR"
        } else if t.contains("NDB") {
            "NDB"
        } else if t == "LATLON" {
            "User"
        } else {
            "Intersection"
        }
    };
    let last = fixes.len().saturating_sub(1);
    let wps: Vec<String> = fixes
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let via = s(&x["via_airway"]);
            let airway = if i > 0 && i < last && !via.is_empty() && via != "DCT" { format!("\n            <ATCAirway>{}</ATCAirway>", esc(&via)) } else { String::new() };
            let icao = if x["type"] != "LATLON" { format!("\n            <ICAO>\n                <ICAOIdent>{}</ICAOIdent>\n            </ICAO>", esc(&s(&x["ident"]))) } else { String::new() };
            format!(
                "        <ATCWaypoint id=\"{}\">\n            <ATCWaypointType>{}</ATCWaypointType>\n            <WorldPosition>{}</WorldPosition>{airway}{icao}\n        </ATCWaypoint>",
                esc(&s(&x["ident"])), ty(x), dms(n(&x["pos_lat"]), n(&x["pos_long"]), n(&x["altitude_feet"]))
            )
        })
        .collect();
    let (org, dst) = (&o["origin"], &o["destination"]);
    let (dep, arr) = (fixes.first().copied().unwrap_or(&Value::Null), fixes.last().copied().unwrap_or(&Value::Null));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<SimBase.Document Type="AceXML" version="1,0">
    <Descr>AceXML Document</Descr>
    <FlightPlan.FlightPlan>
        <Title>{o_icao} to {d_icao}</Title>
        <FPType>IFR</FPType>
        <RouteType>HighAlt</RouteType>
        <CruisingAlt>{cruise}</CruisingAlt>
        <DepartureID>{o_icao}</DepartureID>
        <DepartureLLA>{dep_lla}</DepartureLLA>
        <DestinationID>{d_icao}</DestinationID>
        <DestinationLLA>{arr_lla}</DestinationLLA>
        <Descr>{o_icao}, {d_icao} ({callsign})</Descr>
        <DeparturePosition>{dep_rwy}</DeparturePosition>
        <DepartureName>{o_name}</DepartureName>
        <DestinationName>{d_name}</DestinationName>
        <AppVersion>
            <AppVersionMajor>11</AppVersionMajor>
            <AppVersionBuild>282174</AppVersionBuild>
        </AppVersion>
{wps}
    </FlightPlan.FlightPlan>
</SimBase.Document>
"#,
        o_icao = s(&org["icao_code"]),
        d_icao = s(&dst["icao_code"]),
        cruise = s(&o["general"]["initial_altitude"]),
        dep_lla = dms(n(&dep["pos_lat"]), n(&dep["pos_long"]), n(&org["elevation"])),
        arr_lla = dms(n(&arr["pos_lat"]), n(&arr["pos_long"]), n(&dst["elevation"])),
        callsign = esc(&s(&o["general"]["callsign"])),
        dep_rwy = s(&org["plan_rwy"]),
        o_name = esc(&s(&org["name"])),
        d_name = esc(&s(&dst["name"])),
        wps = wps.join("\n"),
    )
}

// ---------------- X-Plane 11/12 .fms ----------------
pub fn fms(o: &Value) -> String {
    let fixes = route_fixes(o);
    let code = |x: &Value| {
        let t = s(&x["type"]);
        if t == "APT" {
            1
        } else if t.contains("NDB") {
            2
        } else if t.contains("VOR") || t.contains("TACAN") || t.contains("DME") {
            3
        } else if t == "LATLON" {
            28
        } else {
            11
        }
    };
    let cycle: String = s(&o["params"]["airac"]).chars().filter(char::is_ascii_digit).take(4).collect();
    let (org, dst) = (&o["origin"], &o["destination"]);
    let mut l = vec![
        "I".to_string(),
        "1100 Version".into(),
        format!("CYCLE {}", or(&cycle, "2511")),
        format!("ADEP {}", s(&org["icao_code"])),
        format!("DEPRWY RW{}", s(&org["plan_rwy"])),
        format!("ADES {}", s(&dst["icao_code"])),
        format!("DESRWY RW{}", s(&dst["plan_rwy"])),
        format!("NUMENR {}", fixes.len()),
    ];
    let last = fixes.len().saturating_sub(1);
    for (i, x) in fixes.iter().enumerate() {
        let via = s(&x["via_airway"]);
        let via = if i == 0 {
            "ADEP".to_string()
        } else if i == last {
            "ADES".to_string()
        } else if !via.is_empty() && via != "DCT" && via != "SID" {
            via
        } else {
            "DRCT".to_string()
        };
        let ident = s(&x["ident"]);
        let id = if x["type"] == "LATLON" { ident.chars().filter(|c| c.is_ascii_alphanumeric()).collect() } else { ident };
        l.push(format!("{} {id} {via} {:.6} {:.6} {:.6}", code(x), n(&x["altitude_feet"]), n(&x["pos_lat"]), n(&x["pos_long"])));
    }
    l.join("\n") + "\n"
}

/// Garmin / generic route text
pub fn route_txt(o: &Value) -> String {
    format!("{} {} {}\n", s(&o["origin"]["icao_code"]), s(&o["atc"]["route"]), s(&o["destination"]["icao_code"]))
}
