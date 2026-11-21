/**
 * Grouping consecutive frames of the same burst.
 *
 * Time proposes and the perceptual hash confirms: shots close together in time
 * are candidates, and a frame that looks nothing like the one before it is
 * split off even when it falls inside the window.
 *
 * Two properties this must never violate:
 *
 * - A burst never spans two devices. Two photographers shooting the same moment
 *   produce interleaved timestamps that would otherwise merge into nonsense, so
 *   the list is partitioned by camera before any window is applied.
 * - A RAW+JPEG pair is one photo. Clustering runs over groups, not files, so a
 *   pair can never land in two different bursts.
 *
 * Note on resolution: `captureTime` is whole seconds, so a 10 fps burst reports
 * gaps of 0. That is enough to separate bursts from each other, but it means no
 * threshold can distinguish frames *inside* one.
 */

import type { ItemLite } from "./api";

/** Gap in seconds below which two shots belong to the same burst. */
export const DEFAULT_BURST_GAP_S = 2;

/**
 * Hamming distance above which two frames are different scenes, out of 64 bits.
 * Deliberately permissive: time has already narrowed the field, so the hash is
 * here to veto an obvious mismatch, not to second-guess every frame.
 */
const MAX_BURST_DISTANCE = 16;

/** Bursts smaller than this are not bursts, just photos. */
const MIN_BURST_SIZE = 2;

export type BurstMode = "fixed" | "adaptive";

/** One logical photo: a RAW+JPEG pair collapses to a single entry. */
interface Shot {
  groupId: number;
  ids: number[];
  /** The file whose frame stands for the shot: what the grid draws. */
  primaryId: number;
  time: number;
  camera: string;
  phash: string | null;
  /** No hash YET, as opposed to no hash ever: its thumbnail is still queued.
   *  The two look identical on the row and mean opposite things here. */
  pending: boolean;
}

function popcount32(n: number): number {
  n = n - ((n >> 1) & 0x55555555);
  n = (n & 0x33333333) + ((n >> 2) & 0x33333333);
  return (((n + (n >> 4)) & 0x0f0f0f0f) * 0x01010101) >> 24;
}

/** Bit distance between two 16-char hex hashes, done in two 32-bit halves
 *  because a 64-bit integer does not survive JavaScript's number type. */
export function hammingHex(a: string, b: string): number {
  let d = 0;
  for (let i = 0; i < 16; i += 8) {
    const x = parseInt(a.slice(i, i + 8), 16) ^ parseInt(b.slice(i, i + 8), 16);
    d += popcount32(x);
  }
  return d;
}

/** One entry per logical photo, sorted by device then time. */
function shotsOf(items: ItemLite[]): Shot[] {
  const byGroup = new Map<number, Shot>();
  for (const item of items) {
    const existing = byGroup.get(item.groupId);
    if (existing) {
      existing.ids.push(item.id);
      // The primary member speaks for the group; a JPEG sidekick scanned first
      // must not decide the pair's timestamp.
      if (item.isPrimary) {
        existing.primaryId = item.id;
        existing.time = item.captureTime ?? item.mtime;
        existing.camera = item.camera ?? "";
        existing.phash = item.phash;
        existing.pending = item.phash === null && !item.thumbFailed;
      }
      continue;
    }
    byGroup.set(item.groupId, {
      groupId: item.groupId,
      ids: [item.id],
      primaryId: item.id,
      time: item.captureTime ?? item.mtime,
      camera: item.camera ?? "",
      phash: item.phash,
      pending: item.phash === null && !item.thumbFailed,
    });
  }
  return [...byGroup.values()].sort(
    (a, b) => a.camera.localeCompare(b.camera) || a.time - b.time,
  );
}

/**
 * Derive the gap from the shoot's own rhythm. Intervals within a burst and
 * intervals between bursts form two clusters; this looks for the widest ratio
 * jump between them and puts the threshold there.
 *
 * Returns null when there is no clear split — a sports shoot and a wedding do
 * not photograph alike, but neither does a folder of unrelated snapshots, and
 * guessing at one is worse than falling back to the configured gap.
 */
export function adaptiveGap(items: ItemLite[]): number | null {
  const shots = shotsOf(items);
  const gaps: number[] = [];
  for (let i = 1; i < shots.length; i++) {
    if (shots[i].camera !== shots[i - 1].camera) continue;
    gaps.push(shots[i].time - shots[i - 1].time);
  }
  if (gaps.length < 8) return null;
  gaps.sort((a, b) => a - b);

  // Ignore the extreme tails so one outlier cannot define the threshold.
  const lo = Math.floor(gaps.length * 0.05);
  const hi = Math.ceil(gaps.length * 0.95);
  let bestRatio = 1;
  let bestGap = 0;
  for (let i = lo + 1; i < hi; i++) {
    const ratio = gaps[i] / Math.max(gaps[i - 1], 1);
    if (ratio > bestRatio) {
      bestRatio = ratio;
      bestGap = gaps[i - 1];
    }
  }
  // A weak jump means the intervals are not actually bimodal.
  if (bestRatio < 3) return null;
  return Math.min(30, Math.max(1, Math.round(bestGap * 1.5) || 1));
}

export interface Bursts {
  /** file id -> burst key. A miss means the photo stands on its own. */
  byFile: Map<number, string>;
  /** burst key -> how many PHOTOS it holds (a RAW+JPEG pair counts once). */
  sizes: Map<string, number>;
}

export const NO_BURSTS: Bursts = { byFile: new Map(), sizes: new Map() };

/** True when `shot` continues the run that ends in `prev`. */
function joins(prev: Shot, shot: Shot, gapSeconds: number): boolean {
  const sameDevice = shot.camera === prev.camera;
  const closeInTime = shot.time - prev.time <= gapSeconds;
  // A hash that will never arrive (the thumbnail could not be decoded)
  // degrades to time-only, so one broken frame cannot split a burst around
  // it. A hash that has merely not arrived YET is a different thing and must
  // not be read as "these look alike": during an import nothing has a hash,
  // and time alone says every photo of a fast shoot is one enormous burst
  // that then breaks apart as the thumbnails land. Waiting shows nothing for
  // a moment; guessing shows something wrong.
  const undecided = shot.pending || prev.pending;
  const looksAlike =
    !undecided &&
    (!shot.phash || !prev.phash || hammingHex(shot.phash, prev.phash) <= MAX_BURST_DISTANCE);
  return sameDevice && closeInTime && looksAlike;
}

/** Every run of consecutive shots, single photos included. */
function runsOf(shots: Shot[], gapSeconds: number): Shot[][] {
  const runs: Shot[][] = [];
  for (const shot of shots) {
    const run = runs[runs.length - 1];
    if (run && joins(run[run.length - 1], shot, gapSeconds)) run.push(shot);
    else runs.push([shot]);
  }
  return runs;
}

/** A longer gap for one burst. `anchor` is the group id of the first shot of
 *  that burst under the global gap, which stays put when the burst grows. */
export interface BurstOverride {
  anchor: number;
  seconds: number;
}

/** Gaps the override control offers, in seconds. */
export const BURST_OVERRIDE_CHOICES = [3, 5, 10, 15, 30, 60] as const;

/** Merge into each overridden burst the neighbor runs that fit its longer gap.
 *  Whole runs merge: their inner gaps already passed the same test. */
function applyOverrides(runs: Shot[][], gapSeconds: number, overrides: BurstOverride[]): Shot[][] {
  for (const { anchor, seconds } of overrides) {
    let at = runs.findIndex((run) => run.some((shot) => shot.groupId === anchor));
    // A gone shot has nothing to extend. A single shot may anchor: it only
    // becomes a burst when neighbors join. So a saved override whose burst the
    // global gap no longer forms still applies, from its first shot.
    if (at < 0) continue;
    // Never below the global gap, or the override would split the burst.
    const gap = Math.max(seconds, gapSeconds);
    const tail = (run: Shot[]) => run[run.length - 1];
    let lo = at;
    let hi = at;
    while (hi + 1 < runs.length && joins(tail(runs[hi]), runs[hi + 1][0], gap)) hi++;
    while (lo > 0 && joins(tail(runs[lo - 1]), runs[lo][0], gap)) lo--;
    // One concat for the whole range: merging pair by pair is quadratic.
    runs.splice(lo, hi - lo + 1, runs.slice(lo, hi + 1).flat());
  }
  return runs;
}

export function computeBursts(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[] = [],
): Bursts {
  const out: Bursts = { byFile: new Map(), sizes: new Map() };
  const runs = applyOverrides(runsOf(shotsOf(items), gapSeconds), gapSeconds, overrides);
  for (const run of runs) {
    if (run.length < MIN_BURST_SIZE) continue;
    // Keyed by the first shot, so the key is stable as long as the burst is.
    const key = `b${run[0].groupId}`;
    out.sizes.set(key, run.length);
    for (const shot of run) for (const id of shot.ids) out.byFile.set(id, key);
  }
  return out;
}

/** The anchor to edit for the burst a file shows in now, or null when the file
 *  is unknown. A photo in no burst anchors on itself. A burst that grew over
 *  several runs offers the one that has an override, so the first stop finds it. */
export function burstAnchorOf(
  items: ItemLite[],
  gapSeconds: number,
  fileId: number,
  overrides: BurstOverride[] = [],
): number | null {
  const base = runsOf(shotsOf(items), gapSeconds);
  const shown = applyOverrides([...base], gapSeconds, overrides);
  const run = shown.find((r) => r.some((s) => s.ids.includes(fileId)));
  if (!run) return null;
  const members = new Set(run.map((s) => s.groupId));
  const anchors = base.filter((r) => members.has(r[0].groupId)).map((r) => r[0].groupId);
  return anchors.find((a) => overrides.some((o) => o.anchor === a)) ?? anchors[0] ?? null;
}

/** How many photos the burst of `anchor` would gain (or lose) if its override
 *  became `seconds`, against what `overrides` give now. Shares `computeBursts`,
 *  so the preview cannot drift from what Apply does. */
export function overrideDelta(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[],
  anchor: number,
  seconds: number,
): number {
  return sizeChange(items, gapSeconds, overrides, anchor, overridesAfter(items, gapSeconds, overrides, anchor, seconds));
}

/** The change in burst size that Reset brings: it drops every override in the
 *  burst, not only the one of `anchor`, so it can differ from `overrideDelta`. */
export function resetDelta(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[],
  anchor: number,
): number {
  return sizeChange(items, gapSeconds, overrides, anchor, overridesAfter(items, gapSeconds, overrides, anchor, null));
}

/** The runs under the global gap. */
export const burstRuns = (items: ItemLite[], gapSeconds: number): Shot[][] => runsOf(shotsOf(items), gapSeconds);

const runOf = (base: Shot[][], gapSeconds: number, overrides: BurstOverride[], anchor: number): Shot[] =>
  applyOverrides([...base], gapSeconds, overrides).find((r) => r.some((s) => s.groupId === anchor)) ?? [];

const applied = (overrides: BurstOverride[], anchor: number, seconds: number | null, reset: number[]) =>
  seconds === null
    ? overrides.filter((o) => !reset.includes(o.anchor))
    : withOverride(overrides, { anchor, seconds });

/** The list Apply saves for `anchor`: `seconds` sets its override, `null` is
 *  Reset, which drops every override in the burst. The one rule for Apply and the preview. */
export function overridesAfter(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[],
  anchor: number,
  seconds: number | null,
): BurstOverride[] {
  return applied(overrides, anchor, seconds, seconds === null ? overridesInBurst(items, gapSeconds, overrides, anchor) : []);
}

export interface PreviewShot {
  groupId: number;
  primaryId: number;
  ids: number[];
  state: "kept" | "added" | "removed";
}

export interface BurstPreview {
  /** Every shot of the burst before or after, in capture order. */
  shots: PreviewShot[];
  /** File ids of the burst after the change; empty while it is one photo. */
  members: Set<number>;
  added: Set<number>;
  removed: Set<number>;
}

const shotState = (was: boolean, is: boolean): PreviewShot["state"] => (!was ? "added" : is ? "kept" : "removed");

/** The burst of `anchor` as it is now against as Apply would leave it with
 *  `seconds` (`null` is Reset). */
export function burstPreview(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[],
  anchor: number,
  seconds: number | null,
): BurstPreview {
  return burstPreviewer(items, gapSeconds, overrides, anchor)(seconds);
}

function describe(was: Shot[], after: Shot[]): BurstPreview {
  const before = new Set(was.map((s) => s.groupId));
  const now = new Set(after.map((s) => s.groupId));
  const union = new Map<number, Shot>();
  for (const s of [...was, ...after]) union.set(s.groupId, s);
  const out: BurstPreview = { shots: [], members: new Set(), added: new Set(), removed: new Set() };
  for (const s of [...union.values()].sort((a, b) => a.time - b.time)) {
    const state = shotState(before.has(s.groupId), now.has(s.groupId));
    out.shots.push({ groupId: s.groupId, primaryId: s.primaryId, ids: s.ids, state });
    const into = { added: out.added, removed: out.removed, kept: null }[state];
    for (const id of s.ids) into?.add(id);
    if (now.has(s.groupId) && after.length >= MIN_BURST_SIZE) for (const id of s.ids) out.members.add(id);
  }
  return out;
}

/** `burstPreview` for many steps over the same items: the grouping and the current
 *  burst are built once, and a step only re-applies the overrides. Shares
 *  `applyOverrides` with `computeBursts` and `overridesAfter` with Apply. */
export function burstPreviewer(items: ItemLite[], gapSeconds: number, overrides: BurstOverride[], anchor: number) {
  const base = burstRuns(items, gapSeconds);
  const was = runOf(base, gapSeconds, overrides, anchor);
  let reset: number[] | null = null;
  return (seconds: number | null): BurstPreview => {
    if (seconds === null) reset ??= overridesInBurst(items, gapSeconds, overrides, anchor);
    return describe(was, runOf(base, gapSeconds, applied(overrides, anchor, seconds, reset ?? []), anchor));
  };
}

function sizeChange(
  items: ItemLite[],
  gapSeconds: number,
  from: BurstOverride[],
  anchor: number,
  to: BurstOverride[],
): number {
  const probe = items.find((i) => i.groupId === anchor)?.id;
  if (probe === undefined) return 0;
  const sizeOf = (list: BurstOverride[]) => {
    const b = computeBursts(items, gapSeconds, list);
    return b.sizes.get(b.byFile.get(probe) ?? "") ?? 1;
  };
  return sizeOf(to) - sizeOf(from);
}

/** The anchors of every override that shapes the burst `anchor` shows in now.
 *  A burst that grew through several overrides needs all of them gone to reset. */
export function overridesInBurst(
  items: ItemLite[],
  gapSeconds: number,
  overrides: BurstOverride[],
  anchor: number,
): number[] {
  const bursts = computeBursts(items, gapSeconds, overrides);
  const idOf = new Map(items.map((i) => [i.groupId, i.id]));
  const keyOf = (a: number) => bursts.byFile.get(idOf.get(a) ?? -1);
  const key = keyOf(anchor);
  return key === undefined ? [anchor] : overrides.filter((o) => keyOf(o.anchor) === key).map((o) => o.anchor);
}

/** `overrides` with one anchor set, replacing any it had. */
export function withOverride(overrides: BurstOverride[], next: BurstOverride): BurstOverride[] {
  return overrides.some((o) => o.anchor === next.anchor)
    ? overrides.map((o) => (o.anchor === next.anchor ? next : o))
    : [...overrides, next];
}

/** Read the saved list back, dropping anything that is not a usable entry. */
export function parseOverrides(raw: string | null): BurstOverride[] {
  try {
    const list: unknown = raw ? JSON.parse(raw) : [];
    if (!Array.isArray(list)) return [];
    return list.filter(
      (o): o is BurstOverride =>
        typeof o?.anchor === "number" && Number.isFinite(o.seconds) && o.seconds > 0,
    );
  } catch {
    return [];
  }
}
