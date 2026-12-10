# Dispatch API

The API is modelled on SimBrief's, so most tools that read SimBrief OFPs can be pointed at
freeflight dispatch by changing the host. Parameter names (`orig`, `dest`, `type`, `airline`, `fltnum`,
`civalue`, `pax`, `altn`, `route`, `units`, `static_id`, ...) and the OFP structure
(`general`, `origin`, `destination`, `alternate`, `navlog.fix[]`, `fuel`, `weights`, `times`,
`atc`, `weather`, `files`) follow SimBrief conventions.

Base URL: `https://freeflight.butr.cc/dispatch` (locally `http://localhost:8080/dispatch`). All endpoints accept `GET` with query parameters or
`POST` with a JSON or form-encoded body. CORS is enabled for all origins.

Unlike SimBrief, values are typed: numbers come back as JSON numbers, not strings. Times are
Unix epoch seconds (or durations in seconds), distances are nm, altitudes are feet, and
weights use the requested `units` (`kgs` by default).

---

## Fetch the latest OFP for a user (SimBrief-compatible)

```
GET /dispatch/api/xml.fetcher.php?username=<user>[&static_id=<id>][&json=1]
GET /dispatch/api/xml.fetcher.php?userid=<user>&json=1
```

This returns the most recent OFP generated with that `username`, or the one generated with
that `static_id`. Like SimBrief, it returns **XML by default**; add `json=1` for JSON.
Errors come back as `{"fetch": {"status": "Error: ..."}}` with HTTP 400 or 404.

## Generate an OFP

```
GET|POST /dispatch/api/plan
GET|POST /dispatch/api/ofp.loader.php       (alias)
```

Returns the generated OFP as JSON (`json=0` or `xml=1` returns XML). If `username` is
given, the OFP becomes that user's latest, which is what `xml.fetcher.php` returns.

| Parameter | Description | Default |
|---|---|---|
| `orig`, `dest` | ICAO (or IATA) airport codes | **required** |
| `type` | Aircraft ICAO type (see `/dispatch/api/aircraft`) | `A20N` |
| `acdata` | Your own aircraft instead of a built-in type, as JSON in GA units: `{"icao_type":"SR22","registration":"N123AB","name":"Cirrus SR22","cruise_tas_kt":170,"cruise_fuel_gph":17,"fuel_capacity_gal":92,"max_gross_weight_lb":3600,"max_cruise_altitude_ft":12000}`. TAS, fuel flow and capacity are required; a matching built-in piston/turboprop type fills in engines, empty-weight ratio and seats. Overrides `type`. The Dispatch tab sends this for aircraft from your fleet | — |
| `airline`, `fltnum`, `callsign` | Airline ICAO code, flight number, ATC callsign | callsign = airline + fltnum |
| `reg` | Registration | — |
| `dep_time` | ISO time, e.g. `2026-11-21T14:30Z` | now + 45 min |
| `date`, `deph`, `depm` | SimBrief-style alternative to `dep_time`: `21NOV26`, `14`, `30` | |
| `altn` | Alternate ICAO or `AUTO` | auto-selected |
| `route` | Route string, e.g. `MID UL612 LAMSO`. Empty means a real filed route is used | auto |
| `routesource` | `auto` (real route database, falling back to the generator) or `generated` (offline navaid router) | `auto` |
| `fl` | Cruise level, `350`, `FL350` or `35000`. `auto` uses optimum level, direction rule and step climbs | auto |
| `stepclimbs` | `0` disables step climbs | `1` |
| `civalue` | Cost index; adjusts cruise Mach for jets | `30` |
| `pax` | Passenger count or `auto` | ~72–96 % load factor |
| `cargo` | Freight in `units` | auto |
| `units` | `KGS` or `LBS` | `KGS` |
| `contpct` | Contingency fraction (`0.05`) or percent (`5`) | `0.05` |
| `resvrule` | Final reserve, minutes | 30 (45 for pistons) |
| `addedfuel` | Extra fuel in `units` | 0 |
| `taxiout`, `taxiin` | Taxi minutes | by airport size |
| `origrwy`, `destrwy` | Force a runway | best into wind |
| `username` | Pilot ID to file the OFP under | — |
| `static_id` | Your own key to fetch this OFP later | — |

Example:

```bash
curl "http://localhost:8080/dispatch/api/plan?orig=EGLL&dest=LIRF&type=A321&airline=BAW&fltnum=550&username=alice"
curl -X POST http://localhost:8080/dispatch/api/plan -H "Content-Type: application/json" \
     -d '{"orig":"KJFK","dest":"EGLL","type":"B77W","civalue":80,"units":"LBS","username":"alice"}'
```

## Automatic "surprise me" flight

```
GET|POST /dispatch/api/random        (alias /dispatch/api/surprise)
```

This picks a flight and plans it in one call. It accepts every `/dispatch/api/plan` parameter
(except `orig`, `dest` and `route`, which it chooses), plus:

| Parameter | Description |
|---|---|
| `theme` | `random`, `scenic`, `mountain`, `island`, `challenging`, `polar`, `beach`, `city`, `longhaul`, `shorthop`, `airline` |
| `type` | Fix the aircraft. If omitted, a random aircraft is picked first, then a route that suits it |
| `orig` | Fix the departure airport ("from my home base") |
| `mindur`, `maxdur` | Block-time window in hours (default 1–3 h; `longhaul` defaults to 7 h and up) |

The OFP contains a `fun` object: `{ theme, theme_name, blurb, orig, dest, type, airline }`.

```bash
curl "http://localhost:8080/dispatch/api/random?theme=mountain&type=A320&username=alice"
curl "http://localhost:8080/dispatch/api/random?orig=EDDM&maxdur=2"
```

## Retrieve stored OFPs and exports

```
GET /dispatch/api/ofp/<id>              JSON
GET /dispatch/api/ofp/<id>.xml          XML
GET /dispatch/api/ofp/<id>/text         Text OFP in airline layout
GET /dispatch/api/ofp/<id>/pln          MSFS / P3D / FSX flight plan
GET /dispatch/api/ofp/<id>/fms          X-Plane 11/12 FMS v1100 flight plan
GET /dispatch/api/ofp/<id>/fpl          ICAO ATC flight plan (items 7-19)
GET /dispatch/api/ofp/<id>/route.txt    Plain route string
GET /dispatch/api/ofps[?username=]      Recent OFPs (summaries)
```

Every OFP includes a `files` object holding these links.

## Reference data

```
GET /dispatch/api/aircraft              Aircraft types and performance limits (alias /dispatch/api/inputs.list.json)
GET /dispatch/api/airports?q=heathrow   Airport search (ICAO, IATA, name, city)
GET /dispatch/api/airport/<icao>        Airport details including runways
GET /dispatch/api/themes                Surprise-me themes
GET /dispatch/api/health
```

## OFP structure (abridged)

```jsonc
{
  "fetch":   { "userid": "alice", "static_id": null, "status": "Success", "time": 1795260000 },
  "params":  { "request_id": "20261121_EGLLLIRF_A1B2C3", "units": "kgs", "airac": "2511",
               "route_source": "fpdb|generated|user", "route_source_url": "...", "winds_source": "..." },
  "general": { "icao_airline": "BAW", "flight_number": "550", "callsign": "BAW550",
               "initial_altitude": 36000, "stepclimb_string": "EGLL/F360", "costindex": 30,
               "route": "...", "route_ifps": "...", "gc_distance": 780, "route_distance": 812,
               "air_distance": 830, "avg_wind_comp": -21, "total_burn": 6120, "is_etops": 0,
               "dx_rmk": ["..."], "warnings": ["..."] },
  "origin" | "destination" | "alternate": {
               "icao_code", "iata_code", "name", "pos_lat", "pos_long", "elevation",
               "plan_rwy", "rwy_length", "rwy_headwind", "rwy_crosswind", "metar", "taf", "runways": [] },
  "navlog":  { "fix": [ { "ident", "name", "type", "via_airway", "stage": "CLB|CRZ|DSC",
               "pos_lat", "pos_long", "altitude_feet", "distance", "distance_remaining",
               "track_true", "track_mag", "heading_mag", "wind_dir", "wind_spd", "wind_component",
               "oat", "oat_isa_dev", "ind_airspeed", "true_airspeed", "mach", "groundspeed",
               "time_leg", "time_total", "fuel_flow", "fuel_leg", "fuel_totalused",
               "fuel_plan_onboard", "fuel_min_onboard", "step_climb_to" } ] },
  "fuel":    { "taxi", "enroute_burn", "contingency", "alternate_burn", "reserve", "extra",
               "min_takeoff", "plan_takeoff", "plan_ramp", "plan_landing", "max_tanks" },
  "weights": { "oew", "pax_count", "cargo", "payload", "est_zfw", "max_zfw", "est_tow",
               "max_tow", "est_ldw", "max_ldw", "limited_by" },
  "times":   { "sched_out", "sched_off", "sched_on", "sched_in", "est_time_enroute",
               "sched_block", "taxi_out", "taxi_in", "endurance", "date_of_flight" },
  "aircraft":{ "icaocode", "name", "engines", "reg", "selcal", "equip", "wake" },
  "atc":     { "callsign", "flightplan_text", "route", "route_ifps", "initial_spd", "initial_alt", "section18" },
  "weather": { "orig_metar", "orig_taf", "dest_metar", "dest_taf", "altn_metar", "altn_taf" },
  "files":   { "json", "xml", "text", "pln": {"name","link"}, "fms": {...}, "route": {...} },
  "text":    { "plan_text": "..." },
  "fun":     null
}
```

## Integration snippet

```js
const ofp = await fetch(`http://localhost:8080/dispatch/api/xml.fetcher.php?username=${user}&json=1`).then(r => r.json());
fmc.loadRoute(ofp.origin.icao_code, ofp.general.route, ofp.destination.icao_code);
fuelPanel.setBlock(ofp.fuel.plan_ramp);
```
