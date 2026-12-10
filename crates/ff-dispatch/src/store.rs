//! Flat-file OFP storage: data/ofps/<id>.json, plus an index of OFPs per user (and static_id).
use crate::data;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Default, Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    users: HashMap<String, Vec<String>>,
    #[serde(default)]
    statics: HashMap<String, String>,
    #[serde(default)]
    recent: Vec<String>,
}

static INDEX: Mutex<Option<Index>> = Mutex::new(None);

fn dir() -> PathBuf {
    data::root().join("ofps")
}
fn index_file() -> PathBuf {
    dir().join("_index.json")
}

fn with_index<R>(f: impl FnOnce(&mut Index) -> R) -> R {
    let mut guard = INDEX.lock().unwrap();
    let idx = guard.get_or_insert_with(|| {
        std::fs::read_to_string(index_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    });
    f(idx)
}

fn user_key(u: &str) -> String {
    u.trim().to_lowercase()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Store an OFP, assigning params.request_id. Returns the id.
pub fn save(ofp: &mut Value) -> std::io::Result<String> {
    std::fs::create_dir_all(dir())?;
    let stamp = chrono::Utc::now().format("%Y%m%d");
    let rand_hex = format!("{:06X}", rand::random::<u32>() & 0xFF_FFFF);
    let id = format!("{stamp}_{}{}_{rand_hex}", ofp["origin"]["icao_code"].as_str().unwrap_or(""), ofp["destination"]["icao_code"].as_str().unwrap_or(""));
    ofp["params"]["request_id"] = json!(id);
    std::fs::write(dir().join(format!("{id}.json")), serde_json::to_string(ofp)?)?;
    let user = user_key(ofp["params"]["user_id"].as_str().unwrap_or(""));
    let static_id = ofp["params"]["static_id"].as_str().map(String::from);
    with_index(|idx| {
        if !user.is_empty() {
            let l = idx.users.entry(user.clone()).or_default();
            l.insert(0, id.clone());
            l.truncate(200);
            if let Some(sid) = static_id {
                idx.statics.insert(format!("{user}|{sid}"), id.clone());
            }
        }
        idx.recent.insert(0, id.clone());
        idx.recent.truncate(50);
        std::fs::write(index_file(), serde_json::to_string(idx)?)
    })?;
    Ok(id)
}

pub fn get(id: &str) -> Option<Value> {
    if !valid_id(id) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(dir().join(format!("{id}.json"))).ok()?).ok()
}

pub fn latest_for(username: &str, static_id: Option<&str>) -> Option<Value> {
    let u = user_key(username);
    if u.is_empty() {
        return None;
    }
    let id = with_index(|idx| match static_id {
        Some(sid) => idx.statics.get(&format!("{u}|{sid}")).cloned(),
        None => idx.users.get(&u).and_then(|l| l.first().cloned()),
    })?;
    get(&id)
}

pub fn list(username: Option<&str>, limit: usize) -> Vec<Value> {
    let ids: Vec<String> = with_index(|idx| match username {
        Some(u) => idx.users.get(&user_key(u)).cloned().unwrap_or_default(),
        None => idx.recent.clone(),
    });
    ids.iter().take(limit).filter_map(|id| get(id)).map(|o| summary(&o)).collect()
}

fn summary(o: &Value) -> Value {
    json!({
        "id": o["params"]["request_id"], "generated": o["params"]["time_generated"], "user": o["params"]["user_id"],
        "callsign": o["general"]["callsign"], "orig": o["origin"]["icao_code"], "dest": o["destination"]["icao_code"],
        "type": o["aircraft"]["icaocode"], "distance": o["general"]["route_distance"], "ete": o["times"]["est_time_enroute"],
        "theme": if o["fun"].is_object() { o["fun"]["theme_name"].clone() } else { Value::Null },
    })
}
