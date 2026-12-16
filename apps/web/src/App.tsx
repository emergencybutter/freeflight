import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { API_BASE_URL, DATA_ON_DEVICE } from "./api";
import { beginLogin, captureAuthFromHash, fetchMe, fetchProviders, logout, type AuthProvider, type AuthUser } from "./auth";
import { fetchAirportDetail, fetchAirportProcedures, fetchAirspaceInBbox, fetchCycleManifest, fetchProcedureDetail, searchAirports } from "./data";
import { fetchAircraft, fetchFleet, type Aircraft, type AircraftDetail } from "./aircraft";
import { AircraftManager } from "./AircraftManager";
import { MapView, type MapViewHandle } from "./MapView";
import { fetchNotams } from "./notams";
import { loadPlan, savePlan } from "./persistence";
import { findCrossedAirspace } from "./planning/airspaceCrossing";
import { expandRoute } from "./planning/expandRoute";
import { DEFAULT_PROFILE, FlightPlanning } from "./planning/FlightPlanning";
import { buildResolvedProcedure, transitionOptions } from "./planning/procedureLookup";
import type { AircraftProfile, VerticalProfile } from "./planning/wasm";
import { PlateViewer } from "./PlateViewer";
import { computeRunwayWind, formatRunwayWind, pickFavoredRunway, type RunwayWind } from "./runwayWind";
import { buildShareUrl, clearSharedPlanFromUrl, hydrateSharedRoute, readSharedPlanFromLink, readSharedPlanFromUrl } from "./share";
import type { Ofp } from "./dispatch/api";
import { DispatchPane, flightPlanRouteString, type DispatchPrefill } from "./dispatch/DispatchPane";
import { airspaceInfoHtml, cwaInfoHtml, gairmetInfoHtml, pirepInfoHtml, sigmetInfoHtml } from "./tapInfo";
import type {
  Airport,
  AirportDetail as AirportDetailData,
  AirspaceVolume,
  Datis,
  MapTapResult,
  Metar,
  Notam,
  Procedure,
  ProcedureDetail as ProcedureDetailData,
  RouteState,
  RouteWaypoint,
  Taf,
} from "./types";
import { fetchDatis, fetchMetar, fetchTaf } from "./weather";
import "./App.css";

const EMPTY_ROUTE: RouteState = { departure: null, arrival: null, sid: null, star: null, middleTokens: [] };

// A sentinel value for `selectedProcedureId` (shared with the real
// procedure/SID/STAR ids it normally holds) meaning "show this airport's
// diagram instead of a procedure" — an airport diagram isn't a procedure
// (no transitions/legs, no route-builder "+"), so it's rendered by its
// own AirportDiagramPanel rather than ProcedurePanel, but reuses the same
// single-selection slot so picking a diagram and picking a procedure
// behave identically (only one detail panel showing at a time, cleared
// when a new airport is selected).
const AIRPORT_DIAGRAM_SELECTION = "__AIRPORT_DIAGRAM__";

// Above this width the map becomes a persistent left column with the
// info/flight-plan on the right; below it the views stack (map on top,
// info below), which is the original phone-first layout.
const WIDE_LAYOUT_QUERY = "(min-width: 900px)";

type TapTabId = "airport" | "waypoint" | "airspace" | "pireps" | "airmet" | "sigmet" | "cwa";
const TAP_TABS: { id: TapTabId; label: string }[] = [
  { id: "airport", label: "Airport" },
  { id: "waypoint", label: "Waypoint" },
  { id: "airspace", label: "Airspace" },
  { id: "pireps", label: "PIREPs" },
  { id: "airmet", label: "AIRMET" },
  { id: "sigmet", label: "SIGMET" },
  { id: "cwa", label: "CWA" },
];

export default function App() {
  // Restore the last flight plan once on mount (see persistence.ts) — the
  // route, aircraft profile, and user-waypoint counter survive a refresh.
  const [persisted] = useState(loadPlan);
  // A shared link (the Share button below, see share.ts) takes priority
  // over the locally-persisted plan — opening a link someone sent you
  // should show *their* plan, not silently merge with whatever you had
  // before. Read once via the same lazy-useState pattern as `persisted`;
  // the map's initial view is simple enough to use directly (below), but
  // the route needs async re-resolution (SID/STAR/airway detail), so it
  // starts empty and an effect further down hydrates it.
  const [sharedPlan] = useState(readSharedPlanFromUrl);
  const mapViewRef = useRef<MapViewHandle>(null);
  const [shareStatus, setShareStatus] = useState<"idle" | "copied">("idle");
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  // Sign-in state (see auth.ts). `user` null = signed out; `authProviders`
  // is whatever OAuth providers ff-api has configured (empty ⇒ sign-in is
  // off for this deployment, so the menu hides the login items entirely).
  const [user, setUser] = useState<AuthUser | null>(null);
  const [authProviders, setAuthProviders] = useState<AuthProvider[]>([]);
  const [cycleId, setCycleId] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // The startup manifest fetch is a single quick request, so there's no
  // byte-level progress to report — but if the origin is slow to answer
  // (cold server, large cycle still settling) we surface a "still
  // working" hint after a few seconds rather than leaving a dead screen.
  const [loadSlow, setLoadSlow] = useState(false);
  const [selectedAirport, setSelectedAirport] = useState<Airport | null>(null);
  const [selectedProcedureId, setSelectedProcedureId] = useState<string | null>(null);
  // In-app views rather than URL routes: `/aircraft` is the API prefix
  // nginx proxies to ff-api (DESIGN.md §9.5.8), so a route there would
  // break on refresh. Map/Flight Plan were already state for the same
  // kind of reason.
  const [view, setView] = useState<"map" | "plan" | "dispatch" | "aircraft">("map");
  // Which of the map tap tabs is showing, and the data from the most
  // recent tap (airspace/PIREP/AIRMET/SIGMET/CWA features at the point,
  // plus the nearest waypoint/navaid) — airport selection itself is
  // handled separately (selectedAirport below), since every tap selects
  // the closest airport unconditionally regardless of the active tab.
  const [activeTapTab, setActiveTapTab] = useState<TapTabId>("airport");
  const [mapTap, setMapTap] = useState<MapTapResult | null>(null);
  // How many user waypoints have been added this session — drives the
  // incrementing default name (USER1, USER2, …). Lives here rather than
  // in WaypointTab since that tab unmounts whenever another tap tab is
  // shown, which would otherwise reset the count.
  const [userWaypointCount, setUserWaypointCount] = useState(persisted.userWaypointCount ?? 0);

  // Closes the hamburger menu on an outside click or Escape — it has no
  // other dismiss affordance since it's a plain popup, not a <dialog>.
  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (!menuRef.current?.contains(e.target as Node)) setMenuOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  // Sign-in bootstrap (see auth.ts): grab a token the OAuth callback may
  // have left in the URL fragment, then resolve who (if anyone) we are and
  // which providers this deployment offers. Runs once on mount.
  useEffect(() => {
    captureAuthFromHash();
    let cancelled = false;
    fetchProviders().then((p) => {
      if (!cancelled) setAuthProviders(p);
    });
    fetchMe().then((u) => {
      if (!cancelled) setUser(u);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const handleLogout = () => {
    setMenuOpen(false);
    logout().finally(() => setUser(null));
  };

  // Responsive layout: wide = map is the left column, info/flight-plan on
  // the right; narrow = the original stacked layout (map on top).
  const mapPaneRef = useRef<HTMLDivElement>(null);
  const [isWide, setIsWide] = useState(() => window.matchMedia(WIDE_LAYOUT_QUERY).matches);
  useEffect(() => {
    const mq = window.matchMedia(WIDE_LAYOUT_QUERY);
    const onChange = () => setIsWide(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  // The map pane is drag-resized independently per orientation — its
  // width when it's the left column (wide), its height when it's the top
  // row (narrow) — so flipping between them keeps a sensible size for
  // each rather than reusing a pixel count that only fit the other axis.
  // null = use the CSS default (55% wide / 42vh tall).
  const [mapWidthPx, setMapWidthPx] = useState<number | null>(null);
  const [mapHeightPx, setMapHeightPx] = useState<number | null>(null);
  const startMapResize = (e: React.PointerEvent) => {
    e.preventDefault();
    const pane = mapPaneRef.current;
    if (!pane) return;
    const rect = pane.getBoundingClientRect();
    const wide = isWide;
    const startPos = wide ? e.clientX : e.clientY;
    const startSize = wide ? rect.width : rect.height;
    const max = (wide ? window.innerWidth : window.innerHeight) * 0.85;
    const onMove = (ev: PointerEvent) => {
      const delta = (wide ? ev.clientX : ev.clientY) - startPos;
      const next = Math.max(160, Math.min(max, startSize + delta));
      if (wide) setMapWidthPx(next);
      else setMapHeightPx(next);
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      document.body.style.userSelect = "";
    };
    document.body.style.userSelect = "none";
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };
  const mapPaneStyle: React.CSSProperties = isWide
    ? { flexBasis: mapWidthPx !== null ? `${mapWidthPx}px` : "55%" }
    : { flexBasis: mapHeightPx !== null ? `${mapHeightPx}px` : "42vh" };
  // Lifted out of FlightPlanning (rather than its own local state) so
  // MapView can draw the planned route too. Departure/arrival/SID/STAR
  // are dedicated slots (picked explicitly via FlightPlanning's route
  // builder) rather than positions in a flat token list — see
  // RouteState's doc comment in types.ts.
  const [route, setRoute] = useState<RouteState>(sharedPlan ? EMPTY_ROUTE : persisted.route ?? EMPTY_ROUTE);
  // Lifted out of FlightPlanning the same way route was — MapView reads
  // profile.cruise_altitude_ft to default its own winds-aloft altitude
  // selector to whatever the flight plan is actually using.
  const [profile, setProfile] = useState<AircraftProfile>(persisted.profile ?? DEFAULT_PROFILE);
  // Top of climb/descent, computed by FlightPlanning (it owns the winds
  // the vertical profile shares with the nav log) and reported back up
  // here so MapView can mark both points on the drawn route. Not
  // persisted — it's derived from the route and profile, which are.
  const [verticalProfile, setVerticalProfile] = useState<VerticalProfile | null>(null);
  // The signed-in pilot's fleet, and which aircraft the Flight Plan view
  // is planning with (null = the session-only profile, which is also the
  // signed-out path). Held here because both the Aircraft view and the
  // planner need it, and the detail — including performance tables — is
  // fetched once per selection rather than per render.
  const [fleet, setFleet] = useState<Aircraft[]>([]);
  const [selectedAircraftId, setSelectedAircraftId] = useState<number | null>(null);
  const [selectedAircraft, setSelectedAircraft] = useState<AircraftDetail | null>(null);
  const [fleetVersion, setFleetVersion] = useState(0);
  // Stable identity: this is a dependency of AircraftManager's own
  // callbacks, and an inline arrow here re-created them every render.
  const bumpFleetVersion = useCallback(() => setFleetVersion((v) => v + 1), []);

  useEffect(() => {
    if (!user) {
      setFleet([]);
      setSelectedAircraftId(null);
      return;
    }
    let cancelled = false;
    fetchFleet()
      .then((list) => {
        if (!cancelled) setFleet(list);
      })
      .catch(() => {
        if (!cancelled) setFleet([]);
      });
    return () => {
      cancelled = true;
    };
  }, [user, fleetVersion]);

  // Re-fetched on every fleet change too, so edits made in the Aircraft
  // view flow straight into the plan without re-selecting.
  useEffect(() => {
    if (selectedAircraftId === null) {
      setSelectedAircraft(null);
      return;
    }
    let cancelled = false;
    fetchAircraft(selectedAircraftId)
      .then((detail) => {
        if (!cancelled) setSelectedAircraft(detail);
      })
      .catch(() => {
        // Deleted or no longer ours: fall back to the session profile
        // rather than planning against a stale copy.
        if (!cancelled) {
          setSelectedAircraft(null);
          setSelectedAircraftId(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedAircraftId, fleetVersion]);
  // Persist the plan whenever it changes so a refresh restores it. Cheap
  // (one small JSON blob) and best-effort — see persistence.ts.
  useEffect(() => {
    savePlan({ route, profile, userWaypointCount });
  }, [route, profile, userWaypointCount]);
  // Restores a shared link's route (see share.ts) once on mount — re-
  // resolves SID/STAR/airway detail the same way a manual pick would,
  // so this runs after everything it needs (fetchProcedureOptions etc.)
  // is available, same as any other data-fetching effect here. Clears
  // the `?p=` param once done (success or failure) so a later refresh
  // doesn't silently re-apply a stale shared plan over whatever the user
  // has since changed.
  useEffect(() => {
    if (!sharedPlan) return;
    let cancelled = false;
    hydrateSharedRoute(sharedPlan.route)
      .then((hydrated) => {
        if (!cancelled) setRoute(hydrated);
      })
      .catch((err: unknown) => console.warn("couldn't restore the shared route", err))
      .finally(() => {
        if (!cancelled) clearSharedPlanFromUrl();
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // One-shot pre-fill pushed into Dispatch when the user clicks "Dispatch →"
  // from Flight Plan, and a counter bumped whenever an OFP is loaded into
  // Flight Plan so FlightPlanning switches to IFR mode.
  const [dispatchPrefill, setDispatchPrefill] = useState<DispatchPrefill | null>(null);
  const [dispatchIfrSeq, setDispatchIfrSeq] = useState(0);

  // Dispatch's "Load into Flight Plan": an OFP's EFB link carries the
  // route in share-link form (ff-dispatch's efb.rs), every fix as an
  // explicit lat/lon point, so it hydrates like any shared plan. Also
  // carries the OFP's planned cruise altitude so winds-aloft correction
  // and TOC/TOD markers work immediately. On a narrow screen the map isn't
  // beside the Dispatch tab, so go to the plan.
  const loadDispatchIntoPlan = useCallback(
    async (ofp: Ofp, opts?: { navigate?: boolean }) => {
      const plan = readSharedPlanFromLink(ofp.files.efb);
      if (!plan) return false;
      try {
        setRoute(await hydrateSharedRoute(plan.route));
        if (ofp.general.initial_altitude > 0) {
          setProfile((prev) => ({ ...prev, cruise_altitude_ft: ofp.general.initial_altitude }));
        }
        setDispatchIfrSeq((n) => n + 1);
        mapViewRef.current?.flyTo(plan.map);
        if (!isWide && opts?.navigate !== false) setView("plan");
        return true;
      } catch (err) {
        console.warn("couldn't load the dispatch route", err);
        return false;
      }
    },
    [isWide],
  );

  const openRouteInDispatch = useCallback(() => {
    setDispatchPrefill((prev) => ({
      orig: route.departure?.ident ?? "",
      dest: route.arrival?.ident ?? "",
      route: flightPlanRouteString(route),
      seq: (prev?.seq ?? 0) + 1,
    }));
    setView("dispatch");
  }, [route]);
  const expandedMiddle = useMemo(() => {
    const before = (route.sid && route.sid.points[route.sid.points.length - 1]) ?? route.departure;
    const after = route.star?.points[0] ?? route.arrival;
    return expandRoute(route.middleTokens, before, after);
  }, [route.middleTokens, route.sid, route.departure, route.star, route.arrival]);
  const routePoints = useMemo<RouteWaypoint[]>(
    () => [
      ...(route.departure ? [route.departure] : []),
      ...(route.sid?.points ?? []),
      ...expandedMiddle.points,
      ...(route.star?.points ?? []),
      ...(route.arrival ? [route.arrival] : []),
    ],
    [route.departure, route.sid, expandedMiddle, route.star, route.arrival],
  );

  // Which real Class B/C/D + Special Use Airspace volumes the route's
  // legs actually pass through — computed here (rather than inside
  // FlightPlanning) since it needs the same bbox-filtered fetch MapView
  // already relies on for the airspace overlay. Always computed
  // regardless of VFR/IFR (cheap, and FlightPlanning decides whether to
  // show it) so flipping that toggle doesn't need a refetch.
  const [airspaceCrossings, setAirspaceCrossings] = useState<AirspaceVolume[]>([]);
  useEffect(() => {
    if (routePoints.length < 2) {
      setAirspaceCrossings([]);
      return;
    }
    let cancelled = false;
    const lats = routePoints.map((p) => p.lat);
    const lons = routePoints.map((p) => p.lon);
    const bbox = [Math.min(...lons), Math.min(...lats), Math.max(...lons), Math.max(...lats)].join(",");
    fetchAirspaceInBbox(bbox)
      .then((volumes) => {
        if (!cancelled) setAirspaceCrossings(findCrossedAirspace(routePoints, volumes));
      })
      .catch((err: unknown) => console.warn("couldn't check the route against airspace boundaries", err));
    return () => {
      cancelled = true;
    };
  }, [routePoints]);

  useEffect(() => {
    // Web assumes connectivity to ff-api (DESIGN.md §8): if this first
    // fetch fails there's nothing to fall back to — fail visibly.
    const slowTimer = setTimeout(() => setLoadSlow(true), 4000);
    fetchCycleManifest()
      .then((manifest) => setCycleId(manifest.cycle_id))
      .catch((err: unknown) => setLoadError(err instanceof Error ? err.message : String(err)))
      .finally(() => clearTimeout(slowTimer));
    return () => clearTimeout(slowTimer);
  }, []);

  const selectAirport = (airport: Airport | null) => {
    setSelectedAirport(airport);
    setSelectedProcedureId(null);
  };

  // Explicit search picks (unlike direct map taps) center the map on the
  // chosen airport without zooming out if the pilot is already zoomed closer.
  const selectAirportFromSearch = (airport: Airport) => {
    selectAirport(airport);
    mapViewRef.current?.flyTo({ center: { lat: airport.lat, lon: airport.lon }, minZoom: 9 });
  };

  const centerOnSelectedAirport = () => {
    if (!selectedAirport) return;
    mapViewRef.current?.flyTo({ center: { lat: selectedAirport.lat, lon: selectedAirport.lon }, minZoom: 9 });
  };

  // Same Airport -> RouteWaypoint shape AirportSlot/addResult already
  // use in FlightPlanning.tsx (ident/name/lat/lon/elevation) — kept in
  // sync with that rather than introducing a second conversion.
  const airportToWaypoint = (airport: Airport): RouteWaypoint => ({
    ident: airport.icao,
    name: airport.name,
    lat: airport.lat,
    lon: airport.lon,
    elevation_ft: airport.elevation_ft,
  });
  const setSelectedAirportAsDeparture = () => {
    if (!selectedAirport) return;
    setRoute({ ...route, departure: airportToWaypoint(selectedAirport), sid: null });
  };
  const setSelectedAirportAsArrival = () => {
    if (!selectedAirport) return;
    setRoute({ ...route, arrival: airportToWaypoint(selectedAirport), star: null });
  };
  const addSelectedAirportToFlightPlan = () => {
    if (!selectedAirport) return;
    setRoute({
      ...route,
      middleTokens: [...route.middleTokens, { kind: "point", point: airportToWaypoint(selectedAirport) }],
    });
  };

  // Builds a link encoding the current route plus the map's live chart
  // kind/center/zoom (read on demand from MapView, not continuously
  // synced — see MapViewHandle) and copies it to the clipboard. Falls
  // back to a prompt() if the Clipboard API is unavailable/denied, so
  // the link is still reachable (copy-paste from the dialog) rather than
  // silently failing.
  const handleShare = () => {
    const mapView = mapViewRef.current?.getViewState() ?? {
      chartKind: null,
      center: { lat: 39.5, lon: -98.35 },
      zoom: 4,
    };
    const url = buildShareUrl(route, mapView);
    const showCopied = () => {
      setShareStatus("copied");
      setTimeout(() => setShareStatus("idle"), 1500);
    };
    if (navigator.clipboard?.writeText) {
      navigator.clipboard
        .writeText(url)
        .then(showCopied)
        .catch(() => window.prompt("Copy this link:", url));
    } else {
      window.prompt("Copy this link:", url);
    }
  };

  if (loadError && DATA_ON_DEVICE) {
    return (
      <div className="error">
        No data cycle on this device yet. Download one from the app's Data screen, then come back.
        <br />
        <span className="hint">{loadError}</span>
      </div>
    );
  }

  if (loadError) {
    return (
      <div className="error">
        Can't reach ff-api at {API_BASE_URL} — this client has no offline mode (see DESIGN.md §8).
        <br />
        Start it with <code>cargo run -p ff-api</code> (and publish a cycle first with <code>cargo run -p ff-etl</code>).
        <br />
        <span className="hint">{loadError}</span>
      </div>
    );
  }

  if (!cycleId) {
    return (
      <div className="loading">
        <div className="loading-card">
          <div className="loading-title">Loading freeflight</div>
          <div className="loading-bar" role="progressbar" aria-label="Loading" />
          <div className="loading-status">Connecting to ff-api…</div>
          {loadSlow && (
            <div className="loading-hint">
              Still connecting to {API_BASE_URL} — the server may be waking up or the data cycle is
              large. Hang tight.
            </div>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="app-layout" data-view={view}>
      <div className="sync-status">
        <QuickChartLinks route={route} />
        <span className="view-toggle">
          <button className={view === "map" ? "selected" : ""} onClick={() => setView("map")}>
            Map
          </button>
          <button className={view === "plan" ? "selected" : ""} onClick={() => setView("plan")}>
            Flight Plan
          </button>
          <div className="menu-anchor" ref={menuRef}>
            <button
              className={view === "dispatch" || view === "aircraft" ? "icon-button selected" : "icon-button"}
              aria-label="Menu"
              aria-haspopup="menu"
              aria-expanded={menuOpen}
              onClick={() => setMenuOpen((open) => !open)}
            >
              <MenuIcon />
            </button>
            {menuOpen && (
              <div className="menu-popup" role="menu">
                <button
                  role="menuitem"
                  className={view === "dispatch" ? "selected" : ""}
                  aria-current={view === "dispatch" ? "page" : undefined}
                  onClick={() => {
                    setView("dispatch");
                    setMenuOpen(false);
                  }}
                >
                  Dispatch
                </button>
                <button
                  role="menuitem"
                  className={view === "aircraft" ? "selected" : ""}
                  aria-current={view === "aircraft" ? "page" : undefined}
                  onClick={() => {
                    setView("aircraft");
                    setMenuOpen(false);
                  }}
                >
                  Aircraft
                </button>
                <div className="menu-divider" role="separator" />
                <button role="menuitem" onClick={handleShare}>
                  {shareStatus === "copied" ? "Copied!" : "Share"}
                </button>
                <button role="menuitem" onClick={() => window.location.assign("/about")}>
                  About
                </button>
                <div className="menu-divider" role="separator" />
                <button
                  role="menuitem"
                  onClick={() => window.location.assign("/settings")}
                >
                  Settings
                </button>
                {user ? (
                  <button role="menuitem" onClick={handleLogout}>
                    Log out{user.name ? ` (${user.name})` : ""}
                  </button>
                ) : (
                  authProviders.map((p) => (
                    <button key={p.id} role="menuitem" onClick={() => beginLogin(p.id)}>
                      Log in with {p.display_name} <span className="menu-beta">beta</span>
                    </button>
                  ))
                )}
              </div>
            )}
          </div>
        </span>
      </div>
      {/* The workspace is a two-pane split: the map, and the info/
          flight-plan panel. Wide → side by side (map left); narrow →
          stacked (map top). The map is kept mounted always (App toggles
          the right panel's contents, not the map) so `visible` is true
          whenever it's actually shown; the right panel keeps both the
          map-info and Flight Plan mounted, toggling visibility via CSS,
          so the Flight Plan view's own local state survives switching. */}
      <div className="workspace">
        <div className="workspace-map" style={mapPaneStyle} ref={mapPaneRef}>
          <MapView
            ref={mapViewRef}
            selectedAirport={selectedAirport}
            onSelectAirport={selectAirport}
            onMapTap={setMapTap}
            selectedProcedureId={selectedProcedureId}
            visible={isWide || view === "map"}
            route={routePoints}
            verticalProfile={verticalProfile}
            preferredAltitudeFt={profile.cruise_altitude_ft}
            initialView={sharedPlan?.map}
            butterlogDiscordId={user?.provider === "discord" ? user.subject : null}
          />
        </div>
        <div
          className="workspace-resizer"
          onPointerDown={startMapResize}
          role="separator"
          aria-orientation={isWide ? "vertical" : "horizontal"}
          aria-label="Resize map"
        />
        <div className="workspace-panel">
          <div className="map-info" style={{ display: view === "map" ? "flex" : "none" }}>
            <div className="tap-tab-bar">
              {TAP_TABS.map((tab) => {
                const count =
                  mapTap === null
                    ? null
                    : tab.id === "airspace"
                      ? mapTap.airspace.length
                      : tab.id === "pireps"
                        ? mapTap.pireps.length
                        : tab.id === "airmet"
                          ? mapTap.gairmets.length
                          : tab.id === "sigmet"
                            ? mapTap.sigmets.length
                            : tab.id === "cwa"
                              ? mapTap.cwas.length
                              : null;
                const isHazard =
                  tab.id === "pireps" || tab.id === "airmet" || tab.id === "sigmet" || tab.id === "cwa";
                const empty = count === 0;
                const cls = [
                  activeTapTab === tab.id ? "selected" : "",
                  empty ? "tap-tab-empty" : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                return (
                  <button key={tab.id} className={cls} onClick={() => setActiveTapTab(tab.id)}>
                    {tab.label}
                    {count !== null && count > 0 && (
                      <span className={isHazard ? "tap-tab-badge tap-tab-badge-hazard" : "tap-tab-badge"}>
                        {count}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
            {activeTapTab === "airport" && (
              <>
                <AirportActionBar
                  selectedAirport={selectedAirport}
                  isDeparture={selectedAirport !== null && selectedAirport.icao === route.departure?.ident}
                  isArrival={selectedAirport !== null && selectedAirport.icao === route.arrival?.ident}
                  onSelectAirport={selectAirportFromSearch}
                  onCenterAirport={centerOnSelectedAirport}
                  onSetDeparture={setSelectedAirportAsDeparture}
                  onSetArrival={setSelectedAirportAsArrival}
                  onAddToFlightPlan={addSelectedAirportToFlightPlan}
                />
                <div className="layout">
                  {selectedAirport && (
                    <AirportPanel
                      icao={selectedAirport.icao}
                      selectedProcedureId={selectedProcedureId}
                      onSelectProcedure={setSelectedProcedureId}
                    />
                  )}
                  {selectedProcedureId === AIRPORT_DIAGRAM_SELECTION && selectedAirport && (
                    <AirportDiagramPanel icao={selectedAirport.icao} />
                  )}
                  {selectedProcedureId && selectedProcedureId !== AIRPORT_DIAGRAM_SELECTION && (
                    <ProcedurePanel procedureId={selectedProcedureId} route={route} onRouteChange={setRoute} />
                  )}
                </div>
              </>
            )}
            {activeTapTab === "waypoint" && (
              <WaypointTab
                mapTap={mapTap}
                route={route}
                onRouteChange={setRoute}
                userWaypointCount={userWaypointCount}
                onAddUserWaypoint={() => setUserWaypointCount((n) => n + 1)}
              />
            )}
            {activeTapTab === "airspace" && (
              <TapInfoTab items={mapTap?.airspace ?? []} formatter={airspaceInfoHtml} emptyText="No airspace at the last tap." />
            )}
            {activeTapTab === "pireps" && (
              <TapInfoTab items={mapTap?.pireps ?? []} formatter={pirepInfoHtml} emptyText="No PIREP at the last tap." />
            )}
            {activeTapTab === "airmet" && (
              <TapInfoTab items={mapTap?.gairmets ?? []} formatter={gairmetInfoHtml} emptyText="No G-AIRMET at the last tap." />
            )}
            {activeTapTab === "sigmet" && (
              <TapInfoTab items={mapTap?.sigmets ?? []} formatter={sigmetInfoHtml} emptyText="No SIGMET at the last tap." />
            )}
            {activeTapTab === "cwa" && (
              <TapInfoTab items={mapTap?.cwas ?? []} formatter={cwaInfoHtml} emptyText="No CWA at the last tap." />
            )}
          </div>
          <div className="dispatch-pane" style={{ display: view === "dispatch" ? "flex" : "none" }}>
            <DispatchPane
              active={view === "dispatch"}
              onLoadIntoFlightPlan={loadDispatchIntoPlan}
              onOpenFlightPlan={() => setView("plan")}
              flightPlanRoute={route}
              prefill={dispatchPrefill}
              fleet={fleet}
              selectedAircraftId={selectedAircraftId}
              selectedAircraft={selectedAircraft}
              onSelectAircraft={setSelectedAircraftId}
            />
          </div>
          <div className="aircraft-pane" style={{ display: view === "aircraft" ? "flex" : "none" }}>
            <AircraftManager signedIn={user !== null} onFleetChanged={bumpFleetVersion} />
          </div>
          <div className="flight-plan-pane" style={{ display: view === "plan" ? "flex" : "none" }}>
            <FlightPlanning
              route={route}
              onRouteChange={setRoute}
              points={routePoints}
              warnings={expandedMiddle.warnings}
              airspaceCrossings={airspaceCrossings}
              profile={profile}
              onProfileChange={setProfile}
              onVerticalProfileChange={setVerticalProfile}
              fleet={fleet}
              selectedAircraft={selectedAircraft}
              onSelectAircraft={setSelectedAircraftId}
              ifrSignal={dispatchIfrSeq}
              onOpenInDispatch={openRouteInDispatch}
            />
          </div>
        </div>
      </div>
      <div className="status-footer">
        Cycle {cycleId} · {DATA_ON_DEVICE ? "on this device" : `live from ff-api at ${API_BASE_URL}`}
      </div>
    </div>
  );
}

/** Quick links to the departure/arrival airport diagrams and the SID/
 * STAR plates, shown in the top bar next to the Map/Flight Plan toggle —
 * that bar is the one piece of chrome visible from both views, so a link
 * set while building the route in Flight Plan stays reachable after
 * switching to Map, and vice versa. Clicking one opens the exact same
 * full-page overlay ProcedurePanel/AirportDiagramPanel's "Full Page"
 * button does (`dtpp-chart-frame-expanded`, fixed over the whole
 * viewport) — reused directly here rather than each panel's own local
 * `chartExpanded` toggle, since a quick link isn't tied to any specific
 * panel being mounted.
 *
 * The SID/STAR chart URLs ride along on `route.sid`/`route.star` already
 * (see ResolvedProcedureRef/buildResolvedProcedure) — no fetch needed. Airport
 * diagram URLs aren't on RouteWaypoint, so departure/arrival each get
 * their own AirportDetail fetch, reset synchronously on every ident
 * change so a link never shows one airport's label pointing at the
 * previous airport's still-cached PDF while the new fetch is in flight. */
function MenuIcon() {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
      <line x1="4" y1="6" x2="20" y2="6" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
      <line x1="4" y1="12" x2="20" y2="12" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
      <line x1="4" y1="18" x2="20" y2="18" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

function QuickChartLinks({ route }: { route: RouteState }) {
  const [departureDiagramUrl, setDepartureDiagramUrl] = useState<string | null>(null);
  const [arrivalDiagramUrl, setArrivalDiagramUrl] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<{ url: string; title: string } | null>(null);

  useEffect(() => {
    const ident = route.departure?.ident ?? null;
    setDepartureDiagramUrl(null);
    if (!ident) return;
    let cancelled = false;
    fetchAirportDetail(ident)
      .then((d) => {
        if (!cancelled) setDepartureDiagramUrl(d.airport_diagram_url);
      })
      .catch(() => {
        if (!cancelled) setDepartureDiagramUrl(null);
      });
    return () => {
      cancelled = true;
    };
  }, [route.departure?.ident]);

  useEffect(() => {
    const ident = route.arrival?.ident ?? null;
    setArrivalDiagramUrl(null);
    if (!ident) return;
    let cancelled = false;
    fetchAirportDetail(ident)
      .then((d) => {
        if (!cancelled) setArrivalDiagramUrl(d.airport_diagram_url);
      })
      .catch(() => {
        if (!cancelled) setArrivalDiagramUrl(null);
      });
    return () => {
      cancelled = true;
    };
  }, [route.arrival?.ident]);

  const links: { key: string; label: string; url: string }[] = [];
  if (route.departure && departureDiagramUrl) {
    links.push({ key: "dep", label: `${route.departure.ident} Diagram`, url: departureDiagramUrl });
  }
  if (route.sid?.chartUrl) {
    links.push({ key: "sid", label: `${route.sid.procedureIdent} Chart`, url: route.sid.chartUrl });
  }
  if (route.star?.chartUrl) {
    links.push({ key: "star", label: `${route.star.procedureIdent} Chart`, url: route.star.chartUrl });
  }
  if (route.arrival && arrivalDiagramUrl) {
    links.push({ key: "arr", label: `${route.arrival.ident} Diagram`, url: arrivalDiagramUrl });
  }

  if (links.length === 0) return null;

  return (
    <>
      <span className="quick-chart-links">
        {links.map((l) => (
          <button key={l.key} onClick={() => setExpanded({ url: l.url, title: l.label })}>
            {l.label}
          </button>
        ))}
      </span>
      {expanded && (
        <PlateViewer
          url={expanded.url}
          title={expanded.title}
          expanded
          onToggleExpanded={() => setExpanded(null)}
          collapseLabel="Close"
        />
      )}
    </>
  );
}

/** The Waypoint tap tab: a tap proposes two waypoints to drop into the
 * route builder's middle fixes list — the nearest real waypoint/navaid
 * (fetched server-side — see MapView's tap handler), and the tapped
 * point itself as a lat/lon "user" waypoint (named freely, defaulting to
 * USER). Both add the same `{ kind: "point", point: {...} }` shape
 * AirportActionBar's "Add to Flight Plan" and the route builder's ident
 * search already build. */
function WaypointTab({
  mapTap,
  route,
  onRouteChange,
  userWaypointCount,
  onAddUserWaypoint,
}: {
  mapTap: MapTapResult | null;
  route: RouteState;
  onRouteChange: (route: RouteState) => void;
  userWaypointCount: number;
  onAddUserWaypoint: () => void;
}) {
  const nearestFix = mapTap?.nearestFix ?? null;
  const lngLat = mapTap?.lngLat ?? null;
  const defaultUserIdent = `USER${userWaypointCount + 1}`;
  const [userIdent, setUserIdent] = useState(defaultUserIdent);
  // Reset to the next default (USER1, USER2, …) whenever a fresh point is
  // tapped or the count changes after an add — rather than carrying over
  // whatever was typed for the previous one.
  useEffect(() => {
    setUserIdent(defaultUserIdent);
  }, [lngLat?.lat, lngLat?.lng, defaultUserIdent]);

  const addPoint = (point: RouteWaypoint) =>
    onRouteChange({ ...route, middleTokens: [...route.middleTokens, { kind: "point", point }] });

  if (!mapTap || !lngLat) {
    return (
      <div className="tap-info-tab">
        <p className="hint">Tap the map to propose the nearest waypoint or a user waypoint at that point.</p>
      </div>
    );
  }

  return (
    <div className="tap-info-tab">
      {nearestFix ? (
        <div className="tap-info-item">
          <h2>
            {nearestFix.kind === "WAYPOINT" ? "Waypoint" : nearestFix.kind}: {nearestFix.ident}
            <button
              className="add-procedure-button"
              onClick={() => addPoint({ ident: nearestFix.ident, name: null, lat: nearestFix.lat, lon: nearestFix.lon })}
              aria-label={`Add ${nearestFix.ident} to Flight Plan`}
            >
              +
            </button>
          </h2>
          <p className="hint">
            Nearest · {nearestFix.lat.toFixed(4)}, {nearestFix.lon.toFixed(4)}
          </p>
        </div>
      ) : (
        <p className="hint">No waypoint or navaid near the last tap.</p>
      )}

      <div className="tap-info-item">
        <h2>
          User waypoint
          <button
            className="add-procedure-button"
            onClick={() => {
              addPoint({ ident: userIdent.trim() || defaultUserIdent, name: null, lat: lngLat.lat, lon: lngLat.lng });
              onAddUserWaypoint();
            }}
            aria-label="Add user waypoint to Flight Plan"
          >
            +
          </button>
        </h2>
        <p className="hint">
          {lngLat.lat.toFixed(4)}, {lngLat.lng.toFixed(4)}
        </p>
        <label className="user-waypoint-name">
          Name
          <input type="text" value={userIdent} onChange={(e) => setUserIdent(e.target.value)} />
        </label>
      </div>
    </div>
  );
}

/** The Airspace/PIREPs/AIRMET/SIGMET/CWA tap tabs: one card per feature
 * found at the last map tap, rendered from the same pre-escaped HTML
 * fragments (tapInfo.ts) the removed MapLibre Popups used to show —
 * reused as-is rather than re-deriving the formatting logic as JSX. */
function TapInfoTab({
  items,
  formatter,
  emptyText,
}: {
  items: Record<string, unknown>[];
  formatter: (props: Record<string, unknown>) => string;
  emptyText: string;
}) {
  if (items.length === 0) {
    return (
      <div className="tap-info-tab">
        <p className="hint">{emptyText}</p>
      </div>
    );
  }
  return (
    <div className="tap-info-tab">
      {items.map((props, i) => (
        // eslint-disable-next-line react/no-array-index-key -- these
        // rows have no stable id of their own across taps; the tap
        // itself (not this list) is the thing that changes over time.
        <div key={i} className="tap-info-item" dangerouslySetInnerHTML={{ __html: formatter(props) }} />
      ))}
    </div>
  );
}

/** The map tab's bottom bar: shows the selected airport and lets it be
 * changed by tapping the label, replacing what used to be a separate
 * always-visible search panel — tapping swaps the label for a search
 * input (same debounced /data/search this replaces), and picking a
 * result swaps back to label mode. The three route-builder actions
 * stay visible either way, just disabled with nothing selected. */
function AirportActionBar({
  selectedAirport,
  isDeparture,
  isArrival,
  onSelectAirport,
  onCenterAirport,
  onSetDeparture,
  onSetArrival,
  onAddToFlightPlan,
}: {
  selectedAirport: Airport | null;
  isDeparture: boolean;
  isArrival: boolean;
  onSelectAirport: (airport: Airport) => void;
  onCenterAirport: () => void;
  onSetDeparture: () => void;
  onSetArrival: () => void;
  onAddToFlightPlan: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<Airport[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!editing) return;
    const q = query.trim();
    if (q.length < 2) {
      setResults([]);
      setError(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      searchAirports(q)
        .then((airports) => {
          if (cancelled) return;
          setResults(airports);
          setError(null);
        })
        .catch((err: unknown) => {
          if (cancelled) return;
          setError(err instanceof Error ? err.message : String(err));
        });
    }, 200);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query, editing]);

  const pick = (airport: Airport) => {
    onSelectAirport(airport);
    setEditing(false);
    setQuery("");
    setResults([]);
  };

  return (
    <div className="airport-action-bar">
      {editing ? (
        <span className="airport-action-bar-search">
          <input
            className="airport-search"
            type="search"
            placeholder="Search ident or name (e.g. KSFO, O'Hare)…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            // A blur fired by clicking a result button would otherwise
            // close the dropdown before that click's onClick ever runs
            // — deferring the revert-to-label lets the click land first.
            onBlur={() => setTimeout(() => setEditing(false), 150)}
            autoFocus
          />
          {error && <p className="hint">search failed: {error}</p>}
          {results.length > 0 && (
            <ul className="airport-action-bar-results">
              {results.map((a) => (
                <li key={a.icao}>
                  <button onClick={() => pick(a)}>
                    <strong>{a.icao}</strong> {a.iata ? `(${a.iata})` : ""} — <span className="airport-name">{a.name}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </span>
      ) : (
        <button className="airport-action-bar-label" onClick={() => setEditing(true)}>
          {selectedAirport ? `${selectedAirport.icao} — ${selectedAirport.name}` : "No airport selected — tap to search"}
        </button>
      )}
      <span className="view-toggle">
        <button
          type="button"
          disabled={!selectedAirport}
          onClick={onCenterAirport}
          title="Center map on selected airport"
          aria-label="Center map on selected airport"
        >
          Center
        </button>
        <button className={isDeparture ? "selected" : ""} disabled={!selectedAirport} onClick={onSetDeparture}>
          Set as Departure
        </button>
        <button className={isArrival ? "selected" : ""} disabled={!selectedAirport} onClick={onSetArrival}>
          Set as Arrival
        </button>
        <button disabled={!selectedAirport} onClick={onAddToFlightPlan} aria-label="Add to Flight Plan">
          +
        </button>
      </span>
    </div>
  );
}

type AirportSubTab = "weather" | "procedures" | "info" | "notams";

function AirportPanel({
  icao,
  selectedProcedureId,
  onSelectProcedure,
}: {
  icao: string;
  selectedProcedureId: string | null;
  onSelectProcedure: (id: string) => void;
}) {
  const [detail, setDetail] = useState<AirportDetailData | null>(null);
  const [procedures, setProcedures] = useState<Procedure[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [activeSubTab, setActiveSubTab] = useState<AirportSubTab>("weather");

  // Weather & NOTAMs live here (rather than inside leaf sub-tabs) so the
  // header flight-category pill, Runways wind components, and sub-tab counts
  // are available immediately and survive switching sub-tabs without refetching.
  const [metar, setMetar] = useState<Metar | null>(null);
  const [taf, setTaf] = useState<Taf | null>(null);
  const [datis, setDatis] = useState<Datis[]>([]);
  const [wxLoading, setWxLoading] = useState(true);
  const [wxError, setWxError] = useState<string | null>(null);

  const [notams, setNotams] = useState<Notam[] | null>(null);
  const [notamsLoading, setNotamsLoading] = useState(true);
  const [notamsError, setNotamsError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setDetail(null);
    setError(null);
    Promise.all([fetchAirportDetail(icao), fetchAirportProcedures(icao)])
      .then(([airportDetail, procedureList]) => {
        if (cancelled) return;
        setDetail(airportDetail);
        setProcedures(procedureList);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [icao]);

  useEffect(() => {
    let cancelled = false;
    setWxLoading(true);
    setWxError(null);
    setMetar(null);
    setTaf(null);
    setDatis([]);
    Promise.all([fetchMetar(icao), fetchTaf(icao)])
      .then(([m, t]) => {
        if (cancelled) return;
        setMetar(m);
        setTaf(t);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setWxError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setWxLoading(false);
      });
    // ATIS degrades on its own — most airports have none, so its absence
    // or failure shouldn't surface as a weather error.
    fetchDatis(icao)
      .then((d) => {
        if (!cancelled) setDatis(d);
      })
      .catch(() => {
        if (!cancelled) setDatis([]);
      });
    return () => {
      cancelled = true;
    };
  }, [icao]);

  useEffect(() => {
    let cancelled = false;
    setNotamsLoading(true);
    setNotamsError(null);
    setNotams(null);
    fetchNotams(icao)
      .then((list) => {
        if (!cancelled) setNotams(list);
      })
      .catch((err: unknown) => {
        if (!cancelled) setNotamsError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setNotamsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [icao]);

  if (error) {
    return (
      <div className="panel airport-detail">
        <p className="hint">Failed to load {icao}: {error}</p>
      </div>
    );
  }
  if (!detail) {
    return (
      <div className="panel airport-detail">
        <p className="hint">loading…</p>
      </div>
    );
  }

  const byKind = (kind: string) => procedures.filter((p) => p.kind === kind);
  const procedureCount = procedures.length + (detail.airport_diagram_url ? 1 : 0);
  const freqPriority = ["CTAF", "UNICOM", "TWR", "GND", "CLNC DEL", "ATIS", "AWOS", "APP", "DEP", "OTHER"];
  const sortedFrequencies = [...detail.frequencies].sort(
    (a, b) => freqPriority.indexOf(a.kind) - freqPriority.indexOf(b.kind),
  );
  const favoredRunway =
    metar && detail.runways.length > 0
      ? pickFavoredRunway(detail.runways, metar.wdir, metar.wspd, metar.wgst)
      : null;
  const fltCat = metar?.fltCat?.toUpperCase() ?? null;

  const subTabs: { id: AirportSubTab; label: string; count?: number | null }[] = [
    { id: "weather", label: "Weather" },
    { id: "procedures", label: "Procedures", count: procedureCount },
    { id: "info", label: "Runways & Freqs", count: detail.runways.length },
    { id: "notams", label: "NOTAMs", count: notams ? notams.length : null },
  ];

  return (
    <div className="panel airport-detail">
      <div className="airport-header">
        <h2>
          {detail.icao} — {detail.name}
          {fltCat && <span className={`flt-cat-pill flt-cat-${fltCat}`}>{fltCat}</span>}
        </h2>
        <p className="hint">
          {detail.lat.toFixed(4)}, {detail.lon.toFixed(4)} · elevation {detail.elevation_ft.toLocaleString()} ft
        </p>
      </div>

      <div className="airport-subtabs" role="tablist" aria-label="Airport sections">
        {subTabs.map((tab) => (
          <button
            key={tab.id}
            role="tab"
            aria-selected={activeSubTab === tab.id}
            className={activeSubTab === tab.id ? "selected" : ""}
            onClick={() => setActiveSubTab(tab.id)}
          >
            {tab.label}
            {tab.count != null && <span className="subtab-count">{tab.count}</span>}
          </button>
        ))}
      </div>

      {activeSubTab === "weather" && (
        <WeatherSection
          metar={metar}
          taf={taf}
          datis={datis}
          loading={wxLoading}
          error={wxError}
          favoredRunway={favoredRunway}
          onShowRunways={() => setActiveSubTab("info")}
        />
      )}

      {activeSubTab === "procedures" && (
        <>
          <h3>Airport Diagram</h3>
          {detail.airport_diagram_url ? (
            <ul className="procedure-list">
              <li>
                <button
                  className={selectedProcedureId === AIRPORT_DIAGRAM_SELECTION ? "selected" : ""}
                  onClick={() => onSelectProcedure(AIRPORT_DIAGRAM_SELECTION)}
                >
                  View diagram
                </button>
              </li>
            </ul>
          ) : (
            <p className="hint">none in this cycle</p>
          )}

          {(["SID", "STAR", "APPROACH"] as const).map((kind) => (
            <div key={kind}>
              <h3>
                {kind === "APPROACH" ? "Approaches" : kind + "s"}
                {byKind(kind).length > 0 ? ` (${byKind(kind).length})` : ""}
              </h3>
              {byKind(kind).length === 0 && <p className="hint">none in this cycle</p>}
              <ul className="procedure-list">
                {byKind(kind).map((p) => (
                  <li key={p.id}>
                    <button
                      className={p.id === selectedProcedureId ? "selected" : ""}
                      onClick={() => onSelectProcedure(p.id)}
                    >
                      {p.ident}
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </>
      )}

      {activeSubTab === "info" && (
        <>
          <h3>Runways</h3>
          {detail.runways.length === 0 ? (
            <p className="hint">none in this cycle</p>
          ) : (
            <table className="runways-table">
              <thead>
                <tr>
                  <th>Runway</th>
                  <th>Size</th>
                  <th>Surface</th>
                  <th>Ends{metar?.wspd != null ? " & Wind" : ""}</th>
                </tr>
              </thead>
              <tbody>
                {detail.runways.map((r) => {
                  const ends: { ident: string; hdg: number; wind: RunwayWind | null }[] = [
                    {
                      ident: r.le_ident,
                      hdg: r.le_heading_deg,
                      wind: metar ? computeRunwayWind(r.le_heading_deg, metar.wdir, metar.wspd, metar.wgst) : null,
                    },
                  ];
                  if (r.he_ident) {
                    ends.push({
                      ident: r.he_ident,
                      hdg: r.he_heading_deg,
                      wind: metar ? computeRunwayWind(r.he_heading_deg, metar.wdir, metar.wspd, metar.wgst) : null,
                    });
                  }
                  return (
                    <tr key={r.ident}>
                      <td>
                        <strong>{r.ident}</strong>
                      </td>
                      <td>
                        {r.length_ft.toLocaleString()} × {r.width_ft} ft
                      </td>
                      <td>{r.surface}</td>
                      <td>
                        <div className="rwy-ends">
                          {ends.map((end) => (
                            <div key={end.ident} className="rwy-end-row">
                              <span className="rwy-end-ident">
                                {end.ident} ({end.hdg.toFixed(0)}°)
                              </span>
                              {end.wind && <RunwayWindBadge wind={end.wind} />}
                            </div>
                          ))}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}

          <h3>Frequencies</h3>
          {sortedFrequencies.length === 0 && <p className="hint">none in this cycle</p>}
          {sortedFrequencies.length > 0 && (
            <table>
              <thead>
                <tr>
                  <th>Use</th>
                  <th>Freq</th>
                  <th>Detail</th>
                </tr>
              </thead>
              <tbody>
                {sortedFrequencies.map((f, i) => (
                  <tr key={i}>
                    <td>{f.kind}</td>
                    <td>{f.freq_mhz.toFixed(3).replace(/0+$/, "").replace(/\.$/, "")}</td>
                    <td>{f.remarks ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}

      {activeSubTab === "notams" && (
        <NotamSection icao={icao} notams={notams} loading={notamsLoading} error={notamsError} />
      )}
    </div>
  );
}

function RunwayWindBadge({ wind }: { wind: RunwayWind }) {
  let cls = "rwy-wind";
  if (wind.kind === "directional") {
    const peakXw = Math.max(Math.abs(wind.crosswindKt), Math.abs(wind.gustCrosswindKt ?? 0));
    if (peakXw >= 15) {
      cls += " rwy-wind-xwind";
    } else if (wind.headwindKt > 0) {
      cls += " rwy-wind-favored";
    } else if (wind.headwindKt < 0) {
      cls += " rwy-wind-tailwind";
    }
  }
  return <span className={cls}>{formatRunwayWind(wind)}</span>;
}

function formatWind(wdir: number | string | null, wspd: number | null, wgst: number | null): string | null {
  if (wdir === null || wspd === null) return null;
  const dir = wdir === "VRB" ? "VRB" : `${wdir}°`;
  const gust = wgst !== null ? `G${wgst}` : "";
  return `${dir} at ${wspd}${gust}kt`;
}

/** Human label for a D-ATIS entry's `type` — "combined" needs no
 * qualifier, "dep"/"arr" become Departure/Arrival for split ATIS. */
function datisLabel(kind: string): string {
  if (kind === "dep") return "ATIS · Departure";
  if (kind === "arr") return "ATIS · Arrival";
  return "ATIS";
}

/** Live METAR/TAF plus D-ATIS for the selected airport, proxied through
 * ff-api (services/ff-api). */
function WeatherSection({
  metar,
  taf,
  datis,
  loading,
  error,
  favoredRunway,
  onShowRunways,
}: {
  metar: Metar | null;
  taf: Taf | null;
  datis: Datis[];
  loading: boolean;
  error: string | null;
  favoredRunway: { ident: string; wind: Extract<RunwayWind, { kind: "directional" }> } | null;
  onShowRunways: () => void;
}) {
  return (
    <>
      <h3>Weather</h3>
      {loading && <p className="hint">loading…</p>}
      {error && <p className="hint">Couldn't fetch weather: {error}</p>}
      {!loading && !error && (
        <>
          {metar ? (
            <p className="weather-report">
              <span className="raw-report">{metar.rawOb}</span>
              <br />
              <span className="hint">
                {[
                  metar.temp !== null ? `${metar.temp}°C` : null,
                  metar.dewp !== null ? `dewpoint ${metar.dewp}°C` : null,
                  formatWind(metar.wdir, metar.wspd, metar.wgst),
                  metar.altim !== null ? `altimeter ${metar.altim}` : null,
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </p>
          ) : (
            <p className="hint">no current METAR</p>
          )}
          {favoredRunway && (
            <div className="favored-rwy-banner">
              <span>
                Favored runway: <strong>{favoredRunway.ident}</strong>{" "}
                <RunwayWindBadge wind={favoredRunway.wind} />
              </span>
              <button type="button" className="inline-link-button" onClick={onShowRunways}>
                All runways →
              </button>
            </div>
          )}
          {taf ? <p className="weather-report raw-report">{taf.rawTAF}</p> : <p className="hint">no current TAF</p>}
        </>
      )}
      {datis.map((d) => (
        <p key={d.type} className="weather-report">
          <span className="hint">
            {datisLabel(d.type)} · Info {d.code}
          </span>
          <br />
          <span className="raw-report">{d.datis}</span>
        </p>
      ))}
    </>
  );
}

/** ISO timestamp → compact UTC label (e.g. "Apr 26, 23:59Z"); passes
 * through non-date keywords like "PERM"/"EST" unchanged. */
function formatNotamTime(s: string): string {
  const d = new Date(s);
  if (Number.isNaN(d.getTime())) return s;
  return (
    d.toLocaleString("en-US", {
      timeZone: "UTC",
      month: "short",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }) + "Z"
  );
}

// Staging can return hundreds of test NOTAMs; cap the rendered list by default
// so a busy field doesn't spawn a huge DOM, with an option to expand.
const MAX_NOTAMS_SHOWN = 60;

/** Current NOTAMs for the selected airport, proxied through ff-api's FAA
 * NMS bridge. Shows a friendly note if the proxy isn't configured
 * (ff-api returns 501 without credentials). */
function NotamSection({
  icao,
  notams,
  loading,
  error,
}: {
  icao: string;
  notams: Notam[] | null;
  loading: boolean;
  error: string | null;
}) {
  const [filter, setFilter] = useState("");
  const [showAll, setShowAll] = useState(false);

  useEffect(() => {
    setFilter("");
    setShowAll(false);
  }, [icao]);

  const trimmed = filter.trim().toLowerCase();
  const filtered = useMemo(() => {
    if (!notams) return [];
    if (!trimmed) return notams;
    return notams.filter((n) => n.number.toLowerCase().includes(trimmed) || n.text.toLowerCase().includes(trimmed));
  }, [notams, trimmed]);

  const visible = showAll ? filtered : filtered.slice(0, MAX_NOTAMS_SHOWN);

  return (
    <>
      <h3>NOTAMs{notams && notams.length > 0 ? ` (${notams.length})` : ""}</h3>
      {loading && <p className="hint">loading…</p>}
      {error && <p className="hint">Couldn't fetch NOTAMs: {error}</p>}
      {!loading && !error && notams && notams.length === 0 && <p className="hint">no current NOTAMs</p>}
      {!loading && !error && notams && notams.length > 5 && (
        <input
          className="airport-search"
          type="search"
          placeholder="Filter NOTAMs (e.g. RWY, TWY, ILS, OBST)…"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      )}
      {!loading && !error && notams && notams.length > 0 && filtered.length === 0 && (
        <p className="hint">No NOTAMs match "{filter.trim()}".</p>
      )}
      {!loading &&
        !error &&
        visible.map((n) => (
          <div key={n.id} className="notam-item">
            <div className="notam-head">
              <strong>{n.number}</strong>
              <span className="hint">
                {formatNotamTime(n.effectiveStart)} – {formatNotamTime(n.effectiveEnd)}
              </span>
            </div>
            <div className="raw-report">{n.text}</div>
          </div>
        ))}
      {!loading && !error && !showAll && filtered.length > MAX_NOTAMS_SHOWN && (
        <p className="hint">
          Showing first {MAX_NOTAMS_SHOWN} of {filtered.length}.{" "}
          <button type="button" className="inline-link-button" onClick={() => setShowAll(true)}>
            Show all
          </button>
        </p>
      )}
    </>
  );
}

function ProcedurePanel({
  procedureId,
  route,
  onRouteChange,
}: {
  procedureId: string;
  route: RouteState;
  onRouteChange: (route: RouteState) => void;
}) {
  const [detail, setDetail] = useState<ProcedureDetailData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pickingTransition, setPickingTransition] = useState(false);
  const [chartExpanded, setChartExpanded] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setDetail(null);
    setError(null);
    setPickingTransition(false);
    setChartExpanded(false);
    fetchProcedureDetail(procedureId)
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [procedureId]);

  if (error) {
    return (
      <div className="panel procedure-detail">
        <p className="hint">Failed to load procedure: {error}</p>
      </div>
    );
  }
  if (!detail) {
    return (
      <div className="panel procedure-detail">
        <p className="hint">loading…</p>
      </div>
    );
  }

  // "SID"/"STAR" only in practice (Procedure.kind is a plain string
  // since APPROACH procedures share the same shape, but this panel's
  // caller — AirportPanel's procedure list — only ever links to SID/
  // STAR entries). Same "skip the picker if there's only one real
  // choice" behavior as FlightPlanning's own ProcedurePickerButton:
  // resolves immediately when there's a single enroute transition (or
  // none at all — falls back to COMMON for the rare procedure that's
  // just runway/common legs with no named enroute segment), and only
  // shows the transition list when there's an actual choice to make.
  const resolveWith = (transitionId: string) => {
    const kind = detail.kind as "SID" | "STAR";
    const resolved = buildResolvedProcedure(detail.airport_icao, kind, detail, transitionId);
    if (!resolved) return;
    onRouteChange(kind === "SID" ? { ...route, sid: resolved } : { ...route, star: resolved });
    setPickingTransition(false);
  };
  const addToFlightPlan = () => {
    const enroute = transitionOptions(detail);
    if (enroute.length > 1) {
      setPickingTransition(true);
      return;
    }
    const transitionId = enroute[0]?.id ?? detail.transitions.find((t) => t.kind === "COMMON")?.id;
    if (transitionId) resolveWith(transitionId);
  };

  return (
    <div className="panel procedure-detail">
      <h2>
        {detail.kind} {detail.ident}
        <button className="add-procedure-button" onClick={addToFlightPlan} aria-label="Add to Flight Plan">
          +
        </button>
      </h2>
      {pickingTransition && (
        <ul className="procedure-list">
          {transitionOptions(detail).map((t) => (
            <li key={t.id}>
              <button onClick={() => resolveWith(t.id)}>{t.ident}</button>
            </li>
          ))}
        </ul>
      )}
      {detail.runway_ident && <p className="hint">runway {detail.runway_ident}</p>}
      {detail.chart_url ? (
        <PlateViewer
          url={detail.chart_url}
          title={detail.chart_name ?? `${detail.kind} ${detail.ident} plate`}
          expanded={chartExpanded}
          onToggleExpanded={() => setChartExpanded((prev) => !prev)}
        />
      ) : (
        <p className="hint">No FAA plate chart matched for this procedure.</p>
      )}
      {detail.transitions.map((t) => (
        <div key={t.id} className="transition">
          <h3>
            {t.kind}
            {t.ident ? ` — ${t.ident}` : ""}
          </h3>
          <table>
            <thead>
              <tr>
                <th>Seq</th>
                <th>Leg</th>
                <th>Fix</th>
                <th>Course</th>
                <th>Altitude</th>
              </tr>
            </thead>
            <tbody>
              {t.legs.map((leg) => (
                <tr key={leg.seq}>
                  <td>{leg.seq}</td>
                  <td>{leg.path_and_term}</td>
                  <td>{leg.fix_ident ?? "—"}</td>
                  <td>{leg.course_deg !== null ? `${leg.course_deg.toFixed(0)}°` : "—"}</td>
                  <td>{leg.altitude_constraint ?? "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
    </div>
  );
}

/** The airport diagram detail panel — same chart-frame/"Full Page"
 * presentation as ProcedurePanel's plate, but with no transitions/legs
 * (a diagram isn't a procedure) and its own fetch: the diagram URL comes
 * from AirportDetail (`/data/airports/:icao`), not a procedure-detail
 * response, so this re-fetches that endpoint rather than threading the
 * URL down from the sibling AirportPanel that already has it — the same
 * "each detail panel fetches its own data" shape ProcedurePanel already
 * uses. */
function AirportDiagramPanel({ icao }: { icao: string }) {
  const [detail, setDetail] = useState<AirportDetailData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [chartExpanded, setChartExpanded] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setDetail(null);
    setError(null);
    setChartExpanded(false);
    fetchAirportDetail(icao)
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [icao]);

  if (error) {
    return (
      <div className="panel procedure-detail">
        <p className="hint">Failed to load airport diagram: {error}</p>
      </div>
    );
  }
  if (!detail) {
    return (
      <div className="panel procedure-detail">
        <p className="hint">loading…</p>
      </div>
    );
  }

  return (
    <div className="panel procedure-detail">
      <h2>{detail.icao} Airport Diagram</h2>
      {detail.airport_diagram_url ? (
        <PlateViewer
          url={detail.airport_diagram_url}
          title={`${detail.icao} airport diagram`}
          expanded={chartExpanded}
          onToggleExpanded={() => setChartExpanded((prev) => !prev)}
        />
      ) : (
        <p className="hint">No FAA airport diagram matched for this airport.</p>
      )}
    </div>
  );
}
