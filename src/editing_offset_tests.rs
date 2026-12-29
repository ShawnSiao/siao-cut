use super::*;

#[test]
fn offset_all_checks_the_selected_version_and_count_and_undoes_in_one_step() {
    let temp = tempdir().unwrap();
    let mut db = db::open_at(&temp.path().join("test.db")).unwrap();
    let edit = fixture(&mut db, &temp.path().join("audio.wav"));
    let id = &edit.draft.project_id;
    let mut request = ProjectMutation {
        project_id: id.clone(),
        mutation_id: "shift-selection".into(),
        expected_version_id: edit.expected_version_id,
        operation: ProjectOperation::OffsetAll {
            segment_count: 2,
            delta: 0.125,
        },
    };
    assert!(
        mutate(&mut db, &request)
            .unwrap_err()
            .to_string()
            .contains("editing_version_conflict")
    );
    project::add_segment(&mut db, id, 2.0, 3.0, "second".into(), None).unwrap();
    assert!(
        mutate(&mut db, &request)
            .unwrap_err()
            .to_string()
            .contains("editing_version_conflict")
    );
    request.expected_version_id = project::current_version_id(&db, id).unwrap();
    let receipt = mutate(&mut db, &request).unwrap();
    assert_eq!(receipt, mutate(&mut db, &request).unwrap());
    let starts = |db: &rusqlite::Connection| {
        project::select_segments(db, id)
            .unwrap()
            .into_iter()
            .map(|s| s.start)
            .collect::<Vec<_>>()
    };
    assert_eq!(starts(&db), [0.125, 2.125]);
    let shifted = project::current_version_id(&db, id).unwrap();
    let mut history = ProjectMutation {
        project_id: id.clone(),
        mutation_id: "desktop-undo".into(),
        expected_version_id: shifted.clone(),
        operation: ProjectOperation::MoveHistory { undo: true },
    };
    let receipt = mutate(&mut db, &history).unwrap();
    assert_eq!(starts(&db), [0.0, 2.0]);
    assert!(receipt.get("project").is_none());
    assert!(receipt.to_string().len() < 1024);
    assert_eq!(
        receipt["versionId"],
        request.expected_version_id.clone().unwrap()
    );
    assert_eq!(receipt, mutate(&mut db, &history).unwrap());
    history.mutation_id = "desktop-redo".into();
    history.operation = ProjectOperation::MoveHistory { undo: false };
    assert!(mutate(&mut db, &history).is_err());
    history.expected_version_id = request.expected_version_id;
    let redone = mutate(&mut db, &history).unwrap();
    assert_eq!(redone["versionId"], shifted.unwrap());
    assert_eq!(starts(&db), [0.125, 2.125]);
}

#[test]
fn sparse_offset_is_ordered_scoped_and_rejects_invalid_positions() {
    let temp = tempdir().unwrap();
    let mut db = db::open_at(&temp.path().join("test.db")).unwrap();
    let edit = fixture(&mut db, &temp.path().join("audio.wav"));
    let id = &edit.draft.project_id;
    for start in [4., 2.] {
        project::add_segment(&mut db, id, start, start + 1., "later".into(), None).unwrap();
    }
    let mut request = ProjectMutation {
        project_id: id.clone(),
        mutation_id: "sparse".into(),
        expected_version_id: project::current_version_id(&db, id).unwrap(),
        operation: ProjectOperation::OffsetSelection {
            mask: vec![0b101],
            segment_count: 3,
            delta: 0.1,
        },
    };
    for mask in [vec![], vec![0], vec![1, 0], vec![0b1001]] {
        request.operation = ProjectOperation::OffsetSelection {
            mask,
            segment_count: 3,
            delta: 0.1,
        };
        assert!(
            mutate(&mut db, &request)
                .unwrap_err()
                .to_string()
                .contains("invalid_request")
        );
    }
    request.operation = ProjectOperation::OffsetSelection {
        mask: vec![0b101],
        segment_count: 3,
        delta: 0.1,
    };
    mutate(&mut db, &request).unwrap();
    assert_eq!(
        project::select_segments(&db, id)
            .unwrap()
            .iter()
            .map(|s| s.start)
            .collect::<Vec<_>>(),
        [0.1, 2.0, 4.1]
    );
}
