import { useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { ChevronLeft, ChevronRight, Headphones, LocateFixed, Pause } from "lucide-react";
import { formatTime } from "../app-view-model";
import { tr } from "../i18n";
import type { Project, Segment } from "../types";
import "./listen-review.css";

type Candidate = { segment: Segment; confidence: number; start: number; end: number };
const CONTEXT = 0.5;

export function listenCandidates({ transcript, timeline, speechInsights }: Project) {
  // The source time of a removed word must not flag another part of the same segment.
  const rangeFor = (start: number, end: number) => {
    const ranges = timeline.keptRanges;
    if (!timeline.cuts.length) return { sourceStart: 0, sourceEnd: timeline.sourceDuration || Infinity };
    let low = 0, high = ranges.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (ranges[mid].sourceEnd <= start) low = mid + 1;
      else high = mid;
    }
    const range = ranges[low];
    return range?.sourceStart < end ? range : null;
  };
  const weakest = new Map<string, { confidence: number; start: number; end: number }>();
  for (const word of speechInsights.evidence) {
    if (word.kind !== "low_confidence" || word.confidence == null || !rangeFor(word.start, word.end)) continue;
    if (word.confidence < (weakest.get(word.segmentId)?.confidence ?? 1)) {
      weakest.set(word.segmentId, { start: word.start, end: word.end, confidence: word.confidence });
    }
  }
  const candidates: Candidate[] = [];
  for (const segment of transcript.segments) {
    const word = weakest.get(segment.id);
    if (word == null && (segment.confidence == null || segment.confidence >= 0.8)) continue;
    const range = rangeFor(word?.start ?? segment.start, word?.end ?? segment.end);
    if (!range) continue;
    const start = Math.max(range.sourceStart, segment.start - CONTEXT);
    const end = Math.min(range.sourceEnd, segment.end + CONTEXT);
    if (end > start) candidates.push({ segment, start, end, confidence: Math.min(word?.confidence ?? 1, segment.confidence ?? 1) });
  }
  return candidates;
}

export function ListenReview({ project, mediaUrl, videoRef, onLocate }: {
  project: Project;
  mediaUrl: string | null;
  videoRef: RefObject<HTMLVideoElement | null>;
  onLocate: (segment: Segment) => void;
}) {
  const items = useMemo(() => listenCandidates(project), [project.transcript, project.timeline, project.speechInsights]);
  const [index, setIndex] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [failed, setFailed] = useState(false);
  const playback = useRef<AbortController | null>(null);
  useEffect(() => {
    const video = videoRef.current;
    return () => {
      if (!playback.current) return;
      playback.current.abort();
      playback.current = null;
      video?.pause();
    };
  }, [videoRef, mediaUrl]);
  const position = Math.min(index, items.length - 1);
  const item = items[position];
  if (!item) return null;

  function go(next: number, listen: boolean) {
    const candidate = items[next];
    const video = videoRef.current;
    playback.current?.abort();
    playback.current = null;
    setPlaying(false);
    setFailed(false);
    setIndex(next);
    onLocate(candidate.segment);
    if (!video) return;
    if (!listen) {
      video.pause();
      return;
    }
    const controller = new AbortController();
    const { signal } = controller;
    playback.current = controller;
    const finish = () => {
      controller.abort();
      playback.current = null;
      setPlaying(false);
    };
    video.currentTime = candidate.start;
    video.addEventListener("timeupdate", () => {
      if (video.currentTime >= candidate.end) {
        finish();
        video.pause();
      }
    }, { signal });
    video.addEventListener("seeking", () => {
      if (video.currentTime < candidate.start || video.currentTime > candidate.end) finish();
    }, { signal });
    video.addEventListener("pause", () => { if (video.paused) finish(); }, { signal });
    setPlaying(true);
    void video.play().catch(() => {
      if (!signal.aborted) {
        finish();
        setFailed(true);
      }
    });
  }

  return <section className="listen-review" aria-label={tr("app.listen.title")}>
    <header><strong>{tr("app.listen.title")}</strong><span>{position + 1} / {items.length}</span></header>
    <div className="listen-sentence" aria-live="polite">
      <span>{formatTime(item.segment.start)} · {Math.round(item.confidence * 100)}%</span>
      <span title={item.segment.text}>{item.segment.text}</span>
    </div>
    <div className="listen-actions">
      <button disabled={position === 0} aria-label={tr("app.listen.previous")} onClick={() => go(position - 1, false)}><ChevronLeft size={15}/></button>
      <button onClick={() => playing ? videoRef.current?.pause() : go(position, Boolean(mediaUrl))}>
        {playing ? <><Pause size={14}/>{tr("app.listen.pause")}</> : mediaUrl ? <><Headphones size={14}/>{tr("app.listen.play")}</> : <><LocateFixed size={14}/>{tr("app.listen.locate")}</>}
      </button>
      <button disabled={position + 1 === items.length} aria-label={tr("app.listen.next")} onClick={() => go(position + 1, false)}><ChevronRight size={15}/></button>
    </div>
    {failed && <small role="alert">{tr("app.listen.failed")}</small>}
  </section>;
}
