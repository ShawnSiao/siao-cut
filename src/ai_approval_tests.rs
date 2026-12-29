use super::*;
use crate::db;

fn setup() -> (tempfile::TempDir, Connection, AiSendSpec) {
    let temp = tempfile::tempdir().unwrap();
    let mut db = db::open_at(&temp.path().join("test.db")).unwrap();
    let media = temp.path().join("private.wav");
    std::fs::write(&media, b"test").unwrap();
    let p = project::create(&mut db, &media, Some("private title".into())).unwrap();
    project::add_segment(&mut db, &p.id, 0., 2., "Actual subtitle 字幕".into(), None).unwrap();
    let spec = AiSendSpec {
        project_id: p.id.clone(),
        expected_version_id: project::current_version_id(&db, &p.id).unwrap().unwrap(),
        kind: "polish".into(),
        language: None,
        instruction_locale: "zh-CN".into(),
        task_id: None,
        target: ExecutionTarget::Codex,
    };
    (temp, db, spec)
}

fn fake_enqueue(
    db: &mut Connection,
    task_id: &str,
    _: ExecutionTarget,
) -> Result<crate::model::AgentRun> {
    let p = project::load(db, &tasks::project_id(db, task_id)?)?;
    let task = p.tasks.iter().find(|t| t.id == task_id).unwrap();
    let run_id = new_id("ar");
    let ids = crate::translation::task_segment_ids(db, task_id)?;
    let plan = crate::agent::batching::plan(db, &task.kind, &ids)?;
    db.execute("INSERT INTO agent_runs(id,task_id,project_id,status,base_version_id,progress,current_batch,batch_count,timeout_seconds,created_at,updated_at,attempt_count) VALUES(?1,?2,?3,'queued',?4,0,0,?6,30,?5,?5,1)",
        params![run_id, task_id, p.id, task.base_version_id, now(), plan.len()])?;
    for (i, ids) in plan.iter().enumerate() {
        db.execute("INSERT INTO agent_run_batches(id,run_id,ordinal,status,segment_ids_json,created_at,updated_at) VALUES(?1,?2,?3,'queued',?4,?5,?5)",
            params![new_id("arb"),run_id,i,serde_json::to_string(ids)?,now()])?;
    }
    agent_runner::load(db, &run_id)
}

#[test]
fn fresh_preview_is_read_only_and_matches_the_persisted_claim_for_every_task_kind() -> Result<()> {
    let (_temp, mut db, mut spec) = setup();
    project::add_segment(
        &mut db,
        &spec.project_id,
        2.,
        4.,
        "未修改的第二句".into(),
        None,
    )?;
    spec.expected_version_id = project::current_version_id(&db, &spec.project_id)?.unwrap();
    for kind in [
        "proofread",
        "translate",
        "punctuate",
        "speaker_names",
        "summary",
        "cut",
        "polish",
        "edit",
    ] {
        spec.kind = kind.into();
        spec.language = (kind == "translate").then(|| "en".into());
        spec.task_id = None;
        let before: i64 = db.query_row("SELECT total_changes()", [], |row| row.get(0))?;
        let fresh = build_payload(&mut db, &spec)?;
        let after: i64 = db.query_row("SELECT total_changes()", [], |row| row.get(0))?;
        assert_eq!(before, after, "{kind} preview wrote temporary rows");
        let task = tasks::create_with_locale(
            &mut db,
            &spec.project_id,
            kind,
            spec.language.clone(),
            &spec.instruction_locale,
        )?;
        let project = project::load(&db, &spec.project_id)?;
        let claim = tasks::build_claim_payload(&db, &project, &task)?;
        assert_eq!(fresh, api_executor::remote_payload(claim)?, "{kind}");
        spec.task_id = Some(task.id);
        assert_eq!(fresh, build_payload(&mut db, &spec)?, "{kind}");
    }
    Ok(())
}

#[test]
fn preview_contains_actual_scope_but_creates_no_task_or_run() {
    let (_temp, mut db, spec) = setup();
    let result = preview(&mut db, spec.clone()).unwrap();
    let payload: Value = serde_json::from_str(&result.payload_json).unwrap();
    assert_eq!(payload["segments"][0]["text"], "Actual subtitle 字幕");
    assert_eq!(result.character_count, 18);
    assert!(!result.receiver_verified);
    for forbidden in [
        "private.wav",
        "private title",
        "projectId",
        "taskId",
        "leaseId",
        "apiKey",
    ] {
        assert!(!result.payload_json.contains(forbidden), "{forbidden}");
    }
    assert!(
        project::load(&db, &spec.project_id)
            .unwrap()
            .tasks
            .is_empty()
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM agent_runs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn translation_approval_matches_partitioned_send_without_changing_the_manual_claim() {
    use crate::agent::batching;
    let (_temp, mut db, mut spec) = setup();
    spec.kind = "translate".into();
    spec.language = Some("en".into());
    let tx = db.transaction().unwrap();
    for i in 1..=60 {
        tx.execute(
            "INSERT INTO segments(id,project_id,start_seconds,end_seconds,text) VALUES(?1,?2,?3,?4,?5)",
            params![format!("s-{i}"), spec.project_id, i*2, i*2+1, format!("第{i}段")],
        ).unwrap();
    }
    tx.execute(
        "INSERT INTO words(id,project_id,segment_id,start_seconds,end_seconds,text,confidence,ordinal)
         VALUES('w-1',?1,'s-1',2,3,'raw-word',0.75,0)",
        [&spec.project_id],
    ).unwrap();
    project::snapshot_in_transaction(&tx, &spec.project_id, "translation fixture").unwrap();
    tx.commit().unwrap();
    crate::translation::replace_language(
        &mut db,
        &spec.project_id,
        "en",
        0,
        vec![("字幕".into(), "subtitles".into())],
    )
    .unwrap();
    spec.expected_version_id = project::current_version_id(&db, &spec.project_id)
        .unwrap()
        .unwrap();
    let preview = preview(&mut db, spec.clone()).unwrap();
    assert_eq!(preview.segment_count, 61);
    let (run, _) = consume_with(&mut db, &preview.approval_id, None, fake_enqueue).unwrap();
    let (_, _, claim) = tasks::claim(&mut db, "test-worker", Some(&run.task_id))
        .unwrap()
        .unwrap();
    assert_eq!(claim["segments"][1]["words"][0]["text"], "raw-word");
    assert!(claim["segments"][1]["sourceHash"].is_string());
    let ids: Vec<String> =
        serde_json::from_value(claim["translationContext"]["segmentIds"].clone()).unwrap();
    assert_eq!(ids.len(), 61);
    let mut changed = claim.clone();
    changed["translationContext"]["glossary"][0]["target"] = json!("unapproved");
    assert!(payload_for_run(&db, &run, changed).is_err());
    let mut payload = payload_for_run(&db, &run, claim).unwrap();
    assert_eq!(
        serde_json::to_string(&payload).unwrap(),
        preview.payload_json
    );
    let expected = payload["segments"].clone();
    let mut segments = batching::take_segments(&mut payload).unwrap();
    let batches = batching::plan(&db, "translate", &ids).unwrap();
    assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [60, 1]);
    let mut combined = vec![];
    for ids in &batches {
        let task = batching::payload_for_batch(&payload, &mut segments, ids).unwrap();
        assert_eq!(api_executor::remote_payload(task.clone()).unwrap(), task);
        let context = &task["translationContext"];
        assert!(context.get("segmentIds").is_none());
        assert_eq!(context["glossary"][0]["target"], "subtitles");
        assert_eq!(context["subtitleConstraints"]["maxLineCharacters"], 42);
        for (id, segment) in ids.iter().zip(task["segments"].as_array().unwrap()) {
            assert_eq!(&segment["id"], id);
            assert!(segment.get("sourceHash").is_none());
            assert!(segment.get("words").is_none());
            combined.push(segment.clone());
        }
    }
    assert_eq!(Value::Array(combined), expected);
    assert!(segments.is_empty());
}

#[test]
fn repeated_confirmation_after_reopen_returns_the_same_run_and_dispatch_is_fenced() {
    let (temp, mut db, spec) = setup();
    let preview = preview(&mut db, spec.clone()).unwrap();
    let (run, launch) = consume_with(&mut db, &preview.approval_id, None, fake_enqueue).unwrap();
    assert!(launch);
    drop(db);
    let mut db = db::open_at(&temp.path().join("test.db")).unwrap();
    let (same, launch) = consume_with(&mut db, &preview.approval_id, None, |_, _, _| {
        panic!("must not enqueue twice")
    })
    .unwrap();
    assert!(!launch);
    assert_eq!(same.id, run.id);
    let project = project::load(&db, &spec.project_id).unwrap();
    let payload = tasks::build_claim_payload(&db, &project, &project.tasks[0]).unwrap();
    assert_eq!(
        payload_for_run(&db, &run, payload).unwrap(),
        serde_json::from_str::<Value>(&preview.payload_json).unwrap()
    );
    authorize_dispatch(&db, &run, "batch-1").unwrap();
    assert!(
        validate_resume(&db, &run.id)
            .unwrap_err()
            .to_string()
            .contains("ai_dispatch_uncertain")
    );
    assert!(
        authorize_dispatch(&db, &run, "batch-1")
            .unwrap_err()
            .to_string()
            .contains("ai_dispatch_uncertain")
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM agent_runs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn changed_project_or_context_cannot_consume_old_consent() {
    let (_temp, mut db, spec) = setup();
    let approved = preview(&mut db, spec.clone()).unwrap();
    project::add_segment(
        &mut db,
        &spec.project_id,
        3.,
        4.,
        "Another subtitle".into(),
        None,
    )
    .unwrap();
    let error = consume_with(&mut db, &approved.approval_id, None, |_, _, _| {
        panic!("stale consent must not launch")
    })
    .unwrap_err();
    assert!(error.to_string().contains("ai_approval_stale"));
    assert!(
        project::load(&db, &spec.project_id)
            .unwrap()
            .tasks
            .is_empty()
    );
}

#[test]
fn different_payload_and_configuration_are_rejected_before_dispatch() {
    let (_temp, mut db, spec) = setup();
    let mut approved = preview(&mut db, spec).unwrap();
    let (run, _) = consume_with(&mut db, &approved.approval_id, None, fake_enqueue).unwrap();
    let mut payload: Value = serde_json::from_str(&approved.payload_json).unwrap();
    payload["segments"][0]["text"] = json!("unapproved text");
    assert!(payload_for_run(&db, &run, payload).is_err());
    approved.configuration_revision = "different configuration".into();
    db.execute(
        "UPDATE ai_send_approvals SET preview_json=?2 WHERE id=?1",
        params![
            approved.approval_id,
            serde_json::to_string(&approved).unwrap()
        ],
    )
    .unwrap();
    assert!(authorize_dispatch(&db, &run, "batch").is_err());
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM ai_approval_dispatches", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn enqueue_failure_rolls_back_task_and_preserves_retryable_approval() {
    let (_temp, mut db, spec) = setup();
    let approved = preview(&mut db, spec.clone()).unwrap();
    assert!(
        consume_with(&mut db, &approved.approval_id, None, |_, _, _| bail!(
            "simulated disk failure"
        ))
        .is_err()
    );
    assert!(
        project::load(&db, &spec.project_id)
            .unwrap()
            .tasks
            .is_empty()
    );
    assert!(
        consume_with(&mut db, &approved.approval_id, None, fake_enqueue)
            .unwrap()
            .1
    );
}

#[test]
fn repreview_of_a_waiting_task_uses_the_latest_text_and_replaces_it_only_on_confirmation() {
    let (_temp, mut db, mut spec) = setup();
    let old =
        tasks::create_with_locale(&mut db, &spec.project_id, "polish", None, "zh-CN").unwrap();
    project::add_segment(
        &mut db,
        &spec.project_id,
        3.,
        4.,
        "Text added while awaiting consent".into(),
        None,
    )
    .unwrap();
    spec.expected_version_id = project::current_version_id(&db, &spec.project_id)
        .unwrap()
        .unwrap();
    spec.task_id = Some(old.id.clone());
    let approved = preview(&mut db, spec.clone()).unwrap();
    assert!(
        approved
            .payload_json
            .contains("Text added while awaiting consent")
    );
    assert_eq!(project::load(&db, &spec.project_id).unwrap().tasks.len(), 1);
    let (run, _) = consume_with(&mut db, &approved.approval_id, None, fake_enqueue).unwrap();
    assert_ne!(run.task_id, old.id);
    let current = project::load(&db, &spec.project_id).unwrap();
    assert_eq!(
        current
            .tasks
            .iter()
            .find(|t| t.id == old.id)
            .unwrap()
            .status,
        "cancelled"
    );
    let task = current.tasks.iter().find(|t| t.id == run.task_id).unwrap();
    let payload = tasks::build_claim_payload(&db, &current, task).unwrap();
    assert_eq!(
        payload_for_run(&db, &run, payload).unwrap()["segments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn only_confirmed_previews_persist_subtitle_text_and_only_after_matching_the_digest() {
    let (_temp, mut db, spec) = setup();
    let first = preview(&mut db, spec.clone()).unwrap();
    let second = preview(&mut db, spec).unwrap();
    assert_ne!(first.approval_id, second.approval_id);
    assert_eq!(first.payload_json, second.payload_json);
    assert!(first.payload_json.contains("Actual subtitle"));
    let copies = |db: &Connection| {
        db.query_row(
        "SELECT COUNT(*) FROM ai_send_approvals WHERE instr(preview_json,'Actual subtitle') > 0",
        [], |row| row.get::<_, i64>(0)
    ).unwrap()
    };
    assert_eq!(copies(&db), 0);
    db.execute("UPDATE ai_send_approvals SET preview_json=json_set(preview_json,'$.payloadHash','changed') WHERE id=?1", [&first.approval_id]).unwrap();
    let error = consume_with(&mut db, &first.approval_id, None, |_, _, _| {
        panic!("changed digest must not launch")
    })
    .unwrap_err();
    assert!(error.to_string().contains("ai_approval_stale"));
    assert_eq!(copies(&db), 0);
    consume_with(&mut db, &second.approval_id, None, fake_enqueue).unwrap();
    assert_eq!(copies(&db), 1);
    assert_eq!(
        load(&db, &second.approval_id).unwrap().payload_json,
        second.payload_json
    );
}

#[test]
fn retry_only_authorizes_the_missing_translation_and_fences_reused_dispatch() -> Result<()> {
    let (_temp, mut db, mut spec) = setup();
    spec.kind = "translate".into();
    spec.language = Some("en".into());
    // Force two batches by text length, far below the segment limit.
    project::add_segment(&mut db, &spec.project_id, 3., 7., "字".repeat(12000), None)?;
    spec.expected_version_id = project::current_version_id(&db, &spec.project_id)?.unwrap();
    let first = preview(&mut db, spec.clone())?;
    assert_eq!(first.batch_count, 2);
    let err = consume_with(&mut db, &first.approval_id, Some(1), |_, _, _| {
        panic!("exceeded cap")
    })
    .unwrap_err();
    assert!(err.to_string().contains("ai_batch_budget_exceeded"));
    let (old, _) = consume_with(&mut db, &first.approval_id, Some(2), fake_enqueue)?;
    db.execute(
        "UPDATE agent_runs SET status='failed' WHERE id=?1",
        [&old.id],
    )?;
    db.execute(
        "UPDATE tasks SET status='failed' WHERE id=?1",
        [&old.task_id],
    )?;
    db.execute("UPDATE agent_run_batches SET status='completed',result_json='{}',attempt_count=1,usage_json='{}' WHERE run_id=?1 AND ordinal=0", [&old.id])?;
    let retry = preview(&mut db, spec.clone())?;
    assert_eq!(
        (
            retry.segment_count,
            retry.character_count,
            retry.reused_batch_count
        ),
        (1, 12000, 1)
    );
    assert!(!retry.payload_json.contains("Actual subtitle"));
    let mut other = spec.clone();
    other.language = Some("ja".into());
    assert_eq!(preview(&mut db, other)?.reused_batch_count, 0);
    db.execute(
        "UPDATE agent_run_batches SET status='failed' WHERE run_id=?1 AND ordinal=0",
        [&old.id],
    )?;
    assert!(consume_with(&mut db, &retry.approval_id, Some(1), fake_enqueue).is_err());
    db.execute(
        "UPDATE agent_run_batches SET status='completed' WHERE run_id=?1 AND ordinal=0",
        [&old.id],
    )?;
    let (run, _) = consume_with(&mut db, &retry.approval_id, Some(1), fake_enqueue)?;
    let seeded = agent_runner::load(&db, &run.id)?;
    assert_eq!(seeded.batches[0].status, "completed");
    assert_eq!(seeded.batches[0].attempt_count, 0);
    assert!(seeded.batches[0].usage.is_none());
    assert!(authorize_dispatch(&db, &run, &seeded.batches[0].id).is_err());
    authorize_dispatch(&db, &run, &seeded.batches[1].id)?;
    assert!(authorize_dispatch(&db, &run, &seeded.batches[1].id).is_err());
    Ok(())
}
