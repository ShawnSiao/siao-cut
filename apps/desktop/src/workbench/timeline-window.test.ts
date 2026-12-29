import { describe, expect, it } from "vitest";
import { indexTrack } from "./timeline-window";

type Cue = { start: number; end: number };

function generatedCues(seed: number) {
  const random = (limit: number) => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return Math.floor(seed / 2 ** 32 * limit);
  };
  let start = 0;
  return Array.from({ length: 80 }, (_, i) => {
    // Repeated starts and long intervals interrupted by clusters of short cues.
    start += i % 5 === 0 ? 0 : random(12) / 8;
    return { start, end: start + (i % 13 === 0 ? 12 : (random(20) + 1) / 8) };
  });
}

function compareWithScan(cues: Cue[]) {
  const track = indexTrack(cues);
  const rows = cues.map((item, index) => ({ item, index }));
  const boundaries = new Set([-1, 0, 100, ...cues.flatMap(({ start, end }) => [start, end])]);
  for (const time of boundaries) {
    for (const point of [time - 0.001, time, time + 0.001]) {
      const first = cues.find(cue => cue.start <= point && point < cue.end) ?? null;
      expect(track.at(point), `playhead at ${point}`).toBe(first);
    }
    for (const [left, right] of [[time - 1, time], [time, time + 0.125], [time - 2, time + 3]]) {
      const expected = rows.filter(({ item }) => Math.max(left, item.start) < Math.min(right, item.end));
      expect(track.visible(left, right), `window [${left}, ${right})`).toEqual(expected);
    }
  }
}

describe("timeline interval lookup against a linear scan", () => {
  it("matches an empty track, equal starts, identical cues, nested ranges, gaps and touching edges", () => {
    compareWithScan([]);
    compareWithScan([
      { start: 0, end: 2 }, { start: 0, end: 2 }, { start: 0, end: 10 },
      { start: 1, end: 3 }, { start: 3, end: 4 }, { start: 6, end: 7 },
      { start: 10, end: 11 }, { start: 13, end: 14 },
    ]);
  });

  it.each([7, 1729, 0x5a17])("matches the scan for overlapping cues from seed %i", (seed) => {
    compareWithScan(generatedCues(seed));
  });

  it("has no visible cues in an empty half-open window inside a long subtitle", () => {
    const track = indexTrack([{ start: 0, end: 10 }, { start: 2, end: 5 }]);
    expect(track.visible(3, 3)).toEqual([]);
  });
});
