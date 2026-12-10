// Client for ff-api's /dispatch/* (crates/ff-dispatch, formerly "Brief"):
// airline-style OFP generation from its own world-wide data, independent
// of the FAA cycle — so it always goes to the live server (API_BASE_URL),
// never DATA_BASE_URL. Shapes are SimBrief-like; only the fields the
// Dispatch tab reads are typed here.
import { API_BASE_URL } from "../api";

const BASE = `${API_BASE_URL}/dispatch/api`;

export interface DispatchAircraft {
  icao: string;
  name: string;
  kind: "jet" | "turboprop" | "piston";
}

export interface DispatchAirport {
  icao: string;
  name: string;
  city: string;
  country: string;
}

export interface RecentOfp {
  id: string;
  orig: string;
  dest: string;
  type: string;
  ete: number;
  theme?: string;
}

export interface OfpAirport {
  icao_code: string;
  name: string;
  plan_rwy?: string;
  rwy_length?: number;
  rwy_headwind?: number;
  rwy_crosswind?: number;
  flight_category?: string;
}

export interface NavlogFix {
  ident: string;
  name: string;
  type: string;
  via_airway: string;
  stage: string;
  altitude_feet: number;
  step_climb_to?: string;
  track_mag?: number;
  wind_dir?: number;
  wind_spd?: number;
  wind_component?: number;
  oat?: number;
  true_airspeed?: number;
  groundspeed?: number;
  distance: number;
  distance_remaining: number;
  time_total: number;
  fuel_plan_onboard: number;
}

export interface Ofp {
  params: {
    request_id: string;
    user_id?: string;
    units: string;
    route_source_name: string;
    route_source_url?: string;
    winds_source: string;
  };
  fun?: { theme_name: string; blurb: string };
  general: {
    callsign: string;
    airline_name?: string;
    route: string;
    route_distance: number;
    initial_altitude: number;
    final_altitude: number;
    avg_wind_comp: number;
    dx_rmk: string[];
    warnings: string[];
  };
  aircraft: { name: string };
  origin: OfpAirport;
  destination: OfpAirport;
  alternate?: OfpAirport;
  times: {
    date_of_flight: string;
    sched_block: number;
    est_time_enroute: number;
    sched_out: number;
    sched_off: number;
    sched_on: number;
    sched_in: number;
    contfuel_time: number;
    altn_time: number;
    reserve_time: number;
    endurance: number;
    taxi_out: number;
  };
  fuel: Record<string, number>;
  weights: {
    pax_count: number;
    cargo: number;
    payload: number;
    est_zfw: number;
    max_zfw: number;
    est_tow: number;
    max_tow: number;
    est_ldw: number;
    max_ldw: number;
    limited_by?: string;
  };
  navlog: { fix: NavlogFix[] };
  weather: Record<string, string | undefined>;
  atc: { flightplan_text: string };
  text: { plan_text: string };
  files: {
    json: string;
    xml: string;
    text: string;
    efb: string;
    pln: { link: string };
    fms: { link: string };
    route: { link: string };
  };
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(`${BASE}${path}`, init);
  const body = await res.text();
  let data: unknown;
  try {
    data = JSON.parse(body);
  } catch {
    throw new Error(`Dispatch: HTTP ${res.status} ${res.statusText}`);
  }
  const err = (data as { error?: string } | null)?.error;
  if (!res.ok || err) throw new Error(err ?? `Dispatch: HTTP ${res.status}`);
  return data as T;
}

export const fetchDispatchAircraft = () => request<DispatchAircraft[]>("/aircraft");
export const fetchThemes = () => request<Record<string, string>>("/themes");
export const searchDispatchAirports = (q: string) =>
  request<DispatchAirport[]>(`/airports?q=${encodeURIComponent(q)}&limit=15`);
export const fetchRecentOfps = (username: string) =>
  request<RecentOfp[]>(`/ofps?limit=15${username ? `&username=${encodeURIComponent(username)}` : ""}`);
export const fetchOfp = (id: string) => request<Ofp>(`/ofp/${encodeURIComponent(id)}`);

/** `/plan` for a manual request, `/random` for "Surprise me". */
export const dispatchOfp = (kind: "plan" | "random", params: Record<string, string | number>) =>
  request<Ofp>(`/${kind}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(params),
  });

export const DISPATCH_API_DOC_URL = `${API_BASE_URL}/dispatch/docs/API.md`;
export const DISPATCH_FETCHER_URL = `${BASE}/xml.fetcher.php`;
