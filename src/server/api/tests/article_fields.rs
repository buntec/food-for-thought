use super::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

async fn library() -> (tempfile::TempDir, Storage, Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = Storage::open(dir.path()).await.unwrap();
    // No plugin runtime. The reader only has the last stored catalog and values.
    db.write(|db| db.execute_batch("
        INSERT INTO folders(id,name) VALUES(1,'News');
        INSERT INTO feeds(id,url,source,config,folder_id) VALUES
            (1,'https://one/','feed','null',1),(2,'https://two/','feed','null',1),
            (3,'https://three/','feed','null',NULL);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<8)
        INSERT INTO entry_identities(id,feed_id) SELECT i,iif(i=8,2,1) FROM n;
        INSERT INTO entries(id,feed_id,title) SELECT id,feed_id,'article '||id FROM entry_identities;
        INSERT INTO entry_state SELECT id,feed_id,NULL,iif(id=4,NULL,1) FROM entries;
        INSERT INTO tags(id,name) VALUES(1,'Local');
        INSERT INTO entry_tags(entry_id,tag_id) SELECT id,1 FROM entries WHERE id<>5;
        INSERT INTO feed_fields VALUES (1,'p.points','number','Points'),(1,'p.time','timestamp','Time'),
            (1,'p.flag','boolean','Flag'),(1,'p.code','text','Code'),(1,'p.empty','number','Empty');
        INSERT INTO feed_fields SELECT 2,key,kind,label FROM feed_fields WHERE feed_id=1;
        INSERT INTO entry_fields SELECT id,feed_id,key,kind,
            CASE key
                WHEN 'p.points' THEN CASE id WHEN 1 THEN 0.0 WHEN 2 THEN 2.0000000000000004 ELSE 2.0 END
                WHEN 'p.time' THEN id-2
                WHEN 'p.flag' THEN id<>1
                WHEN 'p.code' THEN iif(id=1,'001','A+%_&文')
            END
            FROM entries JOIN feed_fields USING(feed_id) WHERE id NOT IN (6,7) AND key<>'p.empty';
    ")).await.unwrap();
    let app = app(&db);
    (dir, db, app)
}

fn encoded(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

fn sort(key: &str, kind: &str, descending: bool) -> String {
    encoded(&json!({"key":key,"type":kind,"descending":descending}).to_string())
}

fn ids(page: &Value) -> Vec<i64> {
    page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn catalog_and_typed_values_include_zero_false_and_numeric_looking_text() {
    let (_dir, _db, app) = library().await;
    let empty = read(&app, "entries?feed_id=1&unread=false").await;
    assert!(ids(&empty).is_empty());
    assert_eq!(
        empty["field_definitions"]["p.empty"],
        json!({"label":"Empty","type":"number"})
    );
    assert_eq!(empty["field_definitions"]["p.time"]["type"], "timestamp");
    assert_eq!(
        read(&app, "entries?feed_id=3").await["field_definitions"],
        json!({})
    );
    let page = read(&app, "entries").await;
    assert!(page.get("field_definitions").is_none());
    assert!(page["entries"][1].get("fields").is_none());
    let entry = &page["entries"][7];
    assert_eq!(
        entry["fields"],
        json!({"p.points":0.0,"p.flag":false,"p.time":-1,"p.code":"001"})
    );
    assert_eq!(&read(&app, "entries/1").await["entry"], entry);
    assert!(
        read(&app, "entries/7").await["entry"]
            .get("fields")
            .is_none()
    );
    let lookup = request(
        &app,
        "POST",
        "entries/lookup",
        json!({"ids":[1,7,8,999]}),
        200,
    )
    .await;
    assert_eq!(
        lookup,
        json!([page["entries"][0], page["entries"][1], entry])
    );
    let search = read(&app, "entries?q=article&feed_id=1&limit=1").await;
    assert!(search["next_score"].is_number());
    assert_eq!(search["field_definitions"], empty["field_definitions"]);
    let result = read(&app, "entries?q=article&feed_id=1&snapshot=1").await;
    assert_eq!(result["entries"][0]["fields"], entry["fields"]);
    assert_eq!(result["entries"][0]["excerpt"][1], "article");
}

#[tokio::test]
async fn cursors_round_trip_all_types_ties_and_missing_boundaries() {
    let (_dir, _db, app) = library().await;
    for (key, kind, ascending) in [
        ("p.points", "number", [1, 3, 4, 5, 2]),
        ("p.flag", "boolean", [1, 2, 3, 4, 5]),
        ("p.time", "timestamp", [1, 2, 3, 4, 5]),
        ("p.code", "text", [1, 2, 3, 4, 5]),
    ] {
        for desc in [false, true] {
            let query = format!("entries?feed_id=1&limit=1&sort={}", sort(key, kind, desc));
            let mut expected = ascending.to_vec();
            if desc {
                expected.reverse();
            }
            expected.extend([7, 6]);
            let mut path = query.clone();
            for id in expected {
                let page = read(&app, &path).await;
                assert_eq!(ids(&page), [id], "{path}");
                assert_eq!(page["snapshot"], 8);
                assert!(page["next_before"].is_null());
                assert_eq!(page["field_definitions"][key]["type"], kind);
                if id == 6 {
                    assert!(page.get("next_cursor").is_none());
                } else {
                    let cursor = encoded(page["next_cursor"].as_str().unwrap());
                    path = format!("{query}&snapshot=8&cursor={cursor}");
                }
            }
        }
    }
}

#[tokio::test]
async fn edits_change_rank_but_arrival_discovery_and_marking_use_the_cutoff() {
    let (_dir, db, app) = library().await;
    let predicates = json!([
        {"key":"p.points","test":{"at_least":1.5}},
        {"key":"p.time","test":{"during":[-1,10]}},
        {"key":"p.flag","test":{"boolean_eq":true}},
        {"key":"p.code","test":{"contains":"+%_&"}}
    ]);
    let base = format!(
        "entries?feed_id=1&starred=true&unread=true&tag_id=1&folder_id=1&limit=1&predicates={}",
        encoded(&predicates.to_string())
    );
    let ranked = format!("{base}&sort={}", sort("p.points", "number", true));
    let page = read(&app, &ranked).await;
    assert_eq!(ids(&page), [2]);
    let cursor = encoded(page["next_cursor"].as_str().unwrap());
    let arrivals = read(&app, &base).await;
    assert_eq!(ids(&arrivals), [3]);
    let next = encoded(arrivals["next_cursor"].as_str().unwrap());
    assert_eq!(
        ids(&read(&app, &format!("{base}&snapshot=8&cursor={next}")).await),
        [2]
    );

    db.write(|db| {
        db.execute_batch(
            "
        UPDATE entry_fields SET value=0.0 WHERE entry_id=2 AND key='p.points';
        INSERT INTO entry_fields SELECT 6,1,key,kind,iif(key='p.points',4.0,value)
            FROM entry_fields WHERE entry_id=3;
    ",
        )
    })
    .await
    .unwrap();
    let fresh = read(&app, &ranked).await;
    assert_eq!(ids(&fresh), [6]);
    assert_eq!(fresh["snapshot"], page["snapshot"]);
    let lookup = request(&app, "POST", "entries/lookup", json!({"ids":[2,6]}), 200).await;
    assert_eq!(lookup[0], fresh["entries"][0]);
    assert_eq!(lookup[1]["fields"]["p.points"], 0.0);
    // A new match ranks below the old boundary. A still newer article lacks values.
    db.write(|db| {
        db.execute_batch(
            "
        INSERT INTO entry_identities(id,feed_id) VALUES (9,1),(10,1);
        INSERT INTO entries(id,feed_id,title) VALUES (9,1,'new'),(10,1,'missing');
        INSERT INTO entry_state VALUES (9,1,NULL,1),(10,1,NULL,1);
        INSERT INTO entry_tags(entry_id,tag_id) VALUES (9,1),(10,1);
        INSERT INTO entry_fields SELECT 9,1,key,kind,iif(key='p.points',1.5,value)
            FROM entry_fields WHERE entry_id=3;
    ",
        )
    })
    .await
    .unwrap();
    assert_eq!(ids(&read(&app, &ranked).await), [6]);
    assert_eq!(ids(&read(&app, &base).await), [9]);
    let continued = read(&app, &format!("{ranked}&snapshot=8&cursor={cursor}")).await;
    assert_eq!(ids(&continued), [3]);
    assert!(continued.get("next_cursor").is_none());
    let scope = json!({"snapshot":page["snapshot"],"feed_id":1,"folder_id":1,"tag_id":1,"starred":true,"predicates":predicates});
    let mut wrong = scope.clone();
    wrong["folder_id"] = json!(99);
    assert_eq!(
        request(&app, "POST", "entries/mark-read", wrong, 200).await["updated"],
        0
    );
    assert_eq!(
        request(&app, "POST", "entries/mark-read", scope, 200).await["updated"],
        2
    );
    assert_eq!(ids(&read(&app, "entries?unread=false").await), [6, 3]);
}

#[tokio::test]
async fn invalid_sorts_mixed_modes_and_mismatched_cursors_are_bad_requests() {
    let (_dir, _db, app) = library().await;
    let order = sort("p.points", "number", true);
    let query = format!("entries?feed_id=1&limit=1&sort={order}");
    let page = read(&app, &query).await;
    let cursor = encoded(page["next_cursor"].as_str().unwrap());
    let continuation = format!("snapshot=8&cursor={cursor}");
    let reversed = sort("p.points", "number", false);
    for path in [
        format!("entries?sort={order}"),
        format!("{query}&q=article"),
        format!("{query}&before=3"),
        format!("{query}&score=1"),
        format!("{query}&date=false"),
        format!("{query}&after=8"),
        format!("{query}&sort={order}"),
        format!("{query}&cursor={cursor}"),
        format!("{query}&snapshot=8&cursor="),
        format!("{query}&snapshot=8&cursor=oops"),
        format!("{query}&snapshot=8&cursor={cursor}x"),
        format!("{query}&snapshot=9&cursor={cursor}"),
        format!("{query}&tag_id=1&{continuation}"),
        format!("entries?feed_id=1&{continuation}"),
        format!("entries?feed_id=2&sort={order}&{continuation}"),
        format!("entries?feed_id=1&sort={reversed}&{continuation}"),
        format!(
            "entries?feed_id=1&sort={}",
            sort("p.unknown", "number", true)
        ),
        format!(
            "entries?feed_id=1&sort={}",
            sort("p.points", "timestamp", true)
        ),
        format!(
            "entries?feed_id=1&sort={}",
            encoded(r#"{"key":"p.points","type":"number"}"#)
        ),
        format!(
            "entries?feed_id=1&sort={}",
            encoded(r#"["p.points","number",false]"#)
        ),
        format!(
            "entries?feed_id=1&sort={}",
            encoded(r#"{"key":"p.points","type":{"number":null},"descending":false}"#)
        ),
        "entries?feed_id=1&sort=null".into(),
        "entries?feed_id=1&predicates=%7B".into(),
    ] {
        let err = request(&app, "GET", &path, Value::Null, 400).await;
        assert_eq!(err["code"], "invalid_request");
    }
}

#[tokio::test]
async fn invalid_or_stale_predicates_never_broaden_a_write() {
    let (_dir, db, app) = library().await;
    let valid = json!({"key":"p.points","test":{"at_least":2}});
    for predicates in [
        json!(null),
        json!([]),
        json!([null]),
        json!([["p.points",{"at_least":0}]]),
        json!([valid,{"key":"p.points","test":null}]),
        json!([{"key":"p.points","test":{"at_least":"1"}}]),
        json!([{"key":"p.points","test":{"at_least":1,"less":4}}]),
        json!([{"key":"p.points","test":{"bogus":0}}]),
        json!([{"key":"p.time","test":{"after":0.5}}]),
        json!([{"key":"p.points","test":{"between":[4,1]}}]),
        json!([{"key":"p.time","test":{"before":253402300800_i64}}]),
        json!([{"key":"p.code","test":{"prefix":" "}}]),
        json!([{"key":"p.flag","test":{"number_eq":1}}]),
        json!([valid,{"key":"p.unknown","test":{"less":1}}]),
        json!(vec![&valid; 17]),
    ] {
        let path = format!(
            "entries?feed_id=1&predicates={}",
            encoded(&predicates.to_string())
        );
        assert_eq!(
            request(&app, "GET", &path, Value::Null, 400).await["code"],
            "invalid_request"
        );
        let scope = json!({"snapshot":8,"feed_id":1,"predicates":predicates});
        assert_eq!(
            request(&app, "POST", "entries/mark-read", scope, 400).await["code"],
            "invalid_request"
        );
    }
    for (body, status) in [
        (json!({"snapshot":8,"predicates":[valid]}), 400),
        (
            json!({"snapshot":8,"feed_id":null,"predicates":[valid]}),
            422,
        ),
        (json!({"snapshot":8,"feed_id":1,"predicate":[valid]}), 422),
        (
            json!({"snapshot":8,"feed_id":1,"predicates":[valid],"tag_id":null}),
            422,
        ),
        (json!({"snapshot":8,"feed_id":1,"sort":{}}), 422),
    ] {
        request(&app, "POST", "entries/mark-read", body, status).await;
    }
    let predicates = json!([{"key":"p.points","test":{"number_eq":2}}]);
    let path = format!(
        "entries?feed_id=1&predicates={}",
        encoded(&predicates.to_string())
    );
    assert_eq!(ids(&read(&app, &path).await), [5, 4, 3]);
    db.write(|db| {
        db.execute_batch(
            "
        DELETE FROM feed_fields WHERE feed_id=1 AND key='p.points';
        INSERT INTO feed_fields VALUES (1,'p.points','timestamp','Time');
        INSERT INTO entry_fields SELECT id,1,'p.points','timestamp',2 FROM entries WHERE feed_id=1;
    ",
        )
    })
    .await
    .unwrap();
    request(&app, "GET", &path, Value::Null, 400).await;
    let stale = json!({"snapshot":8,"feed_id":1,"predicates":predicates});
    request(&app, "POST", "entries/mark-read", stale, 400).await;
    assert!(ids(&read(&app, "entries?unread=false").await).is_empty());
}

#[tokio::test]
async fn cursor_keeps_the_original_snapshot_and_predicates_after_deletions() {
    let (_dir, db, app) = library().await;
    let base = format!(
        "entries?feed_id=1&limit=1&sort={}",
        sort("p.points", "number", true)
    );
    let query = format!(
        "{base}&predicates={}",
        encoded(r#"[{"key":"p.flag","test":{"boolean_eq":true}}]"#)
    );
    let first = read(&app, &query).await;
    assert_eq!(ids(&first), [2]);
    let cursor = encoded(first["next_cursor"].as_str().unwrap());
    let continuation = format!("snapshot=8&cursor={cursor}");
    request(
        &app,
        "GET",
        &format!("{base}&{continuation}"),
        Value::Null,
        400,
    )
    .await;
    // Delete both the boundary and the library's newest entry.
    db.write(|db| db.execute_batch("DELETE FROM entries WHERE id IN (2,8)"))
        .await
        .unwrap();
    let second = read(&app, &format!("{query}&{continuation}")).await;
    assert_eq!(ids(&second), [5]);
    assert_eq!(second["snapshot"], 8);
    let cursor = encoded(second["next_cursor"].as_str().unwrap());
    let last = read(&app, &format!("{query}&snapshot=8&cursor={cursor}")).await;
    assert_eq!(ids(&last), [4]);
}

#[tokio::test]
async fn invalid_utf8_cannot_turn_into_a_literal_text_match() {
    let (_dir, db, app) = library().await;
    db.write(|db| {
        db.execute(
            "UPDATE entry_fields SET value=char(65533) WHERE entry_id=1 AND key='p.code'",
            [],
        )
    })
    .await
    .unwrap();
    let predicates = json!([{"key":"p.code","test":{"text_eq":"\u{fffd}"}}]);
    let path = format!(
        "entries?feed_id=1&predicates={}",
        encoded(&predicates.to_string())
    );
    assert_eq!(ids(&read(&app, &path).await), [1]);
    let invalid = path.replace("%EF%BF%BD", "%FF");
    let err = request(&app, "GET", &invalid, Value::Null, 400).await;
    assert_eq!(err["code"], "invalid_request");
}
