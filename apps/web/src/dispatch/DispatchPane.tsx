// The Dispatch tab: airline-style OFPs from ff-api's /dispatch (formerly
// the standalone "Brief" dispatcher). Plan a flight or let dispatch pick a
// fun one, then read the fuel/weights, navlog, weather and OFP text,
// download sim files, or load the route into the Flight Plan tab (which
// draws it on the map).
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  DISPATCH_API_DOC_URL,
  DISPATCH_FETCHER_URL,
  dispatchOfp,
  fetchDispatchAircraft,
  fetchOfp,
  fetchRecentOfps,
  fetchThemes,
  searchDispatchAirports,
  type DispatchAircraft,
  type DispatchAirport,
  type Ofp,
  type OfpAirport,
  type RecentOfp,
} from "./api";
import type { Aircraft, AircraftDetail } from "../aircraft";
import type { RouteState } from "../types";
import "./dispatch.css";

const LS_USER = "ff.dispatch.user";
const LS_TYPE = "ff.dispatch.type";
const LS_LAST = "ff.dispatch.lastOfp";

type Mode = "manual" | "auto";
type ResultView = "summary" | "navlog" | "wx" | "text" | "downloads";

const fmtT = (sec: number | undefined) => {
  const m = Math.round((sec ?? 0) / 60);
  return `${Math.floor(m / 60)}:${String(m % 60).padStart(2, "0")}`;
};
const utc = (sec: number | undefined) => new Date((sec ?? 0) * 1000).toISOString().slice(11, 16) + "Z";
const num = (v: number | undefined | null) => (v == null ? "" : Number(v).toLocaleString("en-US"));
const fl = (ft: number) => "FL" + String(Math.round(ft / 100)).padStart(3, "0");
const signed = (v: number) => `${v >= 0 ? "+" : ""}${v}`;

/** Select values: a built-in type is its ICAO code, a fleet aircraft is
 * `fleet:<id>` (codes never contain ':'). */
const FLEET_PREFIX = "fleet:";
const fleetValue = (id: number) => `${FLEET_PREFIX}${id}`;
const fleetIdOf = (value: string) => (value.startsWith(FLEET_PREFIX) ? Number(value.slice(FLEET_PREFIX.length)) : null);

/** The `acdata` request parameter for one of the pilot's own aircraft: its
 * POH figures in the aircraft manager's units (ff-dispatch converts them). */
function acdataFor(aircraft: Aircraft, detail: AircraftDetail | null) {
  const cruise = detail?.id === aircraft.id ? detail.cruise : [];
  return {
    icao_type: aircraft.icao_type,
    name: aircraft.name,
    registration: aircraft.registration,
    cruise_tas_kt: aircraft.cruise_tas_kt,
    cruise_fuel_gph: aircraft.cruise_fuel_gph,
    fuel_capacity_gal: aircraft.fuel_capacity_gal,
    max_gross_weight_lb: aircraft.max_gross_weight_lb,
    max_cruise_altitude_ft: cruise.length ? Math.max(...cruise.map((r) => r.pressure_altitude_ft)) : null,
  };
}

/** Formats the Flight Plan's middle tokens (and SID/STAR idents, if set)
 * into a route string Dispatch's manual route box understands. */
export function flightPlanRouteString(route: RouteState): string {
  const parts: string[] = [];
  if (route.sid) parts.push(route.sid.procedureIdent);
  for (const t of route.middleTokens) {
    parts.push(t.kind === "point" ? t.point.ident : t.ident);
  }
  if (route.star) parts.push(route.star.procedureIdent);
  return parts.join(" ");
}

export interface DispatchPrefill {
  orig: string;
  dest: string;
  route?: string;
  seq: number;
}

export function DispatchPane({
  active,
  onLoadIntoFlightPlan,
  onOpenFlightPlan,
  flightPlanRoute,
  prefill,
  fleet,
  selectedAircraftId,
  selectedAircraft,
  onSelectAircraft,
}: {
  /** Whether the tab is showing — data loads on first show, not at app start. */
  active: boolean;
  /** Loads the OFP's route (and cruise altitude) into the Flight Plan tab. Resolves false if it couldn't. */
  onLoadIntoFlightPlan: (ofp: Ofp, opts?: { navigate?: boolean }) => Promise<boolean>;
  /** Switches to the Flight Plan tab (used on wide screens after loading). */
  onOpenFlightPlan: () => void;
  /** The current Flight Plan route, so Dispatch can pre-fill from it in one click. */
  flightPlanRoute: RouteState;
  /** One-shot pre-fill triggered by "Dispatch →" from Flight Plan. */
  prefill: DispatchPrefill | null;
  /** The signed-in pilot's aircraft, offered alongside the built-in types. */
  fleet: Aircraft[];
  /** The app-wide aircraft selection, shared with Flight Plan: picking one of
   * your aircraft here selects it there, and the other way round. */
  selectedAircraftId: number | null;
  selectedAircraft: AircraftDetail | null;
  onSelectAircraft: (id: number | null) => void;
}) {
  const [started, setStarted] = useState(false);
  const [aircraft, setAircraft] = useState<DispatchAircraft[]>([]);
  const [themes, setThemes] = useState<Record<string, string>>({});
  const [setupError, setSetupError] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>("manual");
  const [formCollapsed, setFormCollapsed] = useState(false);
  const [orig, setOrig] = useState("");
  const [dest, setDest] = useState("");
  const [routeText, setRouteText] = useState("");
  const [routeDetailsOpen, setRouteDetailsOpen] = useState(false);
  const prefillRef = useRef(prefill);
  prefillRef.current = prefill;
  const [username, setUsername] = useState(() => localStorage.getItem(LS_USER) ?? "");
  const [recent, setRecent] = useState<RecentOfp[]>([]);
  const [ofp, setOfp] = useState<Ofp | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [resultView, setResultView] = useState<ResultView>("text");
  const [loadStatus, setLoadStatus] = useState<"idle" | "loading" | "loaded" | "failed">("idle");
  const loadSeqRef = useRef(0);
  // "Plan a flight" aircraft: the app-wide fleet selection while there is one,
  // else the last built-in type picked here. Choosing a built-in type leaves
  // Flight Plan's aircraft alone (it plans with POH data built-ins don't have).
  const [builtinType, setBuiltinType] = useState(() => localStorage.getItem(LS_TYPE) ?? "A20N");
  const [useFleet, setUseFleet] = useState(selectedAircraftId !== null);
  useEffect(() => setUseFleet(selectedAircraftId !== null), [selectedAircraftId]);
  const manualAircraft = useFleet && selectedAircraftId !== null ? fleetValue(selectedAircraftId) : builtinType;
  // "Surprise me" defaults to letting dispatch pick.
  const [autoAircraft, setAutoAircraft] = useState("");

  const pickAircraft = (value: string, setBuiltin: (v: string) => void) => {
    const id = fleetIdOf(value);
    if (id !== null) {
      onSelectAircraft(id);
      setUseFleet(true);
    } else {
      setBuiltin(value);
    }
  };

  useEffect(() => {
    if (active && !started) setStarted(true);
  }, [active, started]);

  // Apply an explicit pre-fill sent from Flight Plan ("Dispatch →").
  useEffect(() => {
    if (!prefill) return;
    setMode("manual");
    setOrig(prefill.orig);
    setDest(prefill.dest);
    const r = prefill.route ?? "";
    setRouteText(r);
    if (r) setRouteDetailsOpen(true);
    setFormCollapsed(false);
  }, [prefill]);

  useEffect(() => {
    if (!started) return;
    Promise.all([fetchDispatchAircraft(), fetchThemes()])
      .then(([acs, th]) => {
        setAircraft(acs);
        setThemes(th);
      })
      .catch((e: Error) => setSetupError(e.message));
    const last = localStorage.getItem(LS_LAST);
    if (last) {
      fetchOfp(last)
        .then((o) => {
          setOfp(o);
          setFormCollapsed((prev) => (prefillRef.current ? prev : true));
        })
        .catch(() => localStorage.removeItem(LS_LAST));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [started]);

  const refreshRecent = (user = username) => {
    fetchRecentOfps(user.trim())
      .then(setRecent)
      .catch(() => setRecent([]));
  };
  useEffect(() => {
    if (started) refreshRecent();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [started]);

  const show = (o: Ofp) => {
    setOfp(o);
    loadSeqRef.current += 1;
    setLoadStatus("idle");
    setFormCollapsed(true);
    localStorage.setItem(LS_LAST, o.params.request_id);
  };

  const loadOfpIntoPlan = async (target: Ofp, opts?: { navigate?: boolean }) => {
    const seq = ++loadSeqRef.current;
    setLoadStatus("loading");
    const ok = await onLoadIntoFlightPlan(target, opts);
    if (loadSeqRef.current === seq) {
      setLoadStatus(ok ? "loaded" : "failed");
    }
  };

  const run = async (kind: "plan" | "random", params: Record<string, string | number>, msg: string) => {
    setBusy(msg);
    setError(null);
    try {
      const u = username.trim();
      const generated = await dispatchOfp(kind, u ? { ...params, username: u } : params);
      show(generated);
      setResultView("text");
      refreshRecent();
      void loadOfpIntoPlan(generated, { navigate: false });
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(null);
    }
  };

  const formParams = (form: HTMLFormElement) => {
    const p: Record<string, string | number> = {};
    for (const [k, v] of new FormData(form)) if (String(v).trim() !== "") p[k] = String(v).trim();
    // The aircraft select: a built-in type, or one of the pilot's own
    // aircraft sent as `acdata` with its registration and reserve policy.
    const choice = String(p.aircraft ?? "");
    delete p.aircraft;
    const id = fleetIdOf(choice);
    const own = id === null ? undefined : fleet.find((a) => a.id === id);
    if (own) {
      p.acdata = JSON.stringify(acdataFor(own, selectedAircraft));
      if (own.icao_type) p.type = own.icao_type;
      if (!p.reg) p.reg = own.registration;
      if (!p.resvrule && own.reserve_minutes != null) p.resvrule = own.reserve_minutes;
    } else if (choice) {
      p.type = choice;
    }
    return p;
  };

  const submitManual = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const p = formParams(e.currentTarget);
    if (p.dep_time) p.dep_time = `${p.dep_time}:00Z`;
    if (p.contpct) p.contpct = Number(p.contpct) / 100;
    run("plan", p, "Fetching real route, weather and winds aloft…");
  };
  const submitAuto = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    run("random", formParams(e.currentTarget), "Rolling the dice… finding a fun flight");
  };

  const loadIntoPlan = async () => {
    if (!ofp) return;
    await loadOfpIntoPlan(ofp);
  };

  if (setupError) {
    return (
      <div className="dispatch">
        <div className="panel">
          <h2>Dispatch</h2>
          <p className="error">{setupError}</p>
        </div>
      </div>
    );
  }

  const fpOrig = flightPlanRoute.departure?.ident ?? "";
  const fpDest = flightPlanRoute.arrival?.ident ?? "";
  const fpRouteStr = flightPlanRouteString(flightPlanRoute);
  const canFillFromPlan =
    (fpOrig !== "" || fpDest !== "") &&
    (fpOrig !== orig.trim().toUpperCase() || fpDest !== dest.trim().toUpperCase() || fpRouteStr !== routeText.trim());
  const applyFromFlightPlan = () => {
    setOrig(fpOrig);
    setDest(fpDest);
    setRouteText(fpRouteStr);
    if (fpRouteStr) setRouteDetailsOpen(true);
  };
  const swapOrigDest = () => {
    setOrig(dest);
    setDest(orig);
  };

  const isCollapsed = formCollapsed && ofp !== null && busy === null;

  return (
    <div className="dispatch">
      {isCollapsed && ofp && (
        <div className="panel dispatch-collapsed-bar">
          <div className="dispatch-collapsed-summary">
            <strong>
              {ofp.origin.icao_code} → {ofp.destination.icao_code}
            </strong>
            <span className="hint">
              {ofp.general.callsign} · {ofp.aircraft.name}
            </span>
          </div>
          <div className="dispatch-collapsed-actions">
            <button type="button" onClick={() => setFormCollapsed(false)}>
              Edit / New flight
            </button>
          </div>
        </div>
      )}

      <div className="panel dispatch-form" hidden={isCollapsed}>
        <div className="dispatch-mode">
          <button type="button" className={mode === "manual" ? "selected" : ""} onClick={() => setMode("manual")}>
            Plan a flight
          </button>
          <button type="button" className={mode === "auto" ? "selected" : ""} onClick={() => setMode("auto")}>
            Surprise me
          </button>
          {ofp && (
            <button
              type="button"
              className="dispatch-collapse-btn"
              onClick={() => setFormCollapsed(true)}
              aria-label="Hide dispatch form"
            >
              Hide
            </button>
          )}
        </div>
        <AirportDatalist />
        {mode === "manual" ? (
          <form onSubmit={submitManual} autoComplete="off">
            {canFillFromPlan && (
              <div className="dispatch-prefill-bar">
                <span className="hint">
                  Flight Plan: <strong>{fpOrig || "—"} → {fpDest || "—"}</strong>
                </span>
                <button type="button" onClick={applyFromFlightPlan}>
                  Use Flight Plan
                </button>
              </div>
            )}
            <div className="dispatch-row">
              <Field label="Airline" name="airline" placeholder="BAW" maxLength={3} />
              <Field label="Flight #" name="fltnum" placeholder="123" maxLength={5} />
            </div>
            <div className="dispatch-pair-inputs">
              <Field
                label="Departure"
                name="orig"
                placeholder="EGLL"
                airport
                required
                value={orig}
                onChange={setOrig}
              />
              <button
                type="button"
                className="dispatch-swap-btn"
                onClick={swapOrigDest}
                disabled={!orig && !dest}
                title="Swap departure and arrival"
                aria-label="Swap departure and arrival"
              >
                ⇄
              </button>
              <Field
                label="Arrival"
                name="dest"
                placeholder="LFPG"
                airport
                required
                value={dest}
                onChange={setDest}
              />
            </div>
            <label>
              Aircraft
              <AircraftSelect
                aircraft={aircraft}
                fleet={fleet}
                value={manualAircraft}
                onChange={(v) =>
                  pickAircraft(v, (t) => {
                    setBuiltinType(t);
                    setUseFleet(false);
                    localStorage.setItem(LS_TYPE, t);
                  })
                }
              />
              <UnverifiedNote fleet={fleet} value={manualAircraft} />
            </label>
            <div className="dispatch-row">
              <label>
                Departure (UTC)
                <input
                  name="dep_time"
                  type="datetime-local"
                  defaultValue={new Date(Date.now() + 45 * 60e3).toISOString().slice(0, 16)}
                />
              </label>
              <Field label="Alternate" name="altn" placeholder="AUTO" airport />
            </div>
            <details>
              <summary>Load, fuel &amp; profile</summary>
              <div className="dispatch-row">
                <Field label="Passengers" name="pax" placeholder="auto" />
                <Field label="Cargo" name="cargo" placeholder="auto" />
              </div>
              <div className="dispatch-row">
                <Field label="Cruise FL" name="fl" placeholder="auto (e.g. 350)" />
                <Field label="Cost index" name="civalue" placeholder="30" />
              </div>
              <div className="dispatch-row">
                <Field label="Contingency %" name="contpct" placeholder="5" />
                <Field label="Extra fuel" name="addedfuel" placeholder="0" />
              </div>
              <div className="dispatch-row">
                <Field label="Reserve (min)" name="resvrule" placeholder="30" />
                <label>
                  Units
                  <select name="units" defaultValue="KGS">
                    <option>KGS</option>
                    <option>LBS</option>
                  </select>
                </label>
              </div>
              <div className="dispatch-row">
                <Field label="Dep runway" name="origrwy" placeholder="auto" />
                <Field label="Arr runway" name="destrwy" placeholder="auto" />
              </div>
              <Field label="Registration" name="reg" placeholder="G-EUYA" />
            </details>
            <details open={routeDetailsOpen} onToggle={(e) => setRouteDetailsOpen(e.currentTarget.open)}>
              <summary>Route{routeText.trim() ? " (custom)" : ""}</summary>
              <label>
                Route
                <textarea
                  name="route"
                  rows={3}
                  value={routeText}
                  onChange={(e) => setRouteText(e.target.value)}
                  placeholder="Leave empty for a real filed route, or type e.g. MID UL612 LAMSO"
                />
              </label>
              <label>
                Route source
                <select name="routesource" defaultValue="auto">
                  <option value="auto">Real route database, fall back to generator</option>
                  <option value="generated">Built-in generator only</option>
                </select>
              </label>
            </details>
            <button type="submit" className="dispatch-go" disabled={busy !== null}>
              Generate OFP
            </button>
          </form>
        ) : (
          <form onSubmit={submitAuto} autoComplete="off">
            <p className="hint">Let dispatch pick a fun flight: a real airline route, an interesting airport, or both.</p>
            <label>
              Theme
              <select name="theme">
                {Object.entries(themes).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Aircraft
              <AircraftSelect
                aircraft={aircraft}
                fleet={fleet}
                value={autoAircraft}
                onChange={(v) => {
                  setAutoAircraft(v);
                  pickAircraft(v, () => {});
                }}
                allowAny
              />
              <UnverifiedNote fleet={fleet} value={autoAircraft} />
            </label>
            <Field label="From (optional)" name="orig" placeholder="anywhere" airport />
            <div className="dispatch-row">
              <label>
                Min hours
                <input name="mindur" type="number" min="0" step="0.5" placeholder="1" />
              </label>
              <label>
                Max hours
                <input name="maxdur" type="number" min="0.5" step="0.5" placeholder="3" />
              </label>
            </div>
            <button type="submit" className="dispatch-go" disabled={busy !== null}>
              🎲 Surprise me
            </button>
          </form>
        )}
        <details className="dispatch-recent">
          <summary>Pilot ID &amp; recent OFPs</summary>
          <label>
            Pilot ID (for the SimBrief-style fetcher)
            <input
              value={username}
              placeholder="username"
              autoComplete="username"
              onChange={(e) => setUsername(e.target.value)}
              onBlur={() => {
                localStorage.setItem(LS_USER, username.trim());
                refreshRecent();
              }}
            />
          </label>
          <ul>
            {recent.length === 0 && <li className="hint">No flights yet</li>}
            {recent.map((r) => (
              <li key={r.id}>
                <button onClick={() => fetchOfp(r.id).then(show).catch((e: Error) => setError(e.message))}>
                  <b>
                    {r.orig}→{r.dest}
                  </b>{" "}
                  <span className="hint">
                    {r.type} · {fmtT(r.ete)}
                    {r.theme ? ` · ${r.theme}` : ""}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </details>
      </div>

      <div className="panel dispatch-result">
        {busy && (
          <div className="dispatch-busy">
            <div className="loading-bar" role="progressbar" aria-label="Dispatching" />
            <p className="hint">{busy}</p>
          </div>
        )}
        {error && <p className="error">{error}</p>}
        {!ofp && !busy && (
          <div className="dispatch-empty hint">
            Plan a flight or press <b>Surprise me</b>.
            <br />
            Real routes · live METAR/TAF · forecast winds aloft · fuel &amp; weights · SimBrief-style API
          </div>
        )}
        {ofp && !busy && (
          <OfpView
            ofp={ofp}
            view={resultView}
            onView={setResultView}
            loadStatus={loadStatus}
            onLoadIntoPlan={loadIntoPlan}
            onOpenFlightPlan={onOpenFlightPlan}
          />
        )}
      </div>
    </div>
  );
}

function Field({
  label,
  name,
  placeholder,
  maxLength,
  required,
  airport,
  value,
  onChange,
}: {
  label: string;
  name: string;
  placeholder?: string;
  maxLength?: number;
  required?: boolean;
  airport?: boolean;
  value?: string;
  onChange?: (value: string) => void;
}) {
  return (
    <label>
      {label}
      <input
        name={name}
        placeholder={placeholder}
        maxLength={maxLength}
        required={required}
        value={value}
        onChange={onChange ? (e) => onChange(e.currentTarget.value) : undefined}
        list={airport ? "dispatch-airports" : undefined}
        onInput={airport ? (e) => airportQuery.emit(e.currentTarget.value) : undefined}
      />
    </label>
  );
}

/** Airport inputs share one datalist, refreshed (debounced) from whichever
 * one is being typed into. */
const airportQuery = {
  listener: null as ((q: string) => void) | null,
  emit(q: string) {
    this.listener?.(q);
  },
};

function AirportDatalist() {
  const [options, setOptions] = useState<DispatchAirport[]>([]);
  const timer = useRef<number>();
  useEffect(() => {
    airportQuery.listener = (q) => {
      window.clearTimeout(timer.current);
      if (q.trim().length < 2) return;
      timer.current = window.setTimeout(() => {
        searchDispatchAirports(q.trim())
          .then(setOptions)
          .catch(() => {});
      }, 180);
    };
    return () => {
      airportQuery.listener = null;
      window.clearTimeout(timer.current);
    };
  }, []);
  return (
    <datalist id="dispatch-airports">
      {options.map((a) => (
        <option key={a.icao} value={a.icao}>
          {a.name}
          {a.city ? `, ${a.city}` : ""} ({a.country})
        </option>
      ))}
    </datalist>
  );
}

function AircraftSelect({
  aircraft,
  fleet,
  value,
  onChange,
  allowAny,
}: {
  aircraft: DispatchAircraft[];
  fleet: Aircraft[];
  value: string;
  onChange: (value: string) => void;
  allowAny?: boolean;
}) {
  const groups: [DispatchAircraft["kind"], string][] = [
    ["jet", "Jets"],
    ["turboprop", "Turboprops"],
    ["piston", "Piston"],
  ];
  return (
    <select name="aircraft" value={value} onChange={(e) => onChange(e.target.value)}>
      {allowAny && <option value="">Any aircraft (dispatch picks)</option>}
      {fleet.length > 0 && (
        // Labelled like Flight Plan's picker, so the same aircraft reads the same.
        <optgroup label="My aircraft">
          {fleet.map((a) => (
            <option key={a.id} value={fleetValue(a.id)}>
              {a.registration}
              {a.icao_type ? ` (${a.icao_type})` : ""}
              {a.verified_at === null ? " — unverified" : ""}
            </option>
          ))}
        </optgroup>
      )}
      {groups.map(([kind, label]) => (
        <optgroup key={kind} label={label}>
          {aircraft
            .filter((a) => a.kind === kind)
            .map((a) => (
              <option key={a.icao} value={a.icao}>
                {a.icao} — {a.name}
              </option>
            ))}
        </optgroup>
      ))}
    </select>
  );
}

/** Same warning Flight Plan gives: a fleet aircraft's numbers may still be
 * the type template's, not this aeroplane's. */
function UnverifiedNote({ fleet, value }: { fleet: Aircraft[]; value: string }) {
  const id = fleetIdOf(value);
  const own = id === null ? undefined : fleet.find((a) => a.id === id);
  if (!own || own.verified_at !== null) return null;
  return (
    <span className="hint">
      ⚠ {own.registration}'s figures are unverified — book numbers, not this aeroplane.
    </span>
  );
}

function OfpView({
  ofp: o,
  view,
  onView,
  loadStatus,
  onLoadIntoPlan,
  onOpenFlightPlan,
}: {
  ofp: Ofp;
  view: ResultView;
  onView: (v: ResultView) => void;
  loadStatus: "idle" | "loading" | "loaded" | "failed";
  onLoadIntoPlan: () => void;
  onOpenFlightPlan: () => void;
}) {
  const g = o.general;
  const t = o.times;
  const f = o.fuel;
  const u = o.params.units.toUpperCase();
  const routeStr = `${o.origin.icao_code}/${o.origin.plan_rwy ?? ""} ${g.route} ${o.destination.icao_code}/${
    o.destination.plan_rwy ?? ""
  }`;
  const stats: [string, string][] = [
    ["Block", fmtT(t.sched_block)],
    ["Air time", fmtT(t.est_time_enroute)],
    ["Distance", `${num(g.route_distance)} nm`],
    ["Cruise", `${fl(g.initial_altitude)}${g.final_altitude !== g.initial_altitude ? "→" + g.final_altitude / 100 : ""}`],
    ["Block fuel", `${num(f.plan_ramp)} ${u.toLowerCase()}`],
    ["Avg wind", `${signed(g.avg_wind_comp)} kt`],
    ["Runways", `${o.origin.plan_rwy || "–"} / ${o.destination.plan_rwy || "–"}`],
    ["Alternate", o.alternate ? o.alternate.icao_code : "—"],
  ];
  const tabs: [ResultView, string][] = [
    ["text", "OFP"],
    ["summary", "Fuel & weights"],
    ["navlog", "Navlog"],
    ["wx", "Weather"],
    ["downloads", "Downloads & API"],
  ];

  return (
    <>
      {o.fun && (
        <div className="dispatch-fun">
          <b>🎲 {o.fun.theme_name}</b> — {o.fun.blurb}
        </div>
      )}
      <div className="dispatch-headline">
        <div>
          <div className="dispatch-callsign">{g.callsign}</div>
          <div className="hint">
            {o.aircraft.name}
            {g.airline_name ? ` · ${g.airline_name}` : ""} · {t.date_of_flight}
          </div>
        </div>
        <div className="dispatch-pair">
          <AirportEnd a={o.origin} time={utc(t.sched_out)} />
          <span>→</span>
          <AirportEnd a={o.destination} time={utc(t.sched_in)} />
        </div>
      </div>
      <div className="dispatch-stats">
        {stats.map(([k, v]) => (
          <div key={k}>
            <div className="hint">{k}</div>
            <div className="dispatch-stat">{v}</div>
          </div>
        ))}
      </div>
      <div className="dispatch-route">
        <code>{routeStr}</code>
        <div className="dispatch-actions">
          <CopyButton text={routeStr} />
          <button className="dispatch-load-btn" onClick={onLoadIntoPlan} disabled={loadStatus === "loading"}>
            {loadStatus === "loading"
              ? "Loading…"
              : loadStatus === "loaded"
                ? "Loaded ✓"
                : loadStatus === "failed"
                  ? "Couldn't load route"
                  : "Load into Flight Plan"}
          </button>
          {loadStatus === "loaded" && (
            <button type="button" onClick={onOpenFlightPlan}>
              Open Flight Plan →
            </button>
          )}
        </div>
      </div>
      <div className="dispatch-remarks">
        <div>
          Route: {o.params.route_source_name}
          {o.params.route_source_url && (
            <>
              {" — "}
              <a href={o.params.route_source_url} target="_blank" rel="noopener noreferrer">
                source
              </a>
            </>
          )}{" "}
          · Winds: {o.params.winds_source}
        </div>
        {g.dx_rmk.map((r) => (
          <div key={r}>{r}</div>
        ))}
        {g.warnings.map((r) => (
          <div key={r} className="dispatch-warn">
            ⚠ {r}
          </div>
        ))}
      </div>

      <div className="tap-tab-bar dispatch-tabs">
        {tabs.map(([id, label]) => (
          <button key={id} className={view === id ? "selected" : ""} onClick={() => onView(id)}>
            {label}
          </button>
        ))}
      </div>
      {view === "summary" && <FuelWeights o={o} />}
      {view === "navlog" && <Navlog o={o} />}
      {view === "wx" && (
        <>
          <WxBlock label="Departure" a={o.origin} metar={o.weather.orig_metar} taf={o.weather.orig_taf} />
          <WxBlock label="Destination" a={o.destination} metar={o.weather.dest_metar} taf={o.weather.dest_taf} />
          {o.alternate && (
            <WxBlock label="Alternate" a={o.alternate} metar={o.weather.altn_metar} taf={o.weather.altn_taf} />
          )}
        </>
      )}
      {view === "text" && <pre className="dispatch-pre">{o.text.plan_text}</pre>}
      {view === "downloads" && <Downloads o={o} />}
    </>
  );
}

function AirportEnd({ a, time }: { a: OfpAirport; time: string }) {
  return (
    <div>
      <b>{a.icao_code}</b>
      <div className="hint">{a.name}</div>
      <div>{time}</div>
    </div>
  );
}

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      onClick={() => {
        navigator.clipboard.writeText(text).then(() => {
          setCopied(true);
          window.setTimeout(() => setCopied(false), 1200);
        });
      }}
    >
      {copied ? "Copied" : "Copy"}
    </button>
  );
}

function FuelWeights({ o }: { o: Ofp }) {
  const f = o.fuel;
  const t = o.times;
  const w = o.weights;
  const u = o.params.units.toUpperCase();
  const fuelRows: [string, number, number | null, boolean?][] = [
    [`Trip ${o.destination.icao_code}`, f.enroute_burn, t.est_time_enroute],
    [`Contingency ${Math.round(f.contingency_pct * 100)}%`, f.contingency, t.contfuel_time],
    [`Alternate ${o.alternate?.icao_code ?? ""}`, f.alternate_burn, t.altn_time],
    ["Final reserve", f.reserve, t.reserve_time],
    ["Minimum takeoff", f.min_takeoff, null, true],
    ["Extra", f.extra, null],
    ["Takeoff fuel", f.plan_takeoff, t.endurance],
    ["Taxi", f.taxi, t.taxi_out],
    ["Block fuel", f.plan_ramp, null, true],
    ["Landing fuel", f.plan_landing, null],
  ];
  const weightRows: [string, number, number?][] = [
    ["Passengers", w.pax_count],
    ["Cargo", w.cargo],
    ["Payload", w.payload],
    ["Zero fuel", w.est_zfw, w.max_zfw],
    ["Takeoff", w.est_tow, w.max_tow],
    ["Landing", w.est_ldw, w.max_ldw],
  ];
  return (
    <>
      <h3>Fuel plan ({u})</h3>
      <table className="dispatch-num">
        <tbody>
          {fuelRows.map(([k, v, tm, sum]) => (
            <tr key={k} className={sum ? "dispatch-sum" : ""}>
              <td>{k}</td>
              <td>{num(v)}</td>
              <td>{tm != null ? fmtT(tm) : ""}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <h3>Weights ({u})</h3>
      <table className="dispatch-num">
        <thead>
          <tr>
            <th />
            <th>Planned</th>
            <th>Max</th>
          </tr>
        </thead>
        <tbody>
          {weightRows.map(([k, est, max]) => (
            <tr key={k} className={max != null && est > max ? "dispatch-over" : ""}>
              <td>{k}</td>
              <td>{num(est)}</td>
              <td>{num(max)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {w.limited_by && <p className="hint">Payload limited by {w.limited_by}</p>}
      <h3>Times (UTC)</h3>
      <table className="dispatch-num">
        <tbody>
          <tr>
            <td>Out / Off</td>
            <td>{utc(t.sched_out)}</td>
            <td>{utc(t.sched_off)}</td>
          </tr>
          <tr>
            <td>On / In</td>
            <td>{utc(t.sched_on)}</td>
            <td>{utc(t.sched_in)}</td>
          </tr>
        </tbody>
      </table>
    </>
  );
}

function Navlog({ o }: { o: Ofp }) {
  return (
    <div className="dispatch-navlog">
      <table className="dispatch-num">
        <thead>
          <tr>
            {["Via", "Fix", "Alt", "MT", "Wind", "Comp", "OAT", "TAS", "GS", "Leg", "Rem", "ETE", "Fuel rem"].map((h) => (
              <th key={h}>{h}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {o.navlog.fix.map((x, i) => (
            <tr key={i} className={x.type === "PSEUDO" ? "dispatch-pseudo" : ""}>
              <td>{x.via_airway}</td>
              <td title={x.name}>{x.ident}</td>
              <td>
                {x.stage === "CRZ" || x.altitude_feet >= 18000 ? fl(x.altitude_feet) : num(x.altitude_feet)}
                {x.step_climb_to ? ` ↑${x.step_climb_to}` : ""}
              </td>
              <td>{x.track_mag ?? ""}</td>
              <td>{x.wind_dir != null ? `${String(x.wind_dir).padStart(3, "0")}/${x.wind_spd}` : ""}</td>
              <td>{x.wind_component != null ? signed(x.wind_component) : ""}</td>
              <td>{x.oat ?? ""}</td>
              <td>{x.true_airspeed ?? ""}</td>
              <td>{x.groundspeed ?? ""}</td>
              <td>{x.distance}</td>
              <td>{x.distance_remaining}</td>
              <td>{fmtT(x.time_total)}</td>
              <td>{num(x.fuel_plan_onboard)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function WxBlock({ label, a, metar, taf }: { label: string; a: OfpAirport; metar?: string; taf?: string }) {
  return (
    <div className="dispatch-wx">
      <h3>
        {label} — {a.icao_code} {a.name}
        {a.flight_category && <span className={`dispatch-cat ${a.flight_category}`}>{a.flight_category}</span>}
      </h3>
      <pre className="dispatch-pre">{metar || "METAR not available"}</pre>
      {taf && <pre className="dispatch-pre">{taf}</pre>}
      <div className="hint">
        Planned runway {a.plan_rwy || "–"}
        {a.rwy_length ? ` · ${num(a.rwy_length)} ft` : ""}
        {a.rwy_headwind != null ? ` · headwind ${a.rwy_headwind} kt, crosswind ${a.rwy_crosswind} kt` : ""}
      </div>
    </div>
  );
}

/** myVATSIM's prefile form, filled in from the OFP. `raw` takes the
 * whole ICAO FPL message, the same link SimBrief builds. The form can't
 * read endurance from item 19, so it's passed separately as HHMM. The
 * pilot still logs in to VATSIM and reviews the plan before sending it. */
function vatsimPrefileUrl(o: Ofp): string {
  const q = new URLSearchParams({ raw: o.atc.flightplan_text });
  const mins = Math.round(o.times.endurance / 60);
  if (mins > 0) {
    q.set("fuel_time", `${String(Math.floor(mins / 60)).padStart(2, "0")}${String(mins % 60).padStart(2, "0")}`);
  }
  return `https://my.vatsim.net/pilots/flightplan?${q}`;
}

function Downloads({ o }: { o: Ofp }) {
  const fl = o.files;
  const user = o.params.user_id;
  const links: [string, string][] = [
    ["MSFS / P3D .pln", fl.pln.link],
    ["X-Plane .fms", fl.fms.link],
    ["OFP text", fl.text],
    ["JSON", fl.json],
    ["XML", fl.xml],
    ["Route .txt", fl.route.link],
  ];
  return (
    <>
      <h3>Downloads</h3>
      <div className="dispatch-links">
        {links.map(([label, href]) => (
          <a key={label} href={href} target="_blank" rel="noopener noreferrer">
            {label}
          </a>
        ))}
      </div>
      <h3>ATC flight plan</h3>
      <pre className="dispatch-pre">{o.atc.flightplan_text}</pre>
      <div className="dispatch-actions dispatch-links">
        <CopyButton text={o.atc.flightplan_text} />
        <a href={vatsimPrefileUrl(o)} target="_blank" rel="noopener noreferrer">
          File on VATSIM
        </a>
      </div>
      <h3>API</h3>
      <p className="hint">Fetch this OFP:</p>
      <pre className="dispatch-pre">GET {fl.json}</pre>
      {user ? (
        <>
          <p className="hint">
            Latest OFP for <b>{user}</b> (SimBrief-compatible):
          </p>
          <pre className="dispatch-pre">
            GET {DISPATCH_FETCHER_URL}?username={encodeURIComponent(user)}&amp;json=1
          </pre>
        </>
      ) : (
        <p className="hint">Set a Pilot ID to use the SimBrief-style fetcher endpoint.</p>
      )}
      <p className="hint">
        Full reference:{" "}
        <a href={DISPATCH_API_DOC_URL} target="_blank" rel="noopener noreferrer">
          API.md
        </a>
      </p>
    </>
  );
}
