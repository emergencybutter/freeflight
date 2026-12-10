//! Spherical-earth navigation helpers. Distances in nautical miles, angles in degrees.

pub const R_NM: f64 = 3440.065;
const D2R: f64 = std::f64::consts::PI / 180.0;
const R2D: f64 = 180.0 / std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub lat: f64,
    pub lon: f64,
}

pub fn pt(lat: f64, lon: f64) -> Pt {
    Pt { lat, lon }
}

/// JavaScript-style Math.round (half rounds towards +infinity).
pub fn jround(x: f64) -> f64 {
    (x + 0.5).floor()
}
pub fn iround(x: f64) -> i64 {
    if x.is_finite() { jround(x) as i64 } else { 0 }
}

pub fn norm360(a: f64) -> f64 {
    ((a % 360.0) + 360.0) % 360.0
}
pub fn norm180(a: f64) -> f64 {
    let a = norm360(a);
    if a > 180.0 { a - 360.0 } else { a }
}

pub fn distance(a: Pt, b: Pt) -> f64 {
    let (p1, p2) = (a.lat * D2R, b.lat * D2R);
    let (dp, dl) = (p2 - p1, (b.lon - a.lon) * D2R);
    let h = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R_NM * h.sqrt().min(1.0).asin()
}

pub fn bearing(a: Pt, b: Pt) -> f64 {
    let (p1, p2, dl) = (a.lat * D2R, b.lat * D2R, (b.lon - a.lon) * D2R);
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    norm360(y.atan2(x) * R2D)
}

/// Point at fraction f along the great circle a->b
pub fn intermediate(a: Pt, b: Pt, f: f64) -> Pt {
    let d = distance(a, b) / R_NM;
    if d < 1e-9 {
        return a;
    }
    let ka = ((1.0 - f) * d).sin() / d.sin();
    let kb = (f * d).sin() / d.sin();
    let (p1, l1, p2, l2) = (a.lat * D2R, a.lon * D2R, b.lat * D2R, b.lon * D2R);
    let x = ka * p1.cos() * l1.cos() + kb * p2.cos() * l2.cos();
    let y = ka * p1.cos() * l1.sin() + kb * p2.cos() * l2.sin();
    let z = ka * p1.sin() + kb * p2.sin();
    pt(z.atan2(x.hypot(y)) * R2D, y.atan2(x) * R2D)
}

#[allow(dead_code)]
pub fn destination(a: Pt, brg: f64, dist_nm: f64) -> Pt {
    let (d, t, p1, l1) = (dist_nm / R_NM, brg * D2R, a.lat * D2R, a.lon * D2R);
    let p2 = (p1.sin() * d.cos() + p1.cos() * d.sin() * t.cos()).asin();
    let l2 = l1 + (t.sin() * d.sin() * p1.cos()).atan2(d.cos() - p1.sin() * p2.sin());
    pt(p2 * R2D, norm180(l2 * R2D))
}

/// Signed cross-track distance of p from great circle a->b (nm), and along-track distance.
pub fn cross_along(a: Pt, b: Pt, p: Pt) -> (f64, f64) {
    let d13 = distance(a, p) / R_NM;
    let (t13, t12) = (bearing(a, p) * D2R, bearing(a, b) * D2R);
    let xt = (d13.sin() * (t13 - t12).sin()).asin();
    let at = (d13.cos() / xt.cos()).clamp(-1.0, 1.0).acos();
    let sign = if (t13 - t12).cos() < 0.0 { -1.0 } else { 1.0 };
    (xt * R_NM, sign * at * R_NM)
}

/// Latitude where great circle a->b crosses meridian `lon` (None if it doesn't)
pub fn lat_at_lon(a: Pt, b: Pt, lon: f64) -> Option<f64> {
    let (p1, p2, l1, l2, l) = (a.lat * D2R, b.lat * D2R, a.lon * D2R, b.lon * D2R, lon * D2R);
    let den = p1.cos() * p2.cos() * (l1 - l2).sin();
    if den.abs() < 1e-12 {
        return None;
    }
    Some(((p1.sin() * p2.cos() * (l - l2).sin() - p2.sin() * p1.cos() * (l - l1).sin()) / den).atan() * R2D)
}

pub struct Tri {
    pub hdg: f64,
    pub gs: f64,
    pub comp: f64,
}

/// Wind triangle: heading & groundspeed for a course flown at TAS with wind FROM wdir at wspd
pub fn wind_triangle(course: f64, tas: f64, wdir: f64, wspd: f64) -> Tri {
    if wspd == 0.0 || tas == 0.0 {
        return Tri { hdg: course, gs: tas, comp: 0.0 };
    }
    let wa = (wdir - course) * D2R;
    let swc = (wspd / tas) * wa.sin();
    if swc.abs() >= 1.0 {
        return Tri { hdg: course, gs: (tas - wspd).max(30.0), comp: -wspd };
    }
    let wca = swc.asin();
    let gs = tas * wca.cos() - wspd * wa.cos();
    Tri { hdg: norm360(course + wca * R2D), gs, comp: gs - tas }
}

/// Headwind / crosswind components for a runway
pub fn wind_components(rwy_hdg: f64, wdir: f64, wspd: f64) -> (f64, f64) {
    let a = (wdir - rwy_hdg) * D2R;
    (wspd * a.cos(), wspd * a.sin())
}

// ---- Atmosphere (ISA) ----
pub fn isa_temp(ft: f64) -> f64 {
    if ft < 36089.0 { 15.0 - 1.98 * ft / 1000.0 } else { -56.5 }
}
/// Static pressure in hPa
pub fn pressure_at(ft: f64) -> f64 {
    if ft < 36089.0 {
        1013.25 * (1.0 - 6.8756e-6 * ft).powf(5.2559)
    } else {
        226.32 * (-(ft - 36089.0) / 20806.0).exp()
    }
}
/// Speed of sound in knots
pub fn speed_of_sound(temp_c: f64) -> f64 {
    38.967854 * (temp_c + 273.15).sqrt()
}
pub fn mach_to_tas(mach: f64, temp_c: f64) -> f64 {
    mach * speed_of_sound(temp_c)
}
/// Compressible CAS -> (TAS, Mach)
pub fn cas_to_tas(cas: f64, ft: f64, temp_c: f64) -> (f64, f64) {
    let (p0, a0, p) = (1013.25, 661.4786, pressure_at(ft));
    let qc = p0 * ((1.0 + 0.2 * (cas / a0).powi(2)).powf(3.5) - 1.0);
    let mach = (5.0 * ((qc / p + 1.0).powf(1.0 / 3.5) - 1.0)).sqrt();
    (mach_to_tas(mach, temp_c), mach)
}
pub fn tas_to_cas(tas: f64, ft: f64, temp_c: f64) -> f64 {
    let mach = tas / speed_of_sound(temp_c);
    let (p, p0, a0) = (pressure_at(ft), 1013.25, 661.4786);
    let qc = p * ((1.0 + 0.2 * mach * mach).powf(3.5) - 1.0);
    a0 * (5.0 * ((qc / p0 + 1.0).powf(1.0 / 3.5) - 1.0)).sqrt()
}

// ---- Formatting ----
/// ICAO field 15 coordinate in the 7-character form, e.g. "50N030W"
pub fn icao_coord(lat: f64, lon: f64) -> String {
    let la = jround(lat.abs()) as i64;
    let lo = jround(lon.abs()) as i64;
    format!("{:02}{}{:03}{}", la, if lat >= 0.0 { 'N' } else { 'S' }, lo, if lon >= 0.0 { 'E' } else { 'W' })
}

pub fn parse_icao_coord(s: &str) -> Option<Pt> {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<f64> {
        let sub = s.get(r)?;
        if sub.bytes().all(|c| c.is_ascii_digit()) { sub.parse().ok() } else { None }
    };
    // DD[MM](N|S)DDD[MM](E|W)
    for (lat_min, lon_min) in [(false, false), (true, false), (false, true), (true, true)] {
        let la_len = if lat_min { 4 } else { 2 };
        let lo_len = if lon_min { 5 } else { 3 };
        if b.len() != la_len + 1 + lo_len + 1 {
            continue;
        }
        let hs = b[la_len] as char;
        let he = b[la_len + 1 + lo_len] as char;
        if !matches!(hs, 'N' | 'S') || !matches!(he, 'E' | 'W') {
            continue;
        }
        let mut lat = digits(0..2)?;
        if lat_min {
            lat += digits(2..4)? / 60.0;
        }
        let o = la_len + 1;
        let mut lon = digits(o..o + 3)?;
        if lon_min {
            lon += digits(o + 3..o + 5)? / 60.0;
        }
        return Some(pt(if hs == 'S' { -lat } else { lat }, if he == 'W' { -lon } else { lon }));
    }
    // ARINC 424 "5030N" = 50N 030W (N=N/W, E=N/E, S=S/E, W=S/W)
    if b.len() == 5 && b[..4].iter().all(u8::is_ascii_digit) {
        let (la, lo) = (digits(0..2)?, digits(2..4)?);
        let q = match b[4] {
            b'N' => (1.0, -1.0),
            b'E' => (1.0, 1.0),
            b'S' => (-1.0, 1.0),
            b'W' => (-1.0, -1.0),
            _ => return None,
        };
        return Some(pt(la * q.0, lo * q.1));
    }
    None
}

/// "HHMM" from seconds
pub fn hhmm(sec: f64) -> String {
    let m = iround(sec / 60.0);
    format!("{:02}{:02}", m.div_euclid(60), m.rem_euclid(60))
}
/// "H:MM" from seconds
pub fn hmm(sec: f64) -> String {
    let m = iround(sec / 60.0);
    format!("{}:{:02}", m.div_euclid(60), m.rem_euclid(60))
}
