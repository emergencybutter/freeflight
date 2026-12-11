// Headwind and crosswind components for a runway end against a METAR wind.
// Both runway headings (`le_heading_deg`/`he_heading_deg` from OurAirports /
// NASR) and METAR wind direction (`wdir`) are degrees true, matching
// ff-dispatch's `geo::wind_components`.

export type RunwayWind =
  | { kind: "calm" }
  | { kind: "variable"; speedKt: number; gustKt: number | null }
  | {
      kind: "directional";
      /** Positive = headwind, negative = tailwind (knots, rounded). */
      headwindKt: number;
      /** Positive = wind from right, negative = wind from left (knots, rounded). */
      crosswindKt: number;
      gustHeadwindKt: number | null;
      gustCrosswindKt: number | null;
    };

const D2R = Math.PI / 180;

/** Computes runway wind components for one runway end heading (degrees true).
 * Returns `null` when wind speed is unknown. */
export function computeRunwayWind(
  rwyHeadingDeg: number,
  wdir: number | string | null,
  wspd: number | null,
  wgst: number | null,
): RunwayWind | null {
  if (wspd === null || !Number.isFinite(wspd)) return null;
  if (wspd === 0) return { kind: "calm" };

  const dir = typeof wdir === "number" ? wdir : typeof wdir === "string" && /^\d+$/.test(wdir.trim()) ? Number(wdir) : null;
  if (dir === null || !Number.isFinite(dir)) {
    return { kind: "variable", speedKt: Math.round(wspd), gustKt: wgst !== null && Number.isFinite(wgst) ? Math.round(wgst) : null };
  }

  const angle = (dir - rwyHeadingDeg) * D2R;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const hasGust = wgst !== null && Number.isFinite(wgst) && wgst > wspd;

  return {
    kind: "directional",
    headwindKt: Math.round(wspd * cos),
    crosswindKt: Math.round(wspd * sin),
    gustHeadwindKt: hasGust ? Math.round(wgst * cos) : null,
    gustCrosswindKt: hasGust ? Math.round(wgst * sin) : null,
  };
}

/** Compact pilot-readable summary for one runway end, e.g.
 * `"12 HW · 5R"`, `"8 TW · 4L (G7L)"`, `"Calm"`, or `"VRB 6G12 kt"`. */
export function formatRunwayWind(wind: RunwayWind): string {
  if (wind.kind === "calm") return "Calm";
  if (wind.kind === "variable") {
    return wind.gustKt !== null ? `VRB ${wind.speedKt}G${wind.gustKt} kt` : `VRB ${wind.speedKt} kt`;
  }

  const parts: string[] = [];
  if (wind.headwindKt === 0) {
    parts.push("0 HW");
  } else if (wind.headwindKt > 0) {
    parts.push(`${wind.headwindKt} HW`);
  } else {
    parts.push(`${Math.abs(wind.headwindKt)} TW`);
  }

  const xw = Math.abs(wind.crosswindKt);
  const side = wind.crosswindKt > 0 ? "R" : wind.crosswindKt < 0 ? "L" : "";
  if (xw === 0) {
    parts.push("0 XW");
  } else {
    const gustXw = wind.gustCrosswindKt !== null ? Math.abs(wind.gustCrosswindKt) : null;
    parts.push(gustXw !== null && gustXw > xw ? `${xw}G${gustXw}${side}` : `${xw}${side}`);
  }

  return parts.join(" · ");
}

/** Picks the runway end with the strongest headwind (or least tailwind)
 * across an airport's runways for a quick weather-tab summary. Returns null
 * when wind is calm, variable, or missing, or when there are no runways. */
export function pickFavoredRunway(
  runways: { le_ident: string; le_heading_deg: number; he_ident: string; he_heading_deg: number }[],
  wdir: number | string | null,
  wspd: number | null,
  wgst: number | null,
): { ident: string; wind: Extract<RunwayWind, { kind: "directional" }> } | null {
  let best: { ident: string; wind: Extract<RunwayWind, { kind: "directional" }> } | null = null;
  for (const r of runways) {
    const ends: [string, number][] = [[r.le_ident, r.le_heading_deg]];
    if (r.he_ident) ends.push([r.he_ident, r.he_heading_deg]);
    for (const [ident, hdg] of ends) {
      if (!ident) continue;
      const w = computeRunwayWind(hdg, wdir, wspd, wgst);
      if (!w || w.kind !== "directional") return null;
      if (
        !best ||
        w.headwindKt > best.wind.headwindKt ||
        (w.headwindKt === best.wind.headwindKt && Math.abs(w.crosswindKt) < Math.abs(best.wind.crosswindKt))
      ) {
        best = { ident, wind: w };
      }
    }
  }
  return best;
}
