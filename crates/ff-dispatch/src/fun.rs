//! "Surprise me" flight picker. Combines real airline city pairs (OpenFlights) with a curated
//! list of interesting airports, constrained by what the chosen aircraft can actually do.
use crate::aircraft::{self, Aircraft};
use crate::data::{self, Airport, CityPair};
use crate::geo;
use crate::planner::Params;
use serde_json::{json, Map, Value};

/// Curated destinations. Tags: mountain, island, challenging, scenic, polar, city, beach
pub const SPOTS: &[(&str, &str, &str)] = &[
    ("LOWI", "mountain challenging", "Innsbruck: a valley approach between Alpine peaks, often flown visually."),
    ("LXGB", "challenging city", "Gibraltar: the runway crosses the main road; watch the Rock turbulence."),
    ("TNCM", "beach island", "St Maarten: the famous low pass over Maho Beach."),
    ("LPMA", "island challenging", "Madeira: strong crosswinds and a runway built on pillars."),
    ("NZQN", "mountain scenic", "Queenstown: RNP approach through the Remarkables."),
    ("NZWN", "challenging city", "Wellington: one of the windiest airports in the world."),
    ("KASE", "mountain challenging", "Aspen: high, short and surrounded by terrain."),
    ("PAJN", "mountain scenic", "Juneau: fjord approach along the Gastineau Channel."),
    ("PADQ", "island challenging", "Kodiak: a runway ending at a mountain, on an Alaskan island."),
    ("VQPR", "mountain challenging", "Paro: visual approach weaving through Himalayan valleys."),
    ("SLLP", "mountain challenging", "La Paz: at 13,300 ft, the highest international airport around."),
    ("SPZO", "mountain challenging", "Cusco: gateway to Machu Picchu, high altitude and terrain."),
    ("ENSB", "polar scenic", "Longyearbyen, Svalbard: the northernmost scheduled airport in the world."),
    ("BGBW", "polar scenic", "Narsarsuaq: Greenland fjord approach with glaciers all around."),
    ("BGGH", "polar scenic", "Nuuk: the capital of Greenland, short runway and fog."),
    ("BIKF", "polar scenic", "Keflavik: lava fields and the North Atlantic."),
    ("TFFJ", "island challenging beach", "St Barth: steep descent over a hill onto a short strip ending on a beach."),
    ("EGPR", "island beach", "Barra: the only scheduled beach runway, timetable set by the tide."),
    ("VNLK", "mountain challenging", "Lukla: 1,700 ft uphill runway at the gateway to Everest."),
    ("LSZS", "mountain challenging", "Samedan: the highest airport in Europe, deep in the Engadin."),
    ("LOWS", "mountain scenic", "Salzburg: approach between the Alps, Sound of Music country."),
    ("LGSK", "island beach", "Skiathos: low arrivals over the beach road."),
    ("LGSR", "island scenic", "Santorini: caldera views on short final."),
    ("LPHR", "island scenic", "Horta: Azores island-hopping in the mid-Atlantic."),
    ("LPPD", "island scenic", "Ponta Delgada: the Azores, volcanic crater lakes nearby."),
    ("EGLC", "city challenging", "London City: 5.5° steep approach into the Docklands."),
    ("KDCA", "city challenging", "Washington National: the River Visual along the Potomac."),
    ("KSAN", "city", "San Diego: steep approach over downtown rooftops."),
    ("SBRJ", "city scenic", "Rio Santos Dumont: short runway beside Sugarloaf Mountain."),
    ("VHHH", "city scenic", "Hong Kong: harbour views, Lantau peaks."),
    ("LFMN", "city beach", "Nice: runway jutting into the Mediterranean."),
    ("KEYW", "island beach", "Key West: southernmost point of the continental US."),
    ("SBFN", "island beach", "Fernando de Noronha: remote Brazilian island paradise."),
    ("VRMM", "island beach", "Malé: runway on an island, seaplanes on the lagoon."),
    ("NTAA", "island beach", "Tahiti: South Pacific lagoon arrival."),
    ("NTTB", "island beach", "Bora Bora: the airport sits on a motu in the lagoon."),
    ("FMEE", "island mountain", "La Réunion: volcanic island in the Indian Ocean."),
    ("MDPC", "beach", "Punta Cana: Caribbean beach arrival."),
    ("SCIP", "island polar", "Easter Island: the most remote airport with scheduled jet service."),
    ("FHSH", "island challenging", "St Helena: windshear-famous runway on a cliff top."),
    ("YPPH", "city", "Perth: one of the most isolated big cities on Earth."),
    ("CYVR", "mountain city", "Vancouver: mountains, ocean and city all on one approach."),
    ("ENBO", "polar scenic", "Bodø: above the Arctic Circle, Lofoten islands nearby."),
    ("ENTC", "polar scenic", "Tromsø: Northern Lights capital, fjord approach."),
    ("EGPE", "scenic", "Inverness: gateway to the Scottish Highlands."),
    ("LFKC", "island mountain", "Calvi: Corsican mountain circling approach."),
    ("LIRN", "city scenic", "Naples: Vesuvius off the wing."),
    ("UHPP", "mountain polar", "Petropavlovsk-Kamchatsky: volcanoes everywhere."),
    ("PANC", "mountain polar", "Anchorage: Denali on a clear day."),
    ("RJTT", "city", "Tokyo Haneda: Mt Fuji on the approach."),
    ("MMPR", "beach", "Puerto Vallarta: Pacific coast mountains and beaches."),
    ("TJSJ", "island", "San Juan: Caribbean hub."),
    ("NFFN", "island", "Nadi: Fiji, gateway to the South Pacific."),
    ("PHOG", "island scenic", "Maui: Haleakala on one side, the West Maui Mountains on the other."),
    ("PHTO", "island scenic", "Hilo: active volcanoes of the Big Island."),
];

pub const THEMES: &[(&str, &str)] = &[
    ("random", "Anything goes"),
    ("scenic", "Scenic approaches"),
    ("mountain", "Mountain airports"),
    ("island", "Island hopping"),
    ("challenging", "Challenging approaches"),
    ("polar", "High latitude & remote"),
    ("beach", "Beach arrivals"),
    ("city", "Big city lights"),
    ("longhaul", "Long haul"),
    ("shorthop", "Short hop"),
    ("airline", "Real airline route"),
];
const SPOT_THEMES: &[&str] = &["scenic", "mountain", "island", "challenging", "polar", "beach", "city"];

pub fn themes_json() -> Value {
    Value::Object(THEMES.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>())
}

fn rnd() -> f64 {
    rand::random::<f64>()
}
fn pick<T: Copy>(v: &[T]) -> T {
    v[((rnd() * v.len() as f64) as usize).min(v.len() - 1)]
}
fn weighted_pick<T: Copy>(items: &[T], w: impl Fn(&T) -> f64) -> T {
    let ws: Vec<f64> = items.iter().map(&w).collect();
    let mut r = rnd() * ws.iter().sum::<f64>();
    for (i, x) in ws.iter().enumerate() {
        r -= x;
        if r <= 0.0 {
            return items[i];
        }
    }
    items[items.len() - 1]
}

fn cruise_kts(ac: &Aircraft) -> f64 {
    if ac.is_jet() { ac.mach * 570.0 } else { ac.tas }
}
/// Estimated block time for a great-circle distance: filed routes run ~5% longer, and
/// climb/descent + taxi add a fixed overhead
pub fn est_hours(ac: &Aircraft, d: f64) -> f64 {
    d * 1.05 / (cruise_kts(ac) * 0.92) + if ac.is_jet() { 0.4 } else { 0.2 }
}
fn runway_ok(apt: &Airport, ac: &Aircraft, factor: f64) -> bool {
    apt.rwy.iter().any(|r| r.len >= ac.min_rwy * factor && (r.hard == 1 || !ac.is_jet()))
}
fn is_ga(ac: &Aircraft) -> bool {
    ac.kind == 'P' || ["TBM9", "C208", "CL60"].contains(&ac.icao.as_ref())
}
fn route_matches_type(r: &CityPair, ac: &Aircraft) -> bool {
    !is_ga(ac) && !ac.eq.is_empty() && r.eq.iter().any(|e| ac.eq.contains(&e.as_str()))
}

fn fits_aircraft(o: &Airport, d: &Airport, ac: &Aircraft, min_h: f64, max_h: f64) -> bool {
    let dist = geo::distance(o.pt(), d.pt());
    if dist > ac.range * 0.92 || dist < 40.0 || !runway_ok(o, ac, 1.0) || !runway_ok(d, ac, 0.8) {
        return false;
    }
    let h = est_hours(ac, dist);
    h >= min_h && h <= max_h
}

/// Default block-time window for a surprise flight (hours), unless mindur/maxdur are given
pub const DEFAULT_MIN_H: f64 = 1.0;
pub const DEFAULT_MAX_H: f64 = 3.0;

/// opts: type, theme, orig, mindur, maxdur (hours).
/// Returns { orig, dest, type, airline, fltnum, theme, theme_name, blurb }.
///
/// The aircraft comes first: the requested `type`, else a random one from the fleet. Then a
/// route is found that the aircraft flies in the duration window (default 1–3 h block). If
/// nothing fits that aircraft (e.g. a fixed origin with no suitable runway), another is drawn.
pub fn surprise(opts: &Params) -> Result<Value, String> {
    let theme = opts.get("theme").unwrap_or("random").to_lowercase();
    let theme = if THEMES.iter().any(|(k, _)| *k == theme) { theme } else { "random".into() };
    let mut opts = opts.clone();
    // Long haul keeps its own 7 h+ window; everything else defaults to 1–3 h
    if theme != "longhaul" {
        if opts.get("mindur").is_none() {
            opts.set("mindur", DEFAULT_MIN_H.to_string());
        }
        if opts.get("maxdur").is_none() {
            opts.set("maxdur", DEFAULT_MAX_H.to_string());
        }
    }
    if opts.get("type").is_some() || opts.get("acdata").is_some() {
        let ac = aircraft::resolve(&opts)?;
        return surprise_for(&opts, &theme, &ac);
    }
    let mut fleet: Vec<&'static Aircraft> = aircraft::LIST.iter().collect();
    let mut last = String::new();
    while !fleet.is_empty() {
        // every type equally likely, the pistons (as a group) a bit less so
        let ac = weighted_pick(&fleet, |a| if a.kind == 'P' { 0.2 } else { 1.0 });
        fleet.retain(|a| a.icao != ac.icao);
        match surprise_for(&opts, &theme, ac) {
            Ok(v) => return Ok(v),
            Err(e) if e.contains("Unknown") => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// A route for one given aircraft: the theme, or for "random" themes in weighted-random order
fn surprise_for(opts: &Params, theme: &str, ac: &Aircraft) -> Result<Value, String> {
    if theme != "random" {
        return surprise_theme(opts, theme, ac);
    }
    let mut pool: Vec<&str> = THEMES.iter().map(|(k, _)| *k).filter(|k| *k != "random").collect();
    let mut last = String::new();
    while !pool.is_empty() {
        let t = weighted_pick(&pool, |x| if *x == "airline" { 3.0 } else { 1.0 });
        pool.retain(|x| *x != t);
        match surprise_theme(opts, t, ac) {
            Ok(v) => return Ok(v),
            Err(e) if e.contains("Unknown") => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

struct Pair {
    o: &'static Airport,
    d: &'static Airport,
    route: Option<&'static CityPair>,
    blurb: Option<&'static str>,
}

fn surprise_theme(opts: &Params, theme: &str, ac: &Aircraft) -> Result<Value, String> {
    let db = data::db();
    let fixed_orig = match opts.get("orig") {
        Some(o) => Some(db.airport(o).ok_or_else(|| format!("Unknown airport \"{o}\""))?),
        None => None,
    };
    let mut min_h = opts.num("mindur").unwrap_or(0.0);
    let mut max_h = opts.num("maxdur").unwrap_or(20.0);
    if theme == "longhaul" {
        min_h = min_h.max(7.0);
    }
    if theme == "shorthop" {
        max_h = max_h.min(1.25);
    }
    if min_h > max_h {
        return Err(format!("No {theme} flight fits a {min_h}–{max_h} h window."));
    }
    let pair_fits = |o: &Airport, d: &Airport| fits_aircraft(o, d, ac, min_h, max_h);
    let route_of = |o: &str, d: &str| -> Option<&'static CityPair> {
        db.routes_by_orig.get(o)?.iter().map(|&i| &db.routes[i]).find(|r| r.d == d)
    };

    let mut pair: Option<Pair> = None;
    if SPOT_THEMES.contains(&theme) {
        // Spot theme: a curated spot as destination
        let spots: Vec<(&'static Airport, &'static str)> = SPOTS
            .iter()
            .filter(|s| s.1.split(' ').any(|t| t == theme))
            .filter_map(|s| db.airport(s.0).map(|a| (a, s.2)))
            .collect();
        for _ in 0..40 {
            if spots.is_empty() || pair.is_some() {
                break;
            }
            let (spot, blurb) = pick(&spots);
            let mut origins: Vec<&'static Airport> = Vec::new();
            if let Some(f) = fixed_orig {
                origins.push(f);
            } else {
                // prefer real scheduled routes into the spot
                if let Some(rs) = db.routes_by_dest.get(&spot.icao) {
                    origins.extend(rs.iter().filter_map(|&i| db.airport(&db.routes[i].o)));
                }
                if origins.is_empty() || rnd() < 0.25 {
                    origins.extend(
                        db.apt_grid.within(spot.pt(), 900.0).into_iter().map(|(i, _)| &db.airports[i])
                            .filter(|a| a.sched == 1 && a.t != "S" && a.icao != spot.icao).take(40),
                    );
                }
            }
            let ok: Vec<&'static Airport> = origins.into_iter().filter(|o| o.icao != spot.icao && pair_fits(o, spot)).collect();
            if !ok.is_empty() {
                let o = pick(&ok);
                pair = Some(Pair { o, d: spot, route: route_of(&o.icao, &spot.icao), blurb: Some(blurb) });
            }
        }
    }
    let pair = match pair {
        Some(p) => p,
        None => {
            let strict_airline = theme == "airline";
            if strict_airline && (is_ga(ac) || ac.eq.is_empty()) {
                return Err(format!("No real airline route for {}.", ac.name));
            }
            let has_active_airline = |r: &CityPair| {
                r.al.iter().any(|c| db.airlines.get(c).is_some_and(|a| a.active == 1))
            };
            let mut ok: Vec<Pair> = Vec::new();
            // Prefer (and for "airline", strictly require) routes this aircraft type actually flies.
            // Scan all routes rather than a random subset so rarer widebody types (e.g. A380) are found.
            if !is_ga(ac) && !ac.eq.is_empty() {
                let iter: Box<dyn Iterator<Item = &'static CityPair>> = match fixed_orig {
                    Some(f) => Box::new(
                        db.routes_by_orig.get(&f.icao).into_iter().flat_map(|v| v.iter().map(|&i| &db.routes[i])),
                    ),
                    None => Box::new(db.routes.iter()),
                };
                for r in iter {
                    if !route_matches_type(r, ac) {
                        continue;
                    }
                    if strict_airline && !has_active_airline(r) {
                        continue;
                    }
                    let (Some(o), Some(d)) = (db.airport(&r.o), db.airport(&r.d)) else { continue };
                    if pair_fits(o, d) {
                        ok.push(Pair { o, d, route: Some(r), blurb: None });
                    }
                }
            }
            if ok.is_empty() && !strict_airline {
                let cands: Vec<&'static CityPair> = match fixed_orig {
                    Some(f) => db.routes_by_orig.get(&f.icao).map(|v| v.iter().map(|&i| &db.routes[i]).collect()).unwrap_or_default(),
                    // random subset for speed
                    None => (0..6000).map(|_| &db.routes[((rnd() * db.routes.len() as f64) as usize).min(db.routes.len() - 1)]).collect(),
                };
                for r in cands {
                    let (Some(o), Some(d)) = (db.airport(&r.o), db.airport(&r.d)) else { continue };
                    if pair_fits(o, d) {
                        ok.push(Pair { o, d, route: Some(r), blurb: None });
                    }
                }
            }
            if ok.is_empty() {
                return Err("No suitable flight found for these constraints — try a different aircraft, theme or duration.".into());
            }
            let idx: Vec<usize> = (0..ok.len()).collect();
            let i = weighted_pick(&idx, |&i| {
                if ok[i].d.t == "L" { 2.0 } else { 1.0 }
            });
            ok.swap_remove(i)
        }
    };

    // Airline: a real, active operator of the pair only when this aircraft type actually flies it
    let mut airline = String::new();
    if let Some(r) = pair.route.filter(|r| route_matches_type(r, ac)) {
        let ops: Vec<&String> = r.al.iter().filter(|c| db.airlines.get(*c).is_some_and(|a| a.active == 1)).collect();
        if !ops.is_empty() {
            airline = pick(&ops).clone();
        }
    }
    let dist = geo::distance(pair.o.pt(), pair.d.pt());
    let fltnum = if dist > 2500.0 { (1.0 + rnd() * 98.0).floor() as i64 } else { (100.0 + rnd() * 1800.0).floor() as i64 }.to_string();
    let mut parts: Vec<String> = Vec::new();
    if let Some(al) = db.airlines.get(&airline) {
        parts.push(format!("{} operates this route for real.", al.name));
    }
    match pair.blurb {
        Some(b) => parts.push(b.into()),
        None => {
            if let Some(s) = SPOTS.iter().find(|s| s.0 == pair.d.icao || s.0 == pair.o.icao) {
                parts.push(s.2.into());
            }
        }
    }
    parts.push(format!("{} nm in the {}, about {} block.", geo::iround(dist), ac.name, geo::hmm(est_hours(ac, dist) * 3600.0)));
    let theme_name = THEMES.iter().find(|(k, _)| *k == theme).map_or("", |t| t.1);
    Ok(json!({
        "orig": pair.o.icao, "dest": pair.d.icao, "type": ac.icao, "airline": airline, "fltnum": fltnum,
        "theme": theme, "theme_name": theme_name, "blurb": parts.join(" "),
        // the block-time window this pick was made for; the server re-picks if the real plan misses it
        "min_hours": min_h, "max_hours": max_h,
    }))
}
