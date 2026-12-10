//! Live weather: METAR/TAF (aviationweather.gov) and winds/temperatures aloft (Open-Meteo).
use crate::geo::{self, Pt};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder().user_agent("brief-dispatcher/1.0").build().expect("http client")
});

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Value)>>> = LazyLock::new(Default::default);

fn cache_get(key: &str) -> Option<Value> {
    let c = CACHE.lock().unwrap();
    c.get(key).filter(|(exp, _)| *exp > Instant::now()).map(|(_, v)| v.clone())
}
fn cache_put(key: &str, ttl: Duration, v: &Value) {
    let mut c = CACHE.lock().unwrap();
    c.retain(|_, (exp, _)| *exp > Instant::now());
    c.insert(key.to_string(), (Instant::now() + ttl, v.clone()));
}

pub async fn get_json(url: &str, timeout_ms: u64) -> Result<Value, String> {
    let res = HTTP.get(url).timeout(Duration::from_millis(timeout_ms)).send().await.map_err(|e| short_err(&e))?;
    if !res.status().is_success() {
        return Err(format!("HTTP {} for {}", res.status().as_u16(), url.split('?').next().unwrap_or(url)));
    }
    let text = res.text().await.map_err(|e| short_err(&e))?;
    if text.trim().is_empty() {
        return Ok(Value::Array(vec![]));
    }
    serde_json::from_str(&text).map_err(|e| format!("bad JSON: {e}"))
}

pub fn short_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "request timed out".into()
    } else if e.is_connect() {
        "connection failed".into()
    } else {
        e.to_string()
    }
}

async fn cached_json(url: &str, ttl: Duration, timeouts: &[u64]) -> Result<Value, String> {
    if let Some(v) = cache_get(url) {
        return Ok(v);
    }
    let mut last = String::new();
    for &t in timeouts {
        match get_json(url, t).await {
            Ok(v) => {
                cache_put(url, ttl, &v);
                return Ok(v);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

// ---------- METAR / TAF ----------
#[derive(Clone, Debug, Default)]
pub struct Wind {
    /// None for variable winds
    pub dir: Option<f64>,
    pub spd: f64,
    pub gust: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub metar: Option<String>,
    pub taf: Option<String>,
    pub wind: Option<Wind>,
    pub flt_cat: String,
    pub error: Option<String>,
}

pub async fn metar_taf(icaos: &[String]) -> HashMap<String, Report> {
    let mut ids: Vec<String> = Vec::new();
    for i in icaos {
        if !i.is_empty() && !ids.contains(i) {
            ids.push(i.clone());
        }
    }
    let mut out: HashMap<String, Report> = ids.iter().map(|i| (i.clone(), Report::default())).collect();
    if ids.is_empty() {
        return out;
    }
    let list = ids.join(",");
    let metar_url = format!("https://aviationweather.gov/api/data/metar?ids={list}&format=json");
    let taf_url = format!("https://aviationweather.gov/api/data/taf?ids={list}&format=json");
    let (mr, tr) = tokio::join!(
        cached_json(&metar_url, Duration::from_secs(600), &[20000]),
        cached_json(&taf_url, Duration::from_secs(1200), &[20000]),
    );
    match mr {
        Ok(Value::Array(metars)) => {
            for m in metars {
                let Some(id) = m["icaoId"].as_str() else { continue };
                let Some(r) = out.get_mut(id) else { continue };
                if r.metar.is_some() {
                    continue;
                }
                r.metar = m["rawOb"].as_str().map(String::from);
                r.wind = Some(Wind {
                    dir: m["wdir"].as_f64(), // "VRB" -> None
                    spd: m["wspd"].as_f64().unwrap_or(0.0),
                    gust: m["wgst"].as_f64().unwrap_or(0.0),
                });
                r.flt_cat = m["fltCat"].as_str().unwrap_or("").to_string();
            }
        }
        Ok(_) => {}
        Err(e) => {
            for r in out.values_mut() {
                r.error = Some(e.clone());
            }
        }
    }
    if let Ok(Value::Array(tafs)) = tr {
        for t in tafs {
            let Some(id) = t["icaoId"].as_str() else { continue };
            if let Some(r) = out.get_mut(id) {
                if r.taf.is_none() {
                    r.taf = t["rawTAF"].as_str().map(String::from);
                }
            }
        }
    }
    out
}

// ---------- Winds & temperatures aloft (Open-Meteo GFS/ECMWF blend) ----------
const LEVELS: [u32; 8] = [850, 700, 500, 400, 300, 250, 200, 150]; // hPa

#[derive(Clone, Copy)]
struct LevelData {
    u: f64,
    v: f64,
    t: f64,
}

pub struct Wx {
    pub dir: f64,
    pub spd: f64,
    pub temp: f64,
}

/// Forecast grid: [location][hour][level] -> Option<LevelData>
pub struct WindsAloft {
    pub live: bool,
    pub source: String,
    pub error: Option<String>,
    t0: f64,
    grid: Vec<Vec<[Option<LevelData>; 8]>>,
}

impl WindsAloft {
    fn isa(error: Option<String>) -> Self {
        WindsAloft { live: false, source: "ISA / no wind (forecast unavailable)".into(), error, t0: 0.0, grid: vec![] }
    }

    pub fn sample(&self, i: usize, ft: f64, epoch: f64) -> Wx {
        let isa = Wx { dir: 0.0, spd: 0.0, temp: geo::isa_temp(ft) };
        let Some(loc) = self.grid.get(i) else { return isa };
        if loc.is_empty() {
            return isa;
        }
        let hi = (((epoch - self.t0) / 3600.0).round().max(0.0) as usize).min(loc.len() - 1);
        let p = geo::pressure_at(ft);
        // bracket pressure levels (levels are descending in pressure)
        let mut lo = 0;
        while lo < LEVELS.len() - 2 && LEVELS[lo + 1] as f64 > p {
            lo += 1;
        }
        let (pa, pb) = (LEVELS[lo] as f64, LEVELS[lo + 1] as f64);
        let f = ((pa.ln() - p.ln()) / (pa.ln() - pb.ln())).clamp(-0.5, 1.5);
        let (Some(a), Some(b)) = (loc[hi][lo], loc[hi][lo + 1]) else { return isa };
        let u = a.u + (b.u - a.u) * f;
        let v = a.v + (b.v - a.v) * f;
        let mut temp = a.t + (b.t - a.t) * f;
        if ft > 36089.0 && temp > -40.0 {
            temp = temp.min(-45.0); // guard extrapolation
        }
        Wx { dir: geo::norm360((-u).atan2(-v).to_degrees()), spd: u.hypot(v), temp }
    }
}

/// Forecast for `points` over the window [start, end] (epoch seconds).
pub async fn winds_aloft(points: &[Pt], mut start: f64, mut end: f64) -> WindsAloft {
    if points.is_empty() {
        return WindsAloft::isa(None);
    }
    let now = chrono::Utc::now().timestamp() as f64;
    // Outside the forecast horizon: use current conditions
    if start < now - 6.0 * 3600.0 || start > now + 14.0 * 86400.0 {
        end = now + (end - start);
        start = now;
    }
    let fmt = |s: f64| {
        let h = (s / 3600.0).floor() as i64 * 3600;
        chrono::DateTime::from_timestamp(h, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M").to_string()
    };
    let mut vars = Vec::new();
    for l in LEVELS {
        vars.push(format!("wind_speed_{l}hPa,wind_direction_{l}hPa,temperature_{l}hPa"));
    }
    let lat: Vec<String> = points.iter().map(|p| format!("{:.2}", p.lat)).collect();
    let lon: Vec<String> = points.iter().map(|p| format!("{:.2}", p.lon)).collect();
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&hourly={}&wind_speed_unit=kn&timezone=GMT&start_hour={}&end_hour={}",
        lat.join(","), lon.join(","), vars.join(","), fmt(start), fmt(end + 3600.0)
    );
    let data = match cached_json(&url, Duration::from_secs(1800), &[20000, 25000]).await {
        Ok(d) => d,
        Err(e) => return WindsAloft::isa(Some(e)),
    };
    let locs: Vec<Value> = match data {
        Value::Array(a) => a,
        v => vec![v],
    };
    if locs.len() != points.len() || !locs[0]["hourly"].is_object() {
        return WindsAloft::isa(Some("unexpected forecast response".into()));
    }
    let t0 = locs[0]["hourly"]["time"][0]
        .as_str()
        .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").ok())
        .map(|t| t.and_utc().timestamp() as f64)
        .unwrap_or(start);
    let mut grid = Vec::with_capacity(locs.len());
    for loc in &locs {
        let h = &loc["hourly"];
        let n = h["time"].as_array().map_or(0, |a| a.len());
        let mut hours = Vec::with_capacity(n);
        for hi in 0..n {
            let mut lv = [None; 8];
            for (li, l) in LEVELS.iter().enumerate() {
                let s = h[format!("wind_speed_{l}hPa")][hi].as_f64();
                let d = h[format!("wind_direction_{l}hPa")][hi].as_f64();
                let t = h[format!("temperature_{l}hPa")][hi].as_f64();
                if let (Some(s), Some(d), Some(t)) = (s, d, t) {
                    let r = d.to_radians();
                    lv[li] = Some(LevelData { u: -s * r.sin(), v: -s * r.cos(), t });
                }
            }
            hours.push(lv);
        }
        grid.push(hours);
    }
    WindsAloft { live: true, source: "Open-Meteo GFS/ECMWF forecast".into(), error: None, t0, grid }
}
