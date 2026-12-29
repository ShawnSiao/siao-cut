import type { Segment } from "../types";

type Timed = { start: number; end: number };

/** Inputs are in start order. The furthest end keeps long, overlapping cues visible. */
export function indexTrack<T extends Timed>(items: T[]) {
  let furthest = -Infinity;
  const ends = items.map((item) => (furthest = Math.max(furthest, item.end)));
  const firstEndingAfter = (time: number) => {
    let low = 0, high = ends.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (ends[mid] <= time) low = mid + 1;
      else high = mid;
    }
    return low;
  };
  return {
    at(time: number) {
      const item = items[firstEndingAfter(time)];
      return item && item.start <= time ? item : null;
    },
    visible(start: number, end: number) {
      const rows: Array<{ index: number; item: T }> = [];
      if (end <= start) return rows;
      for (let index = firstEndingAfter(start); index < items.length && items[index].start < end; index++) {
        if (items[index].end > start) rows.push({ index, item: items[index] });
      }
      return rows;
    },
  };
}

/** Merge neighbouring pixels so the navigator has two paths regardless of subtitle count. */
export function navigatorPaths(segments: Segment[], selected: Set<string>, duration: number, width: number) {
  const normal: Array<[number, number]> = [], highlighted: Array<[number, number]> = [];
  if (duration > 0) {
    for (const segment of segments) {
      const spans = selected.has(segment.id) ? highlighted : normal;
      const left = Math.floor(segment.start / duration * width);
      const right = Math.max(left + 1, Math.ceil(segment.end / duration * width));
      const last = spans.at(-1);
      if (last && last[1] >= left) last[1] = Math.max(last[1], right);
      else spans.push([left, right]);
    }
  }
  const path = (spans: Array<[number, number]>) => spans.map(([left, right]) => `M${left} .5H${right}`).join("");
  return { normal: path(normal), selected: path(highlighted) };
}
