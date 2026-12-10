//! Aircraft performance database. Weights in kg, fuel flows in kg/h at a mid cruise weight
//! (w_ref = (OEW+MTOW)/2). Numbers are representative published figures, simplified for planning.
//!   kind: J = jet, T = turboprop, P = piston
//!   mach / tas: cruise speed (Mach for jets, TAS knots for props)
//!   ceil: max certified FL; fl_heavy / fl_light: optimum FL at MTOW / at light weight
//!   eq: OpenFlights/IATA equipment codes used to match real routes

use crate::planner::Params;
use serde::Deserialize;
use std::borrow::Cow;

pub struct Perf {
    /// average climb rate (fpm)
    pub roc: f64,
    pub clb_ff: f64,
    pub des_ff: f64,
    pub clb_cas: f64,
    pub des_cas: f64,
    pub hold_ff: f64,
    pub equip: &'static str,
    pub pbn: &'static str,
}

const JET: Perf = Perf { roc: 2300.0, clb_ff: 2.0, des_ff: 0.35, clb_cas: 290.0, des_cas: 290.0, hold_ff: 0.8, equip: "SDE1E2E3FGHIJ1RWXY/LB1", pbn: "A1B1C1D1L1O1S1" };
const TURBOPROP: Perf = Perf { roc: 1300.0, clb_ff: 1.45, des_ff: 0.5, clb_cas: 190.0, des_cas: 230.0, hold_ff: 0.75, equip: "SDE2E3FGRY/S", pbn: "B2C2D2O2S1" };
const PISTON: Perf = Perf { roc: 650.0, clb_ff: 1.35, des_ff: 0.7, clb_cas: 80.0, des_cas: 110.0, hold_ff: 0.8, equip: "SDFGY/C", pbn: "" };

#[derive(Clone)]
pub struct Aircraft {
    pub icao: Cow<'static, str>,
    pub name: Cow<'static, str>,
    pub engines: Cow<'static, str>,
    pub kind: char,
    pub wake: &'static str,
    /// cruise Mach (jets), 0 for props
    pub mach: f64,
    /// cruise TAS (props), 0 for jets
    pub tas: f64,
    pub ceil: f64,
    pub fl_heavy: f64,
    pub fl_light: f64,
    pub oew: f64,
    pub mzfw: f64,
    pub mtow: f64,
    pub mlw: f64,
    pub fuel: f64,
    pub pax: f64,
    pub cargo: f64,
    pub ff: f64,
    pub min_rwy: f64,
    pub range: f64,
    pub eq: &'static [&'static str],
}

impl Aircraft {
    pub fn is_jet(&self) -> bool {
        self.kind == 'J'
    }
    pub fn perf(&self) -> &'static Perf {
        match self.kind {
            'J' => &JET,
            'T' => &TURBOPROP,
            _ => &PISTON,
        }
    }
    pub fn w_ref(&self) -> f64 {
        (self.oew + self.mtow) / 2.0
    }
    /// kg per minute of taxi (~25% of cruise flow)
    pub fn taxi_ff(&self) -> f64 {
        crate::geo::jround(self.ff / 60.0 * 0.25).max(1.0)
    }
    pub fn pax_wt(&self) -> f64 {
        if self.kind == 'P' { 80.0 } else { 84.0 }
    }
    pub fn bag_wt(&self) -> f64 {
        // light GA pistons carry a small bag; piston airliners (DC-3) carry airline-style bags
        if self.kind == 'P' && self.pax <= 10.0 { 5.0 } else { 20.0 }
    }
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            'J' => "jet",
            'T' => "turboprop",
            _ => "piston",
        }
    }
}

macro_rules! jet {
    ($icao:expr, $name:expr, $eng:expr, $wake:expr, mach $mach:expr, $ceil:expr, $flh:expr, $fll:expr, $oew:expr, $mzfw:expr, $mtow:expr, $mlw:expr, $fuel:expr, $pax:expr, $cargo:expr, $ff:expr, $rwy:expr, $range:expr, $eq:expr) => {
        Aircraft { icao: Cow::Borrowed($icao), name: Cow::Borrowed($name), engines: Cow::Borrowed($eng), kind: 'J', wake: $wake, mach: $mach, tas: 0.0, ceil: $ceil as f64, fl_heavy: $flh as f64, fl_light: $fll as f64, oew: $oew as f64, mzfw: $mzfw as f64, mtow: $mtow as f64, mlw: $mlw as f64, fuel: $fuel as f64, pax: $pax as f64, cargo: $cargo as f64, ff: $ff as f64, min_rwy: $rwy as f64, range: $range as f64, eq: $eq }
    };
}
macro_rules! prop {
    ($icao:expr, $name:expr, $eng:expr, $kind:expr, $wake:expr, tas $tas:expr, $ceil:expr, $flh:expr, $fll:expr, $oew:expr, $mzfw:expr, $mtow:expr, $mlw:expr, $fuel:expr, $pax:expr, $cargo:expr, $ff:expr, $rwy:expr, $range:expr, $eq:expr) => {
        Aircraft { icao: Cow::Borrowed($icao), name: Cow::Borrowed($name), engines: Cow::Borrowed($eng), kind: $kind, wake: $wake, mach: 0.0, tas: $tas as f64, ceil: $ceil as f64, fl_heavy: $flh as f64, fl_light: $fll as f64, oew: $oew as f64, mzfw: $mzfw as f64, mtow: $mtow as f64, mlw: $mlw as f64, fuel: $fuel as f64, pax: $pax as f64, cargo: $cargo as f64, ff: $ff as f64, min_rwy: $rwy as f64, range: $range as f64, eq: $eq }
    };
}

//                icao    name                          engines                wake  speed       ceil heavy light  oew     mzfw    mtow    mlw     fuel    pax  cargo  ff     rwy    range eq
pub static LIST: &[Aircraft] = &[
    // ---- Narrow-body jets ----
    jet!("A319", "Airbus A319-100", "CFM56-5B6", "M", mach 0.78, 390, 330, 390, 40800, 58500, 75500, 62500, 18700, 144, 3000, 2350, 6000, 3700, &["319", "31N"]),
    jet!("A320", "Airbus A320-200", "CFM56-5B4", "M", mach 0.78, 390, 330, 380, 42600, 62500, 78000, 66000, 18700, 180, 3500, 2450, 6900, 3300, &["320"]),
    jet!("A20N", "Airbus A320neo", "CFM LEAP-1A26", "M", mach 0.78, 398, 340, 390, 44300, 64300, 79000, 67400, 19000, 180, 3500, 2150, 6500, 3400, &["32N", "320"]),
    jet!("A321", "Airbus A321-200", "IAE V2533-A5", "M", mach 0.78, 391, 320, 370, 50100, 73000, 93500, 77800, 18700, 220, 4000, 2850, 7600, 3000, &["321"]),
    jet!("A21N", "Airbus A321neo", "PW1133G-JM", "M", mach 0.78, 398, 330, 380, 50500, 75600, 97000, 79200, 20800, 220, 4000, 2500, 7500, 3900, &["32Q", "321"]),
    jet!("B738", "Boeing 737-800", "CFM56-7B26", "M", mach 0.785, 410, 340, 390, 41400, 62700, 79000, 66300, 20800, 189, 3500, 2450, 7200, 2900, &["738", "73H", "73W"]),
    jet!("B38M", "Boeing 737 MAX 8", "CFM LEAP-1B27", "M", mach 0.785, 410, 340, 390, 45100, 65900, 82200, 69300, 20700, 189, 3500, 2150, 7000, 3500, &["7M8", "738"]),
    jet!("B752", "Boeing 757-200", "RB211-535E4", "M", mach 0.80, 420, 330, 390, 58400, 84400, 115680, 89800, 33800, 200, 5000, 3300, 7000, 3900, &["752", "757", "75W"]),
    // ---- Regional ----
    jet!("E175", "Embraer E175", "GE CF34-8E5", "M", mach 0.75, 410, 330, 370, 21800, 31700, 38790, 34000, 9400, 76, 1500, 1500, 6000, 2000, &["E75", "E70", "ERJ"]),
    jet!("E190", "Embraer E190", "GE CF34-10E", "M", mach 0.78, 410, 330, 370, 27900, 40800, 51800, 44000, 12900, 100, 2000, 1850, 6500, 2400, &["E90", "E95", "ERJ"]),
    jet!("CRJ9", "Bombardier CRJ900", "GE CF34-8C5", "M", mach 0.78, 410, 330, 370, 21800, 32000, 38330, 34065, 8800, 76, 1200, 1550, 6200, 1500, &["CR9", "CRJ"]),
    prop!("AT76", "ATR 72-600", "PW127M", 'T', "M", tas 275, 250, 170, 230, 13500, 21000, 23000, 22350, 5000, 70, 800, 700, 4500, 800, &["AT7", "ATR", "AT5"]),
    prop!("DH8D", "De Havilland Dash 8-400", "PW150A", 'T', "M", tas 350, 270, 210, 250, 17800, 25850, 29260, 28010, 5300, 78, 900, 1000, 5000, 1000, &["DH4", "DH8"]),
    // ---- Wide-body ----
    jet!("B763", "Boeing 767-300ER", "GE CF6-80C2B6F", "H", mach 0.80, 431, 310, 390, 90000, 133800, 186900, 145100, 73400, 260, 12000, 5300, 8500, 5900, &["763", "767"]),
    jet!("B788", "Boeing 787-8", "GEnx-1B70", "H", mach 0.85, 430, 330, 410, 119950, 161000, 227900, 172400, 101300, 242, 12000, 5100, 8500, 7300, &["788"]),
    jet!("B789", "Boeing 787-9", "Trent 1000-J", "H", mach 0.85, 430, 320, 410, 128850, 181400, 254000, 192800, 101300, 290, 16000, 5600, 9000, 7500, &["789"]),
    jet!("B77W", "Boeing 777-300ER", "GE90-115B", "H", mach 0.84, 431, 300, 390, 168000, 237700, 351500, 251300, 145500, 396, 20000, 7600, 10000, 7300, &["77W", "777"]),
    jet!("B748", "Boeing 747-8I", "GEnx-2B67", "H", mach 0.855, 431, 300, 380, 220100, 295300, 447700, 312100, 193000, 410, 25000, 10500, 10500, 7700, &["748", "744", "747"]),
    jet!("A332", "Airbus A330-200", "Trent 772B", "H", mach 0.82, 410, 320, 390, 120600, 170000, 242000, 182000, 109200, 247, 14000, 5800, 8500, 6700, &["332", "330"]),
    jet!("A339", "Airbus A330-900neo", "Trent 7000-72", "H", mach 0.82, 410, 320, 400, 135000, 181000, 251000, 191000, 109000, 287, 14000, 5400, 9000, 7000, &["339", "333", "330"]),
    jet!("A359", "Airbus A350-900", "Trent XWB-84", "H", mach 0.85, 431, 320, 410, 142400, 195700, 280000, 207000, 110500, 315, 16000, 5900, 9000, 8000, &["359", "350"]),
    jet!("A388", "Airbus A380-800", "Trent 972", "J", mach 0.85, 431, 310, 390, 277100, 373000, 575000, 394000, 254000, 517, 20000, 11500, 10000, 8000, &["388", "380"]),
    // ---- Business / GA ----
    jet!("CL60", "Bombardier Challenger 650", "GE CF34-3B", "M", mach 0.80, 410, 370, 410, 12300, 14515, 21863, 17237, 9070, 10, 500, 1100, 5800, 3800, &[]),
    prop!("TBM9", "Daher TBM 940", "PT6A-66D", 'T', "L", tas 320, 310, 260, 310, 2100, 2736, 3354, 3186, 880, 5, 100, 190, 2600, 1500, &[]),
    prop!("C208", "Cessna 208B Grand Caravan", "PT6A-140", 'T', "L", tas 180, 120, 90, 120, 2300, 3600, 3995, 3950, 1000, 9, 300, 170, 2200, 900, &["CN1"]),
    prop!("C172", "Cessna 172S Skyhawk", "Lycoming IO-360-L2A", 'P', "L", tas 120, 95, 55, 85, 770, 1100, 1157, 1157, 145, 3, 40, 30, 1700, 550, &[]),
    prop!("BE33", "Beechcraft F33A Bonanza", "Continental IO-520-BB", 'P', "L", tas 165, 175, 75, 105, 950, 1480, 1542, 1542, 200, 4, 60, 38, 1900, 780, &[]),
    prop!("BE35", "Beechcraft V35B Bonanza", "Continental IO-520-BB", 'P', "L", tas 170, 175, 75, 105, 930, 1480, 1542, 1542, 200, 4, 60, 38, 1900, 820, &[]),
    prop!("BE36", "Beechcraft G36 Bonanza", "Continental IO-550-B", 'P', "L", tas 175, 185, 75, 105, 1180, 1590, 1656, 1656, 200, 5, 100, 41, 2000, 800, &[]),
    prop!("BE55", "Beechcraft Baron 55", "2x Continental IO-470-L", 'P', "L", tas 190, 195, 85, 115, 1450, 2180, 2313, 2313, 370, 5, 80, 71, 2200, 900, &[]),
    prop!("BE58", "Beechcraft G58 Baron", "2x Continental IO-550-C", 'P', "L", tas 200, 205, 85, 115, 1770, 2360, 2495, 2450, 530, 5, 120, 85, 2300, 1200, &[]),
    // ---- Vintage ----
    // Unpressurised: ceiling capped at FL120 (no passenger oxygen), not the 23,200 ft service ceiling
    prop!("DC3", "Douglas DC-3", "2x P&W R-1830-92 Twin Wasp", 'P', "M", tas 155, 120, 80, 100, 7650, 10900, 11431, 11068, 2240, 28, 500, 260, 3500, 1100, &[]),
];

const ALIASES: &[(&str, &str)] = &[
    ("B737", "B738"), ("B777", "B77W"), ("B787", "B789"), ("A350", "A359"), ("A380", "A388"), ("A330", "A332"),
    ("B747", "B748"), ("ATR72", "AT76"), ("Q400", "DH8D"), ("B739", "B738"), ("A21", "A321"), ("C17", "C172"),
    ("F33", "BE33"), ("V35", "BE35"), ("A36", "BE36"), ("G36", "BE36"), ("BONANZA", "BE36"),
    ("B55", "BE55"), ("G58", "BE58"), ("BARON", "BE58"),
    ("DC-3", "DC3"), ("C47", "DC3"), ("C-47", "DC3"), ("DAKOTA", "DC3"),
];

pub fn get(code: &str) -> Option<&'static Aircraft> {
    let code = code.trim().to_uppercase();
    if code.is_empty() {
        return None;
    }
    let code = ALIASES.iter().find(|(a, _)| *a == code).map(|(_, b)| b.to_string()).unwrap_or(code);
    LIST.iter().find(|a| a.icao == code)
}

/// The aircraft a request asks for: a pilot's own aircraft from `acdata` (see [`from_acdata`]),
/// else the built-in `type` (default A20N).
pub fn resolve(p: &Params) -> Result<Cow<'static, Aircraft>, String> {
    if let Some(json) = p.get("acdata") {
        let data: AcData = serde_json::from_str(json).map_err(|e| format!("Invalid acdata: {e}"))?;
        return from_acdata(&data).map(Cow::Owned);
    }
    let code = p.get("type").unwrap_or("A20N");
    get(code)
        .map(Cow::Borrowed)
        .ok_or_else(|| format!("Unknown aircraft type \"{code}\". See /api/aircraft for the list."))
}

/// A pilot's own aircraft, in the GA units freeflight's aircraft manager stores
/// (knots, US gal/h, US gal, lb, ft): the `acdata` request parameter, as JSON.
#[derive(Deserialize, Default)]
pub struct AcData {
    #[serde(default)]
    pub icao_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub registration: Option<String>,
    pub cruise_tas_kt: Option<f64>,
    pub cruise_fuel_gph: Option<f64>,
    pub fuel_capacity_gal: Option<f64>,
    pub max_gross_weight_lb: Option<f64>,
    /// Highest altitude in its cruise table, if it has one.
    #[serde(default)]
    pub max_cruise_altitude_ft: Option<f64>,
}

const KG_PER_LB: f64 = 0.453_592;
/// 100LL avgas ≈ 0.72 kg/L; Jet A ≈ 0.80 kg/L
const AVGAS_KG_PER_GAL: f64 = 2.72;
const JET_KG_PER_GAL: f64 = 3.03;

/// Builds a dispatch aircraft from a pilot's own figures. Cruise speed, fuel flow and fuel
/// capacity are required; a matching built-in type (by ICAO code) supplies what the POH
/// record doesn't carry (empty weight ratio, seats, runway, engines), else light-piston
/// defaults are used. Engine class follows the built-in type, else piston.
pub fn from_acdata(d: &AcData) -> Result<Aircraft, String> {
    let label = d.registration.as_deref().or(d.name.as_deref()).unwrap_or("this aircraft").to_string();
    let missing = |what: &str| format!("{label} has no {what} on record. Add it in the Aircraft tab to dispatch with it.");
    let tas = d.cruise_tas_kt.filter(|v| *v > 0.0).ok_or_else(|| missing("cruise TAS"))?;
    let gph = d.cruise_fuel_gph.filter(|v| *v > 0.0).ok_or_else(|| missing("cruise fuel flow"))?;
    let cap_gal = d.fuel_capacity_gal.filter(|v| *v > 0.0).ok_or_else(|| missing("fuel capacity"))?;

    let icao = d.icao_type.as_deref().map(|s| s.trim().to_uppercase()).filter(|s| !s.is_empty());
    let base = icao.as_deref().and_then(get).filter(|b| !b.is_jet());
    let kind = base.map_or('P', |b| b.kind);
    let kg_per_gal = if kind == 'P' { AVGAS_KG_PER_GAL } else { JET_KG_PER_GAL };
    let ff = gph * kg_per_gal;
    let fuel = cap_gal * kg_per_gal;

    // Weights: max gross from the record; empty weight by the base type's ratio (a C172 is
    // ~2/3 empty at max gross) since the aircraft manager doesn't store one.
    let mtow = d
        .max_gross_weight_lb
        .filter(|v| *v > 0.0)
        .map(|lb| lb * KG_PER_LB)
        .or(base.map(|b| b.mtow))
        .ok_or_else(|| missing("max gross weight"))?;
    let oew = mtow * base.map_or(0.66, |b| b.oew / b.mtow);
    let mzfw = mtow * base.map_or(0.95, |b| b.mzfw / b.mtow);

    // Ceiling: its cruise table's top if it has one, else the base type's, else FL125.
    let ceil = d
        .max_cruise_altitude_ft
        .filter(|v| *v > 0.0)
        .map(|ft| (ft / 100.0).round())
        .or(base.map(|b| b.ceil))
        .unwrap_or(125.0);
    let (fl_heavy, fl_light) = match base {
        Some(b) => (b.fl_heavy.min(ceil), b.fl_light.min(ceil)),
        None => ((ceil * 0.6).round(), (ceil * 0.9).round()),
    };
    // Still-air range on the tanks, less a 45-minute reserve.
    let range = ((fuel / ff - 0.75).max(0.0) * tas).round();

    let type_name = d.name.clone().filter(|s| !s.trim().is_empty()).or(base.map(|b| b.name.to_string()));
    let name = match (&d.registration, type_name) {
        (Some(r), Some(n)) if !r.trim().is_empty() => format!("{} ({n})", r.trim().to_uppercase()),
        (Some(r), None) if !r.trim().is_empty() => r.trim().to_uppercase(),
        (_, Some(n)) => n,
        _ => "Custom aircraft".into(),
    };

    Ok(Aircraft {
        icao: Cow::Owned(icao.unwrap_or_else(|| "ZZZZ".into())),
        name: Cow::Owned(name),
        engines: base.map_or(Cow::Borrowed(""), |b| b.engines.clone()),
        kind,
        wake: "L",
        mach: 0.0,
        tas,
        ceil,
        fl_heavy,
        fl_light,
        oew,
        mzfw,
        mtow,
        mlw: mtow,
        fuel,
        pax: base.map_or(3.0, |b| b.pax),
        cargo: base.map_or(40.0, |b| b.cargo),
        ff,
        min_rwy: base.map_or(2000.0, |b| b.min_rwy),
        range,
        eq: &[],
    })
}
