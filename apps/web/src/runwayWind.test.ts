import { computeRunwayWind, formatRunwayWind, pickFavoredRunway } from "./runwayWind.ts";

function assertEqual<T>(actual: T, expected: T, message?: string) {
  const a = JSON.stringify(actual);
  const b = JSON.stringify(expected);
  if (a !== b) {
    throw new Error(`${message ?? "Assertion failed"}: ${a} !== ${b}`);
  }
}

// 1. Direct headwind on runway 27 (270 deg), wind 270 at 15 kt
const hw = computeRunwayWind(270, 270, 15, null);
assertEqual(hw, {
  kind: "directional",
  headwindKt: 15,
  crosswindKt: 0,
  gustHeadwindKt: null,
  gustCrosswindKt: null,
});
assertEqual(formatRunwayWind(hw!), "15 HW · 0 XW");

// 2. Direct crosswind from right on runway 09 (090 deg), wind 180 at 10 G 16 kt
const xwRight = computeRunwayWind(90, 180, 10, 16);
assertEqual(xwRight, {
  kind: "directional",
  headwindKt: 0,
  crosswindKt: 10,
  gustHeadwindKt: 0,
  gustCrosswindKt: 16,
});
assertEqual(formatRunwayWind(xwRight!), "0 HW · 10G16R");

// 3. Direct crosswind from left on runway 09 (090 deg), wind 360 at 12 kt
const xwLeft = computeRunwayWind(90, 360, 12, null);
assertEqual(xwLeft, {
  kind: "directional",
  headwindKt: 0,
  crosswindKt: -12,
  gustHeadwindKt: null,
  gustCrosswindKt: null,
});
assertEqual(formatRunwayWind(xwLeft!), "0 HW · 12L");

// 4. Quartering tailwind on runway 10 (100 deg), wind 310 at 20 kt
// angle = 210 deg -> cos = -0.866 (-17), sin = -0.5 (-10)
const tw = computeRunwayWind(100, 310, 20, null);
assertEqual(tw, {
  kind: "directional",
  headwindKt: -17,
  crosswindKt: -10,
  gustHeadwindKt: null,
  gustCrosswindKt: null,
});
assertEqual(formatRunwayWind(tw!), "17 TW · 10L");

// 5. Calm & variable winds
assertEqual(computeRunwayWind(270, 0, 0, null), { kind: "calm" });
assertEqual(formatRunwayWind(computeRunwayWind(270, 0, 0, null)!), "Calm");
assertEqual(computeRunwayWind(270, "VRB", 5, 11), { kind: "variable", speedKt: 5, gustKt: 11 });
assertEqual(formatRunwayWind(computeRunwayWind(270, "VRB", 5, 11)!), "VRB 5G11 kt");
assertEqual(computeRunwayWind(270, null, null, null), null);

// 6. Pick favored runway end
const favored = pickFavoredRunway(
  [
    { le_ident: "01L", le_heading_deg: 28, he_ident: "19R", he_heading_deg: 208 },
    { le_ident: "10R", le_heading_deg: 118, he_ident: "28L", he_heading_deg: 298 },
  ],
  290,
  18,
  null,
);
assertEqual(favored?.ident, "28L");
assertEqual(favored?.wind.headwindKt, 18);

console.log("runwayWind.test.ts: All tests passed!");
