use super::*;
use crate::model::TimelineRange;
use tempfile::tempdir;

// Keep nine seconds out of every ten. At 200 ranges the filter graph alone
// exceeds the Windows command-line limit, even for short ASCII media paths.
fn timeline_with_ranges(count: usize) -> TimelineMap {
    let kept_ranges = (0..count)
        .map(|i| TimelineRange {
            source_start: i as f64 * 10.0,
            source_end: i as f64 * 10.0 + 9.0,
            output_start: i as f64 * 9.0,
            output_end: (i + 1) as f64 * 9.0,
        })
        .collect();
    TimelineMap {
        source_duration: count as f64 * 10.0 - 1.0,
        output_duration: count as f64 * 9.0,
        kept_ranges,
        cuts: Vec::new(),
    }
}

fn command_for(map: &TimelineMap, encoder: &str) -> EncodeCommand {
    build_command(CommandSpec {
        ffmpeg: "ffmpeg",
        source: Path::new("素材 folder/input.mp4"),
        output: Path::new("输出 folder/video.part.mp4"),
        map,
        has_video: true,
        has_audio: true,
        subtitle_path: Some(Path::new("字幕 folder/title.ass")),
        subtitle_delivery: SubtitleDelivery::Burned,
        subtitle_language: Some("zh"),
        encoder,
        canvas_settings: Default::default(),
    })
    .unwrap()
}

#[test]
fn timeline_ranges_survive_inline_and_streamed_filter_graphs() {
    for count in [1, 50, 200, 500] {
        let map = timeline_with_ranges(count);
        let mut previous_graph = None;
        for encoder in ["h264_mf", "mpeg4"] {
            let command = command_for(&map, encoder);
            let args = command
                .process
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(args.contains(&"素材 folder/input.mp4"));
            assert_eq!(args.last(), Some(&"输出 folder/video.part.mp4"));
            assert!(args.windows(2).any(|pair| pair == ["-progress", "pipe:1"]));
            assert!(args.join(" ").encode_utf16().count() < 32_767);
            let graph = if count < 200 {
                assert!(command.filter_input.is_none());
                args.windows(2)
                    .find(|pair| pair[0] == "-filter_complex")
                    .unwrap()[1]
                    .to_owned()
            } else {
                assert!(!args.contains(&"-filter_complex"));
                assert!(
                    args.windows(2)
                        .any(|pair| pair == ["-/filter_complex", "pipe:0"])
                );
                let input = command.filter_input.unwrap();
                assert!(input.encode_utf16().count() > 32_767);
                input
            };
            assert_eq!(graph.matches("[0:v]trim=").count(), count);
            assert_eq!(graph.matches("[0:a]atrim=").count(), count);
            assert_eq!(graph.matches("afade=t=out:st=8.970000").count(), count);
            assert!(graph.contains(&format!("concat=n={count}:v=1:a=1[vcat][acat]")));
            assert!(graph.contains("subtitles=filename='字幕 folder/title.ass'"));
            if let Some(previous) = previous_graph.replace(graph.clone()) {
                assert_eq!(graph, previous);
            }
        }
    }
}

#[test]
fn cancelled_large_export_never_starts_an_encoder_or_replaces_the_target() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE export_jobs(id TEXT, cancel_requested_at TEXT);
                     INSERT INTO export_jobs VALUES('cancelled','now');",
    )
    .unwrap();
    let temp = tempdir().unwrap();
    let output = temp.path().join("render.mp4");
    let partial = partial_path(&output, "cancelled");
    fs::write(&output, b"previous").unwrap();
    let map = timeline_with_ranges(200);
    let mut attempts = 0;
    let selected = encode_with_fallback(&["h264_mf".into(), "mpeg4".into()], &partial, |encoder| {
        attempts += 1;
        run_encode_attempt(&db, "cancelled", &map, command_for(&map, encoder))
    })
    .unwrap();
    assert_eq!(attempts, 1);
    assert!(selected.is_none());
    assert!(!partial.exists());
    assert_eq!(fs::read(output).unwrap(), b"previous");
}

#[test]
fn registration_binds_the_audited_digest_and_rejects_changed_media() {
    let temp = tempdir().unwrap();
    let media = temp.path().join("sample.wav");
    let output = temp.path().join("output.mp4");
    fs::write(&media, b"original").unwrap();
    let mut db = db::open_at(&temp.path().join("audit.db")).unwrap();
    let project = project::create(&mut db, &media, None).unwrap();
    project::add_segment(&mut db, &project.id, 0.0, 1.0, "字幕".into(), None).unwrap();
    let request = || ExportRequest {
        output: &output,
        subtitle_delivery: SubtitleDelivery::Burned,
        language: None,
        subtitle_mode: SubtitleMode::Source,
        allow_stale_translation: false,
        start_delay_ms: None,
        job_id: None,
    };
    let job = register(&mut db, &project.id, request()).unwrap();
    let bound: String = db
        .query_row(
            "SELECT source_sha256 FROM export_jobs WHERE id=?1",
            [&job.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bound, project.media.sha256);
    fs::write(&media, b"replaced").unwrap();
    let error = register(&mut db, &project.id, request()).unwrap_err();
    assert!(error.to_string().contains("审计未通过"));
    let error = run(&mut db, &job.id).unwrap_err();
    assert!(error.to_string().contains("export_source_changed"));
    assert!(!output.exists());
}
