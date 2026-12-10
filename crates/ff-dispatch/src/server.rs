//! HTTP API: SimBrief-style endpoints under `<prefix>/api/*`, plus `<prefix>/docs/API.md`.
//! Cross-origin policy is the host's (ff-api's CORS layer), not set here.
use crate::planner::{self, Params, PlanError};
use crate::{aircraft, data, efb, formats, fun, store};
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use axum::Router;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

static OFP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/api/ofp/([A-Za-z0-9_]+?)(\.xml|\.json)?(?:/(text|pln|fms|route\.txt|fpl|efb))?$").unwrap());
static AIRPORT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/api/airport/([A-Za-z0-9]{3,4})$").unwrap());

const JSON_T: &str = "application/json; charset=utf-8";
const XML_T: &str = "application/xml; charset=utf-8";
const TEXT_T: &str = "text/plain; charset=utf-8";

struct AppError {
    status: u16,
    msg: String,
}
impl AppError {
    fn new(status: u16, msg: impl Into<String>) -> Self {
        AppError { status, msg: msg.into() }
    }
}
impl From<PlanError> for AppError {
    fn from(e: PlanError) -> Self {
        AppError::new(400, e.0)
    }
}

fn send(status: u16, body: impl Into<Body>, ctype: &str, extra: &[(&str, String)]) -> Response {
    let mut res = Response::new(body.into());
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(ctype).unwrap());
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for (k, v) in extra {
        if let (Ok(k), Ok(v)) = (header::HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            h.insert(k, v);
        }
    }
    res
}

fn send_json(status: u16, v: &Value) -> Response {
    use serde::Serialize;
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, serde_json::ser::PrettyFormatter::with_indent(b" "));
    v.serialize(&mut ser).ok();
    send(status, buf, JSON_T, &[])
}

fn truthy(v: Option<&String>) -> bool {
    v.is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

fn value_to_param(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(formats::js_num(n.as_f64().unwrap_or(0.0))),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Query string + body (JSON or form-encoded), body wins. Keys lower-cased.
fn read_params(uri: &Uri, headers: &HeaderMap, body: &Bytes) -> Result<(Params, Params), AppError> {
    let mut q = Params::default();
    if let Some(qs) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(qs.as_bytes()) {
            q.set(&k.to_lowercase(), v.into_owned());
        }
    }
    let mut all = q.clone();
    if !body.is_empty() {
        let ctype = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        if ctype.contains("json") {
            let v: Value = serde_json::from_slice(body).map_err(|e| AppError::new(400, format!("Invalid JSON body: {e}")))?;
            if let Value::Object(m) = v {
                for (k, v) in m {
                    if let Some(s) = value_to_param(&v) {
                        all.set(&k.to_lowercase(), s);
                    }
                }
            }
        } else {
            for (k, v) in url::form_urlencoded::parse(body) {
                all.set(&k.to_lowercase(), v.into_owned());
            }
        }
    }
    Ok((q, all))
}

fn with_links(ofp: &mut Value, base: &str) {
    formats::tidy(ofp);
    let id = ofp["params"]["request_id"].as_str().unwrap_or("").to_string();
    let b = format!("{base}/api/ofp/{id}");
    let name = format!("{}{}", ofp["origin"]["icao_code"].as_str().unwrap_or(""), ofp["destination"]["icao_code"].as_str().unwrap_or(""));
    let fetch = json!({
        "userid": ofp["params"]["user_id"], "static_id": ofp["params"]["static_id"], "status": "Success", "time": ofp["params"]["time_generated"],
    });
    let efb_link = efb::url(ofp);
    let m = ofp.as_object_mut().unwrap();
    m.insert("fetch".into(), fetch);
    m.insert("files".into(), json!({
        "directory": format!("{b}/"), "json": b, "xml": format!("{b}.xml"), "text": format!("{b}/text"),
        "pln": { "name": format!("{name}.pln"), "link": format!("{b}/pln") },
        "fms": { "name": format!("{name}.fms"), "link": format!("{b}/fms") },
        "route": { "name": format!("{name}.txt"), "link": format!("{b}/route.txt") },
        "efb": efb_link,
    }));
    let text = formats::ofp_text(ofp);
    ofp.as_object_mut().unwrap().insert("text".into(), json!({ "plan_text": text }));
}

/// SimBrief convention: XML by default on the fetcher, json=1 for JSON
fn respond_ofp(ofp: &Value, q: &Params, default_json: bool) -> Response {
    let want_json = if q.0.contains_key("json") {
        truthy(q.0.get("json"))
    } else if q.0.contains_key("xml") {
        !truthy(q.0.get("xml"))
    } else {
        default_json
    };
    if want_json { send_json(200, ofp) } else { send(200, formats::to_xml(ofp), XML_T, &[]) }
}

async fn generate(params: &Params, fun: Option<Value>, base: &str) -> Result<Value, AppError> {
    let mut ofp = planner::plan(params, fun).await?;
    store::save(&mut ofp).map_err(|e| AppError::new(500, format!("Could not store OFP: {e}")))?;
    with_links(&mut ofp, base);
    Ok(ofp)
}

async fn api(method: &Method, p: &str, uri: &Uri, headers: &HeaderMap, body: &Bytes, base: &str) -> Result<Response, AppError> {
    let _ = method;
    let (q, params) = read_params(uri, headers, body)?;
    let db = data::db();

    match p {
        "/api/health" => return Ok(send_json(200, &json!({ "ok": true, "airports": db.airports.len(), "routes": db.routes.len(), "backend": "rust" }))),
        "/api/aircraft" | "/api/inputs.list.json" => {
            let list: Vec<Value> = aircraft::LIST
                .iter()
                .map(|a| json!({
                    "icao": a.icao, "name": a.name, "engines": a.engines, "kind": a.kind_name(), "wake": a.wake,
                    "cruise": if a.is_jet() { format!("M{}", a.mach) } else { format!("{} KTAS", a.tas) },
                    "ceiling": a.ceil * 100.0, "range_nm": a.range, "max_pax": a.pax,
                    "oew": a.oew, "mzfw": a.mzfw, "mtow": a.mtow, "mlw": a.mlw, "max_fuel": a.fuel, "min_runway_ft": a.min_rwy,
                }))
                .collect();
            let mut v = Value::Array(list);
            formats::tidy(&mut v);
            return Ok(send_json(200, &v));
        }
        "/api/themes" => return Ok(send_json(200, &fun::themes_json())),
        "/api/airports" => {
            let limit = q.num("limit").map_or(12, |l| (l as usize).clamp(1, 50));
            let list: Vec<Value> = db
                .search_airports(q.get("q").unwrap_or(""), limit)
                .into_iter()
                .map(|a| json!({ "icao": a.icao, "iata": a.iata, "name": a.name, "city": a.city, "country": a.country, "type": a.t, "lat": a.lat, "lon": a.lon }))
                .collect();
            return Ok(send_json(200, &Value::Array(list)));
        }
        // Generate: /api/plan (also SimBrief-like aliases)
        "/api/plan" | "/api/ofp.loader.php" | "/api/ofp.loader.api.php" => {
            let ofp = generate(&params, None, base).await?;
            return Ok(respond_ofp(&ofp, &q, true));
        }
        // Automatic fun flight
        "/api/random" | "/api/surprise" => {
            let mut pick = fun::surprise(&params).map_err(|e| AppError::new(422, e))?;
            // Re-pick if the planner rejects the pick (e.g. fuel capacity), or if the real plan's
            // block time misses the window the pick was estimated for (winds, routing). The last
            // attempt is kept even if slightly outside, rather than failing the request.
            const ATTEMPTS: usize = 5;
            let mut last = None;
            for attempt in 0..ATTEMPTS {
                let mut pp = params.clone();
                for (k, v) in pick.as_object().unwrap() {
                    if let Some(s) = value_to_param(v) {
                        pp.set(k, s);
                    }
                }
                pp.set("route", "");
                for k in ["airline", "fltnum"] {
                    if let Some(user) = params.get(k) {
                        pp.set(k, user);
                    }
                }
                match planner::plan(&pp, Some(pick.clone())).await.map_err(AppError::from) {
                    Ok(mut ofp) => {
                        let block_h = ofp["times"]["sched_block"].as_f64().unwrap_or(0.0) / 3600.0;
                        let lo = pick["min_hours"].as_f64().unwrap_or(0.0);
                        let hi = pick["max_hours"].as_f64().unwrap_or(f64::INFINITY);
                        if (block_h < lo || block_h > hi) && attempt + 1 < ATTEMPTS {
                            pick = fun::surprise(&params).map_err(|e| AppError::new(422, e))?;
                            continue;
                        }
                        store::save(&mut ofp).map_err(|e| AppError::new(500, format!("Could not store OFP: {e}")))?;
                        with_links(&mut ofp, base);
                        return Ok(respond_ofp(&ofp, &q, true));
                    }
                    Err(e) if e.status == 400 => {
                        last = Some(e);
                        pick = fun::surprise(&params).map_err(|e| AppError::new(422, e))?;
                    }
                    Err(e) => return Err(e),
                }
            }
            return Err(last.unwrap());
        }
        // SimBrief-compatible fetcher: latest OFP for a user
        "/api/xml.fetcher.php" | "/api/fetch" => {
            let Some(user) = q.get("username").or(q.get("userid")) else {
                return Ok(send_json(400, &json!({ "fetch": { "status": "Error: No username or userid specified" } })));
            };
            let Some(mut ofp) = store::latest_for(user, q.get("static_id")) else {
                return Ok(send_json(404, &json!({ "fetch": { "status": "Error: No flight plan on file for the specified user" } })));
            };
            with_links(&mut ofp, base);
            return Ok(respond_ofp(&ofp, &q, false));
        }
        "/api/ofps" => {
            let limit = q.num("limit").map_or(20, |l| (l as usize).clamp(1, 100));
            return Ok(send_json(200, &Value::Array(store::list(q.get("username"), limit))));
        }
        _ => {}
    }

    if let Some(m) = AIRPORT_RE.captures(p) {
        return Ok(match db.airport(&m[1]) {
            Some(a) => {
                let mut v = serde_json::to_value(a).unwrap_or(Value::Null);
                formats::tidy(&mut v);
                send_json(200, &v)
            }
            None => send_json(404, &json!({ "error": "Airport not found" })),
        });
    }

    if let Some(m) = OFP_RE.captures(p) {
        let Some(mut ofp) = store::get(&m[1]) else {
            return Ok(send_json(404, &json!({ "error": "OFP not found" })));
        };
        with_links(&mut ofp, base);
        let name = format!("{}{}", ofp["origin"]["icao_code"].as_str().unwrap_or(""), ofp["destination"]["icao_code"].as_str().unwrap_or(""));
        let attach = |ext: &str| vec![("content-disposition", format!("attachment; filename=\"{name}.{ext}\""))];
        return Ok(match m.get(3).map(|x| x.as_str()) {
            Some("text") => send(200, ofp["text"]["plan_text"].as_str().unwrap_or("").to_string(), TEXT_T, &[]),
            Some("pln") => send(200, formats::pln(&ofp), "application/xml", &attach("pln")),
            Some("fms") => send(200, formats::fms(&ofp), "text/plain", &attach("fms")),
            Some("route.txt") => send(200, formats::route_txt(&ofp), "text/plain", &[]),
            Some("fpl") => send(200, ofp["atc"]["flightplan_text"].as_str().unwrap_or("").to_string(), "text/plain", &[]),
            Some("efb") => {
                let to = ofp["files"]["efb"].as_str().unwrap_or("").to_string();
                send(302, format!("Redirecting to {to}\n"), "text/plain", &[("location", to)])
            }
            _ if m.get(2).is_some_and(|x| x.as_str() == ".xml") => send(200, formats::to_xml(&ofp), XML_T, &[]),
            _ => send_json(200, &ofp),
        });
    }
    Ok(send_json(404, &json!({ "error": "Unknown endpoint. See /docs/API.md" })))
}

static API_DOC: &str = include_str!("../docs/API.md");

async fn handle(prefix: &'static str, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("localhost");
    let proto = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
    let base = format!("{proto}://{host}{prefix}");
    let trimmed = uri.path().trim_end_matches('/');
    let p = if trimmed.is_empty() { "/" } else { trimmed };

    if p.starts_with("/api") {
        return match api(&method, p, &uri, &headers, &body, &base).await {
            Ok(r) => r,
            Err(e) => {
                if e.status >= 500 {
                    eprintln!("dispatch error {}: {}", p, e.msg);
                }
                send_json(e.status, &json!({ "error": e.msg, "fetch": { "status": format!("Error: {}", e.msg) } }))
            }
        };
    }
    if p == "/docs/API.md" {
        return send(200, API_DOC, "text/markdown; charset=utf-8", &[("cache-control", "no-cache".into())]);
    }
    send(404, "Not found", TEXT_T, &[])
}

/// The dispatch API as a router to nest under `prefix` (used for absolute links in OFPs).
pub fn router(prefix: &str) -> Router {
    let prefix: &'static str = Box::leak(prefix.trim_end_matches('/').to_string().into_boxed_str());
    Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| handle(prefix, method, uri, headers, body))
}
