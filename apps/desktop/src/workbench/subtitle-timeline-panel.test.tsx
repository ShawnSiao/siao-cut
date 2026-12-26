import "@testing-library/jest-dom/vitest";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { sampleProject } from "../mock";
import { indexTrack, navigatorPaths } from "./timeline-window";
import {
  DEFAULT_TIMELINE_PREFERENCES,
  deriveTimelineReviewMarkers,
  parseTimelinePreferences,
  SubtitleTimelinePanel,
  timelinePercent,
  timelineTickInterval,
  TIMELINE_PREFERENCES_STORAGE_KEY,
} from "./subtitle-timeline-panel";

afterEach(() => {
  cleanup();
  localStorage.removeItem(TIMELINE_PREFERENCES_STORAGE_KEY);
});

describe("subtitle timeline model", () => {
  it("loads versioned preferences and falls back safely", () => {
    expect(parseTimelinePreferences(null)).toEqual(DEFAULT_TIMELINE_PREFERENCES);
    expect(parseTimelinePreferences("{broken")).toEqual(DEFAULT_TIMELINE_PREFERENCES);
    expect(parseTimelinePreferences(JSON.stringify({
      version: 1,
      expanded: false,
      mode: "review",
      zoom: 99,
      followPlayhead: false,
    }))).toEqual({
      version: 1,
      expanded: false,
      mode: "review",
      zoom: 3,
      followPlayhead: false,
    });
  });

  it("maps time without inflating segment geometry and chooses readable ticks", () => {
    expect(timelinePercent(5, 20)).toBe(25);
    expect(timelinePercent(-1, 20)).toBe(0);
    expect(timelinePercent(30, 20)).toBe(100);
    expect(timelineTickInterval(320, 2458)).toBe(15);
    expect(timelineTickInterval(0, 0)).toBe(10);
  });

  it("retains overlapping cues that started outside the window and observes half-open boundaries", () => {
    const rows = [{ start: 0, end: 15 }, { start: 1, end: 2 }, { start: 8, end: 10 }, { start: 16, end: 18 }];
    const track = indexTrack(rows);
    expect(track.visible(8, 16).map(({ index }) => index)).toEqual([0, 2]);
    expect(track.at(9)).toBe(rows[0]);
    expect(track.at(15)).toBeNull();
    expect(track.at(16)).toBe(rows[3]);
  });

  it("merges subpixel cues into navigator paths while preserving a one-cue selection", () => {
    const segments = Array.from({ length: 10000 }, (_, i) => ({ ...sampleProject.transcript.segments[0], id: String(i), start: i, end: i + 0.7 }));
    const paths = navigatorPaths(segments, new Set(["9999"]), 10000, 1000);
    expect(paths.normal).toBe("M0 .5H1000");
    expect(paths.selected).toBe("M999 .5H1000");
  });

  it("keeps distinct quality, Agent, transcription, edit, and audio markers", () => {
    const project = structuredClone(sampleProject);
    project.subtitleQuality.issues.push({ ...project.subtitleQuality.issues[0], id: "duplicate-gap" });
    const markers = deriveTimelineReviewMarkers(project, [{
      id: "review-1",
      projectId: project.id,
      runId: "run-1",
      segmentId: "s3",
      severity: "warning",
      kind: "short_fragment",
      message: "片段过短",
      status: "open",
      createdAt: "2026-07-29T00:00:00Z",
      resolvedAt: null,
    }], [{ kind: "silence", start: 20, end: 22, measuredValue: 2, threshold: 1.5, unit: "seconds", toolVersion: "test" }]);

    expect(markers.filter((marker) => marker.source === "quality")).toHaveLength(4);
    expect(markers.some((marker) => marker.source === "agent" && marker.segmentId === "s2")).toBe(true);
    expect(markers.some((marker) => marker.source === "transcription" && marker.segmentId === "s3")).toBe(true);
    expect(markers.some((marker) => marker.source === "edit" && marker.segmentId === "s1")).toBe(true);
    expect(markers.some((marker) => marker.source === "audio" && marker.detailTarget === "analysis")).toBe(true);
  });
});

describe("SubtitleTimelinePanel", () => {
  it("windows 5000 selected cues, speaker turns and review markers and keeps keyboard focus on scroll", () => {
    const project = structuredClone(sampleProject);
    const segments = Array.from({ length: 5000 }, (_, i) => ({
      id: `cue-${i}`, start: i * 3, end: i * 3 + 2, text: `文稿 ${i}`, confidence: 1,
    }));
    project.transcript.segments = segments;
    project.edits = segments.map(({ id, start, end }) => ({ id: `cut-${id}`, segmentId: id, start, end, kind: "word_cut", reason: "", status: "applied" }));
    project.subtitleQuality.issues = segments.map(({ id }) => ({ ...project.subtitleQuality.issues[0], id, segmentId: id }));
    const speakerTrack = {
      status: "ready", runtimeVersion: "", segmentationModel: "", embeddingModel: "", providerId: "", modelId: "",
      sourceKind: "cascade", generatedAt: null,
      speakers: [{ id: "a", label: "主持人", colorIndex: 0, createdAt: "", sourceLabel: "" }],
      associations: segments.map(({ id }) => ({ segmentId: id, speakerId: "a", source: "manual", confidence: 1, updatedAt: "" })),
      turns: segments.map(({ id, start, end }) => ({ id, start, end, speakerId: "a", source: "manual", confidence: 1, modelVersion: "", createdAt: "" })),
    };
    const onSelectSegment = vi.fn(), onSeek = vi.fn(), onOpenReviewDetail = vi.fn(), onRestoreCut = vi.fn();
    const { container } = render(<SubtitleTimelinePanel
      project={project} speakerTrack={speakerTrack} transcriptionReviews={[]} waveformUrl={null}
      playback={{ playing: false, currentTime: 14997.5, duration: 15000 }}
      selectedId="cue-4999" selectedSegmentIds={segments.map(({ id }) => id)} busy={false}
      onSelectSegment={onSelectSegment} onSeek={onSeek} onTogglePlayback={vi.fn()}
      onNudgeSelected={vi.fn()} onOpenTiming={vi.fn()} onOpenReviewDetail={onOpenReviewDetail} onRestoreCut={onRestoreCut}
    />);
    expect(container.querySelectorAll(".subtitle-timeline-segment")).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "展开时间线" }));
    fireEvent.click(screen.getByRole("button", { name: /高级审校/ }));
    const first = screen.getByRole("button", { name: /^字幕 1，/ });
    act(() => first.focus());
    expect(screen.queryByText("文稿 4999")).toBeNull();
    const scroll = container.querySelector<HTMLDivElement>(".subtitle-timeline-scroll")!;
    scroll.scrollLeft = parseFloat(container.querySelector<HTMLElement>(".subtitle-timeline-canvas")!.style.width) - 960;
    fireEvent.scroll(scroll);
    expect(first).toHaveFocus();
    const last = screen.getByRole("button", { name: /^字幕 5000，/ });
    expect(last).toHaveClass("selected", "active", "applied");
    expect(last.title).toContain("主持人");
    for (const selector of [".subtitle-timeline-segment", ".subtitle-timeline-speakers > span", ".subtitle-timeline-review-markers button", ".subtitle-timeline-ruler i"]) {
      const count = container.querySelectorAll(selector).length;
      expect(count).toBeGreaterThan(0);
      expect(count).toBeLessThan(70);
    }
    expect(container.querySelectorAll(".subtitle-timeline-navigator path")).toHaveLength(2);
    fireEvent.click(last);
    expect(onSelectSegment).toHaveBeenCalledWith(segments.at(-1));
    fireEvent.click(container.querySelectorAll(".subtitle-timeline-review-markers button").item(0));
    expect(onOpenReviewDetail).toHaveBeenCalledWith(expect.objectContaining({ source: "quality" }));
    const playhead = screen.getByRole("slider", { name: "时间轴播放头" });
    fireEvent.keyDown(playhead, { key: "ArrowLeft", shiftKey: true });
    expect(onSeek).toHaveBeenLastCalledWith(14997.4);
    fireEvent.keyDown(playhead, { key: "End" });
    expect(onSeek).toHaveBeenLastCalledWith(15000);
    fireEvent.click(screen.getByRole("button", { name: "恢复剪辑" }));
    expect(onRestoreCut).toHaveBeenCalledWith("cut-cue-4999");
    const canvas = container.querySelector<HTMLElement>(".subtitle-timeline-canvas")!;
    const width = parseFloat(canvas.style.width);
    fireEvent.click(screen.getByRole("button", { name: "放大时间轴" }));
    expect(parseFloat(canvas.style.width)).toBeGreaterThan(width);
    vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue(new DOMRect(-100, 0, 400, 100));
    fireEvent.pointerDown(canvas, { clientX: 100, pointerId: 1 });
    expect(onSeek).toHaveBeenLastCalledWith(7500);
    fireEvent.pointerUp(canvas, { clientX: 200, pointerId: 1 });
    expect(onSeek).toHaveBeenLastCalledWith(11250);
    fireEvent.click(screen.getByRole("button", { name: "收起时间线" }));
    expect(container.querySelectorAll(".subtitle-timeline-segment")).toHaveLength(0);
  });

  it("starts collapsed and preserves the selected expanded review mode", async () => {
    const onOpenReviewDetail = vi.fn();
    render(<SubtitleTimelinePanel
      project={structuredClone(sampleProject)}
      speakerTrack={null}
      transcriptionReviews={[]}
      waveformUrl={null}
      playback={{ playing: false, currentTime: 13.4, duration: 278 }}
      selectedId="s2"
      selectedSegmentIds={["s2"]}
      busy={false}
      onSelectSegment={vi.fn()}
      onSeek={vi.fn()}
      onTogglePlayback={vi.fn()}
      onNudgeSelected={vi.fn()}
      onOpenTiming={vi.fn()}
      onOpenReviewDetail={onOpenReviewDetail}
      onRestoreCut={vi.fn()}
      canEnterFocusReview
      onEnterFocusReview={vi.fn()}
    />);

    expect(screen.getByRole("region", { name: "字幕时间轴" })).toHaveClass("collapsed");
    fireEvent.click(screen.getByRole("button", { name: "展开时间线" }));
    expect(screen.getByRole("button", { name: "精细编辑" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("slider", { name: "缩放比例" })).toHaveValue("160");
    expect(screen.getByRole("region", { name: "字幕时间轴" })).toHaveClass("expanded", "edit");

    fireEvent.click(screen.getByRole("button", { name: /高级审校/ }));
    expect(screen.getByRole("region", { name: "字幕时间轴" })).toHaveClass("review");
    expect(screen.getByRole("button", { name: "专注审阅" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "收起时间线" }));
    expect(screen.getByRole("region", { name: "字幕时间轴" })).toHaveClass("collapsed", "overview");
    fireEvent.click(screen.getByRole("button", { name: "展开时间线" }));
    expect(screen.getByRole("region", { name: "字幕时间轴" })).toHaveClass("expanded", "review");

    await waitFor(() => expect(JSON.parse(localStorage.getItem(TIMELINE_PREFERENCES_STORAGE_KEY) ?? "{}")).toMatchObject({
      expanded: true,
      mode: "review",
      zoom: 1.6,
    }));

    fireEvent.click(screen.getAllByRole("button", { name: /质量问题/ })[0]);
    expect(onOpenReviewDetail).toHaveBeenCalledWith(expect.objectContaining({ source: "quality", detailTarget: "quality" }));
  });

  it("uses whole-segment nudge actions and keeps exact timing separate", () => {
    const onNudgeSelected = vi.fn();
    const onOpenTiming = vi.fn();
    const project = structuredClone(sampleProject);
    render(<SubtitleTimelinePanel
      project={project}
      speakerTrack={null}
      transcriptionReviews={[]}
      waveformUrl={null}
      playback={{ playing: false, currentTime: 13.4, duration: 278 }}
      selectedId="s2"
      selectedSegmentIds={["s2"]}
      busy={false}
      onSelectSegment={vi.fn()}
      onSeek={vi.fn()}
      onTogglePlayback={vi.fn()}
      onNudgeSelected={onNudgeSelected}
      onOpenTiming={onOpenTiming}
      onOpenReviewDetail={vi.fn()}
      onRestoreCut={vi.fn()}
    />);

    fireEvent.click(screen.getByRole("button", { name: "展开时间线" }));
    fireEvent.click(screen.getByRole("button", { name: "前移 0.1 秒" }));
    fireEvent.click(screen.getByRole("button", { name: "后移 0.1 秒" }));
    expect(onNudgeSelected).toHaveBeenNthCalledWith(1, "s2", -0.1);
    expect(onNudgeSelected).toHaveBeenNthCalledWith(2, "s2", 0.1);

    fireEvent.click(screen.getByRole("button", { name: "精确时间" }));
    expect(onOpenTiming).toHaveBeenCalledWith(expect.objectContaining({ id: "s2" }));
  });
});
