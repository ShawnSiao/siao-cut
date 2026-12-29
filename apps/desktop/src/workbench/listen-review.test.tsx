import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { sampleProject } from "../mock";
import { listenCandidates, ListenReview } from "./listen-review";

afterEach(cleanup);

it("merges weak words by line and keeps low-scoring segments without word timestamps", () => {
  const project = structuredClone(sampleProject);
  const word = project.speechInsights.evidence.find(e => e.kind === "low_confidence")!;
  project.speechInsights.evidence.push({ ...word, confidence: 0.4 }, { ...word, wordId: "w2", segmentId: "s2", start: 14, end: 15, confidence: 0.68 });
  project.transcript.segments[2].confidence = null;
  expect(listenCandidates(project).map(c => [c.segment.id, c.confidence])).toEqual([["s1", 0.4], ["s2", 0.68], ["s4", 0.78]]);
  project.speechInsights.evidence = [];
  project.transcript.segments[0].confidence = 0.8;
  expect(listenCandidates(project).map(c => c.segment.id)).toEqual(["s4"]);
});

it("excludes cut words and clamps context to the retained fragment of a line", () => {
  const project = structuredClone(sampleProject);
  const word = project.speechInsights.evidence.find(e => e.kind === "low_confidence")!;
  project.speechInsights.evidence.push({ ...word, segmentId: "s2", start: 15, end: 15.2 });
  project.timeline.cuts = [
    { sourceStart: 12.4, sourceEnd: 13.2, outputAt: 12.4, editIds: ["a"] },
    { sourceStart: 14, sourceEnd: 14.8, outputAt: 13.2, editIds: ["b"] },
  ];
  project.timeline.keptRanges = [
    { sourceStart: 0, sourceEnd: 12.4, outputStart: 0, outputEnd: 12.4 },
    { sourceStart: 13.2, sourceEnd: 14, outputStart: 12.4, outputEnd: 13.2 },
    { sourceStart: 14.8, sourceEnd: 278, outputStart: 13.2, outputEnd: 276.4 },
  ];
  expect(listenCandidates(project).map(c => [c.segment.id, c.start])).toEqual([["s2", 14.8], ["s4", 23.9]]);
  project.speechInsights.evidence.at(-1)!.start = 14.1;
  project.speechInsights.evidence.at(-1)!.end = 14.2;
  expect(listenCandidates(project).map(c => c.segment.id)).toEqual(["s4"]);
});

it("stops replay at the context boundary and releases the player when leaving quality", () => {
  const video = document.createElement("video");
  const play = vi.spyOn(video, "play").mockResolvedValue();
  const pause = vi.spyOn(video, "pause").mockImplementation(() => {});
  const onLocate = vi.fn();
  const { unmount } = render(<ListenReview project={sampleProject} mediaUrl="local" videoRef={{ current: video }} onLocate={onLocate}/>);
  fireEvent.click(screen.getByText("回听原句"));
  expect(video.currentTime).toBeCloseTo(11.9);
  expect(play).toHaveBeenCalledOnce();
  video.currentTime = 13.6;
  fireEvent.timeUpdate(video);
  expect(pause).not.toHaveBeenCalled();
  video.currentTime = 13.7;
  fireEvent.timeUpdate(video);
  expect(pause).toHaveBeenCalledOnce();
  fireEvent.click(screen.getByRole("button", { name: "下一处回听" }));
  expect(onLocate).toHaveBeenLastCalledWith(sampleProject.transcript.segments[3]);
  fireEvent.click(screen.getByText("回听原句"));
  expect(video.currentTime).toBeCloseTo(23.9);
  unmount();
  const calls = pause.mock.calls.length;
  video.currentTime = 28;
  fireEvent.timeUpdate(video);
  expect(pause).toHaveBeenCalledTimes(calls);
});

it("can still locate a line without audio and hides when confidence is unavailable", () => {
  const onLocate = vi.fn();
  const props = { onLocate, videoRef: { current: null }, mediaUrl: null };
  const { rerender } = render(<ListenReview project={sampleProject} {...props}/>);
  fireEvent.click(screen.getByText("定位原句"));
  expect(onLocate).toHaveBeenCalledWith(sampleProject.transcript.segments[0]);
  const project = structuredClone(sampleProject);
  project.speechInsights.evidence = [];
  project.transcript.segments.forEach(s => { s.confidence = null; });
  rerender(<ListenReview project={project} {...props}/>);
  expect(screen.queryByText("建议回听")).toBeNull();
});
