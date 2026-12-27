use super::*;
use FieldTest::*;
use FieldValue::*;

async fn library() -> (tempfile::TempDir, Storage) {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    db.write(|db| {
        db.execute_batch(
            r"
        INSERT INTO folders(id,name) VALUES(1,'News');
        INSERT INTO feeds(id,url,source,config,folder_id) VALUES
            (1,'https://one/','feed','null',1),(2,'https://two/','feed','null',1);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<11)
        INSERT INTO entry_identities(id,feed_id) SELECT i,iif(i=11,2,1) FROM n;
        INSERT INTO entries(id,feed_id,title) SELECT id,feed_id,'t' FROM entry_identities;
        INSERT INTO entry_state SELECT id,feed_id,iif(id=7,1,NULL),iif(id=2,NULL,1) FROM entries;
        INSERT INTO tags(id,name) VALUES(1,'Local');
        INSERT INTO entry_tags(entry_id,tag_id) SELECT id,1 FROM entries WHERE id<>6;
        INSERT INTO entry_tags VALUES(1,1,'transform:news');
        INSERT INTO feed_fields VALUES (1,'p.n','number','Points'),(1,'p.s','text','Code'),
            (1,'p.b','boolean','Flag'),(1,'p.t','timestamp','Time'),(1,'p.empty','number','Empty');
        INSERT INTO feed_fields SELECT 2,key,kind,label FROM feed_fields WHERE feed_id=1;
        INSERT INTO entry_fields SELECT id,feed_id,key,kind,
            CASE key
              WHEN 'p.n' THEN CASE WHEN id=4 THEN -1.0 WHEN id IN (2,5,6) THEN 2.5 ELSE 0.0 END
              WHEN 'p.s' THEN CASE WHEN id=4 THEN '001' WHEN id IN (2,6) THEN 'A'
                              WHEN id=5 THEN 'a%_\z' ELSE 'a%_\Z' END
              WHEN 'p.b' THEN id IN (2,5,6)
              WHEN 'p.t' THEN CASE WHEN id=4 THEN -1 WHEN id IN (2,5,6) THEN 10 ELSE 0 END
            END
        FROM entries JOIN feed_fields USING(feed_id)
        WHERE (id<=7 OR id=11) AND key<>'p.empty';
    ",
        )
    })
    .await
    .unwrap();
    (dir, db)
}

const ARRIVAL: &str = "
    INSERT INTO entry_identities(id,feed_id) VALUES(12,1);
    INSERT INTO entries(id,feed_id,title) VALUES(12,1,'new');
    INSERT INTO entry_state VALUES(12,1,NULL,1);
    INSERT INTO entry_tags(entry_id,tag_id) VALUES(12,1);
    INSERT INTO entry_fields SELECT 12,1,key,kind,value FROM entry_fields WHERE entry_id=1;
";

fn query() -> FieldQuery {
    FieldQuery {
        filter: EntryFilter {
            feed_id: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn sorted(key: &str, kind: FieldType, descending: bool) -> FieldQuery {
    FieldQuery {
        sort: Some(FieldSort {
            key: key.into(),
            kind,
            descending,
        }),
        ..query()
    }
}

fn filtered(key: &str, test: FieldTest) -> FieldQuery {
    FieldQuery {
        predicates: vec![(key.into(), test)],
        ..query()
    }
}

#[tokio::test]
async fn both_directions_seek_across_ties_and_missing_values_for_every_type() {
    let (_dir, db) = library().await;
    db.read(|db| {
        let tx = db.unchecked_transaction()?;
        for (key, kind, ascending) in [
            ("p.n", FieldType::Number, [4, 1, 3, 7, 2, 5, 6]),
            ("p.t", FieldType::Timestamp, [4, 1, 3, 7, 2, 5, 6]),
            ("p.s", FieldType::Text, [4, 2, 6, 1, 3, 7, 5]),
            ("p.b", FieldType::Boolean, [1, 3, 4, 7, 2, 5, 6]),
        ] {
            for descending in [false, true] {
                let q = sorted(key, kind, descending);
                let mut expected = ascending.to_vec();
                if descending {
                    expected.reverse();
                }
                expected.extend([10, 9, 8]);
                for limit in [1, 2, 4, 10] {
                    let mut cursor = None;
                    for chunk in expected.chunks(limit) {
                        let page = q.page(
                            &tx,
                            cursor.as_ref().map(|_| 11),
                            cursor.as_ref(),
                            limit as u16,
                        )?;
                        assert_eq!(page.ids, chunk, "{q:?}");
                        assert_eq!(page.snapshot, 11);
                        assert_eq!(page.definitions["p.empty"].label, "Empty");
                        assert_eq!(page.values, fields::values(&tx, chunk)?);
                        cursor = page.next;
                        let last = *chunk.last().unwrap();
                        if last == 8 {
                            assert!(cursor.is_none());
                        } else {
                            let boundary = cursor.as_ref().unwrap();
                            assert_eq!(boundary.id, last);
                            assert_eq!(
                                boundary.value.as_ref(),
                                page.values.get(&last).map(|v| &v[key])
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(
            sorted("p.empty", FieldType::Number, false)
                .page(&tx, None, None, 3)?
                .ids,
            [10, 9, 8]
        );
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn other_predicates_apply_on_both_sides_of_the_missing_boundary() {
    let (_dir, db) = library().await;
    db.write(|db| {
        db.execute_batch(
            "
        DELETE FROM entry_fields WHERE key='p.n' AND entry_id IN (1,2,3);
    ",
        )
    })
    .await
    .unwrap();
    let mut q = sorted("p.n", FieldType::Number, false);
    q.predicates = vec![("p.b".into(), Equal(Boolean(false))); FieldQuery::MAX_PREDICATES];
    let list = q.clone();
    db.read(move |db| {
        let tx = db.unchecked_transaction()?;
        let page = list.page(&tx, None, None, 3)?;
        assert_eq!(page.ids, [4, 7, 3]);
        assert_eq!(page.next.as_ref().unwrap().value, None);
        assert_eq!(
            list.page(&tx, Some(page.snapshot), page.next.as_ref(), 3)?
                .ids,
            [1]
        );
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(db.mark_fields_read(q, 11).await.unwrap(), 3);
}

#[tokio::test]
async fn predicates_bind_typed_operands_and_treat_patterns_literally() {
    let (_dir, db) = library().await;
    db.read(|db| {
        let tx = db.unchecked_transaction()?;
        for (key, test, expected) in [
            ("p.n", Equal(Number(0.)), vec![7, 3, 1]),
            ("p.n", NotEqual(0.), vec![6, 5, 4, 2]),
            ("p.n", Less(0.), vec![4]),
            ("p.n", AtMost(0.), vec![7, 4, 3, 1]),
            ("p.n", AtLeast(2.5), vec![6, 5, 2]),
            ("p.n", Greater(0.), vec![6, 5, 2]),
            ("p.n", Between(-1., 0.), vec![7, 4, 3, 1]),
            ("p.t", Before(0), vec![4]),
            ("p.t", After(0), vec![6, 5, 2]),
            ("p.t", During(0, 10), vec![7, 6, 5, 3, 2, 1]),
            ("p.b", Equal(Boolean(false)), vec![7, 4, 3, 1]),
            ("p.b", Equal(Boolean(true)), vec![6, 5, 2]),
            ("p.s", Equal(Text("001".into())), vec![4]),
            ("p.s", Equal(Text("A".into())), vec![6, 2]),
            ("p.s", Contains(r"%_\Z".into()), vec![7, 3, 1]),
            ("p.s", Prefix("a%_".into()), vec![7, 5, 3, 1]),
            ("p.s", Prefix("%".into()), vec![]),
            ("p.s", Contains("' OR 1=1 --".into()), vec![]),
            ("p.empty", AtLeast(0.), vec![]),
        ] {
            let q = filtered(key, test);
            let mut page = q.page(&tx, None, None, 2)?;
            let mut ids = page.ids;
            while let Some(cursor) = page.next {
                page = q.page(&tx, Some(page.snapshot), Some(&cursor), 2)?;
                ids.extend(page.ids);
                assert!(ids.len() <= expected.len());
            }
            assert_eq!(ids, expected, "{q:?}");
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cursor_uses_saved_tuple_after_deletion_and_ranking_changes() {
    let (_dir, db) = library().await;
    let q = sorted("p.n", FieldType::Number, false);
    let first = q.clone();
    let page = db
        .read(move |db| first.page(&db.unchecked_transaction()?, None, None, 2))
        .await
        .unwrap();
    assert_eq!(page.ids, [4, 1]);
    db.write(|db| {
        db.execute_batch(ARRIVAL)?;
        db.execute_batch(
            "
            DELETE FROM entries WHERE id=1;
            UPDATE entry_fields SET value=1.0 WHERE entry_id=4 AND key='p.n';
            UPDATE entry_fields SET value=-3.0 WHERE entry_id=2 AND key='p.n';",
        )
    })
    .await
    .unwrap();
    db.read(move |db| {
        let tx = db.unchecked_transaction()?;
        // 4 moved behind the cursor and repeats. 2 crossed ahead and is skipped.
        let rest = q.page(&tx, Some(page.snapshot), page.next.as_ref(), 20)?;
        assert_eq!(rest.ids, [3, 7, 4, 5, 6, 10, 9, 8]);
        assert_eq!(
            q.page(&tx, None, None, 20)?.ids,
            [2, 3, 7, 12, 4, 5, 6, 10, 9, 8]
        );
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bulk_marking_matches_all_filters_across_pages_and_stops_at_the_snapshot() {
    let (_dir, db) = library().await;
    db.write(|db| {
        db.execute_batch(
            r"
        UPDATE entry_fields SET value=0 WHERE key='p.b' AND entry_id IN (2,6);
        UPDATE entry_fields SET value='a%_\Z' WHERE key='p.s' AND entry_id IN (2,6);
    ",
        )
    })
    .await
    .unwrap();
    let mut q = sorted("p.n", FieldType::Number, true);
    q.filter.folder_id = Some(1);
    q.filter.tag_id = Some(1);
    q.filter.starred = Some(true);
    q.filter.unread = Some(true);
    q.predicates = vec![
        ("p.n".into(), AtLeast(0.0)),
        ("p.n".into(), AtMost(2.5)),
        ("p.b".into(), Equal(Boolean(false))),
        ("p.t".into(), During(0, 10)),
        ("p.s".into(), Prefix("a%".into())),
    ];
    let list = q.clone();
    let snapshot = db
        .read(move |db| {
            let tx = db.unchecked_transaction()?;
            let first = list.page(&tx, None, None, 1)?;
            assert_eq!(first.ids, [3]);
            let second = list.page(&tx, Some(first.snapshot), first.next.as_ref(), 1)?;
            assert_eq!(second.ids, [1]);
            assert!(second.next.is_none());
            Ok(first.snapshot)
        })
        .await
        .unwrap();
    db.write(|db| db.execute_batch(ARRIVAL)).await.unwrap();
    let mut other = q.clone();
    other.filter.folder_id = Some(2);
    assert_eq!(db.mark_fields_read(other, snapshot).await.unwrap(), 0);
    let mut read = q.clone();
    read.filter.unread = Some(false);
    assert_eq!(db.mark_fields_read(read, snapshot).await.unwrap(), 0);
    assert_eq!(db.mark_fields_read(q.clone(), snapshot).await.unwrap(), 2);
    assert_eq!(db.mark_fields_read(q.clone(), snapshot).await.unwrap(), 0);
    db.read(|db| {
        let ids = db
            .prepare("SELECT entry_id FROM entry_state WHERE read_at IS NOT NULL ORDER BY 1")?
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(ids, [1, 3, 7]);
        Ok(())
    })
    .await
    .unwrap();
    // A filtered write also checks values as they stand at write time.
    db.write(|db| {
        db.execute(
            "UPDATE entry_fields SET value=1 WHERE key='p.b' AND entry_id=12",
            [],
        )
    })
    .await
    .unwrap();
    assert_eq!(db.mark_fields_read(q, 12).await.unwrap(), 0);
}

#[tokio::test]
async fn invalid_or_stale_constraints_never_widen_a_write() {
    let (_dir, db) = library().await;
    let good = filtered("p.n", AtLeast(0.));
    assert!(db.mark_fields_read(good.clone(), -1).await.is_err());
    assert!(
        db.mark_fields_read(sorted("p.n", FieldType::Number, true), 11)
            .await
            .is_err()
    );
    let mut bad = vec![
        query(),
        FieldQuery {
            filter: EntryFilter::default(),
            ..good.clone()
        },
        FieldQuery {
            predicates: vec![good.predicates[0].clone(); FieldQuery::MAX_PREDICATES + 1],
            ..query()
        },
        FieldQuery {
            sort: sorted("p.b", FieldType::Number, false).sort,
            ..good.clone()
        },
        filtered("p.N", Less(1.)),
        filtered("p.n", Contains("1".into())),
        filtered("p.n", Equal(Timestamp(0))),
        filtered("p.n", AtLeast(f64::NEG_INFINITY)),
        filtered("p.n", Greater(f64::NAN)),
        filtered("p.n", Between(3., 2.)),
        filtered("p.t", During(10, 9)),
        filtered("p.t", Before(i64::MAX)),
        filtered("p.s", Prefix(" ".into())),
        filtered("p.s", Contains("a\0b".into())),
        filtered("p.s", Contains("x".repeat(1025))),
    ];
    let mut stale = good.clone();
    stale.predicates.push(("p.b".into(), Equal(Boolean(false))));
    let check = stale.clone();
    db.read(move |db| {
        assert!(
            !check
                .page(&db.unchecked_transaction()?, None, None, 1)?
                .ids
                .is_empty()
        );
        Ok(())
    })
    .await
    .unwrap();
    db.write(|db| {
        db.execute_batch(
            "
        DELETE FROM feed_fields WHERE feed_id=1 AND key='p.b';
        INSERT INTO feed_fields VALUES(1,'p.b','text','Changed');",
        )
    })
    .await
    .unwrap();
    bad.push(stale);
    for q in bad {
        let list = q.clone();
        assert!(
            matches!(
                db.read(move |db| list.page(&db.unchecked_transaction()?, None, None, 10))
                    .await,
                Err(StorageError::Sql(InvalidQuery))
            ),
            "{q:?}"
        );
        assert!(
            matches!(
                db.mark_fields_read(q.clone(), 11).await,
                Err(StorageError::Sql(InvalidQuery))
            ),
            "{q:?}"
        );
    }
    let count: i64 = db
        .read(|db| {
            db.query_row(
                "SELECT count(*) FROM entry_state WHERE read_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn mismatched_cursors_are_rejected() {
    let (_dir, db) = library().await;
    db.read(|db| {
        let tx = db.unchecked_transaction()?;
        let q = sorted("p.n", FieldType::Number, true);
        let c = q.page(&tx, None, None, 2)?.next.unwrap();
        for wrong in [
            FieldCursor {
                feed_id: 2,
                ..c.clone()
            },
            FieldCursor { id: 0, ..c.clone() },
            FieldCursor {
                id: 12,
                ..c.clone()
            },
            FieldCursor {
                sort: None,
                ..c.clone()
            },
            FieldCursor {
                sort: sorted("p.n", FieldType::Number, false).sort,
                ..c.clone()
            },
            FieldCursor {
                value: Some(Boolean(false)),
                ..c.clone()
            },
            FieldCursor {
                value: Some(Number(f64::NAN)),
                ..c.clone()
            },
        ] {
            assert!(matches!(
                q.page(&tx, Some(11), Some(&wrong), 2),
                Err(InvalidQuery)
            ));
        }
        assert!(q.page(&tx, None, Some(&c), 2).is_err());
        assert!(q.page(&tx, None, None, 0).is_err());
        assert!(q.page(&tx, None, None, 201).is_err());
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn query_plans_seek_ordered_values_and_probe_other_fields_by_entry() {
    let (_dir, db) = library().await;
    db.read(|db| {
        let tx = db.unchecked_transaction()?;
        let explain = |(sql, args): (String, Vec<Value>)| -> Result<String> {
            let steps = tx
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                .query_map(params_from_iter(args), |r| r.get::<_, String>(3))?
                .collect::<Result<Vec<_>>>()?
                .join("\n");
            eprintln!("{steps}");
            assert!(!steps.contains("TEMP B-TREE"), "{steps}");
            Ok(steps)
        };
        let mut q = sorted("p.n", FieldType::Number, true);
        q.predicates.push(("p.b".into(), Equal(Boolean(false))));
        q.filter.unread = Some(true);
        let cursor = q.page(&tx, None, None, 1)?.next.unwrap();
        let (scope, _) = q.scope(&tx, Some(&cursor))?;
        let plan = explain(scope.ordered(q.sort.as_ref().unwrap(), 11, 51)?)?;
        assert!(
            plan.contains("fields_by_value") && plan.contains("value,entry_id"),
            "{plan}"
        );
        assert!(
            plan.contains("PRIMARY KEY (entry_id=? AND key=?)"),
            "{plan}"
        );
        // Checking one feed and a page of IDs must not enumerate every
        // feed in the folder or every article with this tag.
        let mut tagged = q.clone();
        tagged.filter.folder_id = Some(1);
        tagged.filter.tag_id = Some(1);
        let (scope, _) = tagged.scope(&tx, Some(&cursor))?;
        let plan = explain(scope.ordered(tagged.sort.as_ref().unwrap(), 11, 51)?)?;
        assert!(!plan.contains("LIST SUBQUERY"), "{plan}");
        assert!(plan.contains("(value,entry_id)"), "{plan}");
        assert!(
            plan.contains("SEARCH feeds USING INTEGER PRIMARY KEY"),
            "{plan}"
        );
        assert!(
            plan.lines().any(|step| step.contains("SEARCH entry_tags")
                && step.contains("entry_id=?")
                && step.contains("tag_id=?")),
            "{plan}"
        );
        let missing = FieldCursor {
            id: 9,
            value: None,
            ..cursor
        };
        let (scope, _) = q.scope(&tx, Some(&missing))?;
        let plan = explain(scope.arrivals(Some("p.n"), 11, 51))?;
        assert!(plan.contains("unread_by_feed"), "{plan}");
        let (scope, _) = q.scope(&tx, None)?;
        let mut sql = state::MARK_READ.to_owned();
        let mut args = vec![11.into()];
        scope.narrow(&mut sql, &mut args, None);
        let plan = explain((sql, args))?;
        assert!(
            plan.contains("unread_by_feed") && plan.contains("PRIMARY KEY (entry_id=? AND key=?)"),
            "{plan}"
        );
        q.predicates.push(("p.n".into(), Between(0., 10.)));
        let (scope, _) = q.scope(&tx, None)?;
        let plan = explain(scope.ordered(q.sort.as_ref().unwrap(), 11, 51)?)?;
        assert!(
            plan.contains("fields_by_value") && plan.contains("value>? AND value<?"),
            "{plan}"
        );
        // A range scan alone can revisit the whole prefix on every page.
        // Check the seek on the next page, including ties at both endpoints.
        for descending in [false, true] {
            for (key, kind, test) in [
                ("p.n", FieldType::Number, Between(0., 2.5)),
                ("p.t", FieldType::Timestamp, During(0, 10)),
                ("p.n", FieldType::Number, Equal(Number(0.))),
                ("p.t", FieldType::Timestamp, Equal(Timestamp(0))),
                ("p.b", FieldType::Boolean, Equal(Boolean(false))),
                ("p.s", FieldType::Text, Equal(Text("A".into()))),
            ] {
                let mut q = sorted(key, kind, descending);
                q.predicates.push((key.into(), test));
                let sort = q.sort.as_ref().unwrap();
                let (scope, _) = q.scope(&tx, None)?;
                let first = explain(scope.ordered(sort, 11, 51)?)?;
                if matches!(q.predicates[0].1, Equal(_)) {
                    assert!(first.contains("value=?"), "{first}");
                }
                let cursor = q.page(&tx, None, None, 1)?.next.unwrap();
                let (scope, _) = q.scope(&tx, Some(&cursor))?;
                let plan = explain(scope.ordered(sort, 11, 51)?)?;
                let stop = if descending { "value>?" } else { "value<?" };
                assert!(
                    plan.contains("fields_by_value")
                        && plan.contains("(value,entry_id)")
                        && plan.contains(stop),
                    "{q:?}\n{plan}"
                );
                let rest = q.page(&tx, Some(11), Some(&cursor), 51)?;
                let all = q.page(&tx, None, None, 51)?;
                assert_eq!(rest.ids, all.ids[1..]);
            }
        }
        Ok(())
    })
    .await
    .unwrap();
}
