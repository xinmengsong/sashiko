// Copyright 2026 The Sashiko Authors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     https://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Expected API injection grouping behavior.
//!
//! Each case asserts the desired grouping, so a split or a cross-submission
//! merge fails the test. Run them with:
//! cargo test --bin sashiko tests::api_injection
//! The parent module also covers bare singletons and same-author, same-subject
//! 0/1 submissions in both arrival orders.
//! This module also checks late covers, redelivery, and interleaved multipart
//! submissions, drives the /api/submit handler end to end, and checks how
//! threaded and unthreaded mailing-list cover/patch pairs group.

use super::{
    Database, Event, MessageSource, ParsedArticle, ProcessStatus, RawMboxSubmission, Settings,
    ingest_api_messages, ingest_api_messages_at, ingest_api_submission, process_parsed_article,
    test_db,
};
use sashiko::ReviewStatus;

const SUBMISSION_A: &str = "sashiko-inject-regression-a@sashiko.local";
const SUBMISSION_B: &str = "sashiko-inject-regression-b@sashiko.local";
const COVER_A: &str = "cover-a@example.com";
const COVER_B: &str = "cover-b@example.com";
const PATCH_A: &str = "patch-a@example.com";
const PATCH_B: &str = "patch-b@example.com";
const BOT: &str = "Kernel Build Bot <ci@example.com>";
const AUTHOR: &str = "Ryosuke Iwahashi <author@example.com>";
const OTHER_AUTHOR: &str = "Other Author <other@example.com>";
const COVER_TITLE: &str = "Series overview";
const COVER_BODY: &str = "CI cover letter\nbase-commit: 1111111111111111111111111111111111111111\n";
const DIFF: &str = "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-old\n+new\n";

#[derive(Clone, Copy)]
enum ArrivalOrder {
    CoverFirst,
    PatchFirst,
}

impl ArrivalOrder {
    fn messages(self, messages: &[Vec<u8>; 2]) -> [&[u8]; 2] {
        let [cover, patch] = messages;
        match self {
            Self::CoverFirst => [cover, patch],
            Self::PatchFirst => [patch, cover],
        }
    }
}

fn message(id: &str, author: &str, subject: &str, parent: Option<&str>, body: &str) -> Vec<u8> {
    let reply = parent
        .map(|id| format!("In-Reply-To: <{id}>\r\n"))
        .unwrap_or_default();
    format!("Message-ID: <{id}>\r\nFrom: {author}\r\nSubject: {subject}\r\n{reply}\r\n{body}")
        .into_bytes()
}

fn singleton(cover: &str, patch: &str, patch_author: &str, patch_title: &str) -> [Vec<u8>; 2] {
    [
        message(
            cover,
            BOT,
            &format!("[PATCH 0/1] {COVER_TITLE}"),
            None,
            COVER_BODY,
        ),
        message(
            patch,
            patch_author,
            &format!("[PATCH 1/1] {patch_title}"),
            Some(cover),
            DIFF,
        ),
    ]
}

async fn assert_submission(
    db: &Database,
    submission: &str,
    patches: &[&str],
    identity: &str,
) -> i64 {
    assert_submission_status(db, submission, patches, identity, ReviewStatus::Pending).await
}

async fn assert_submission_status(
    db: &Database,
    submission: &str,
    patches: &[&str],
    identity: &str,
    status: ReviewStatus,
) -> i64 {
    let id = db
        .find_patchset_id_by_msgid(submission)
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("submission ID must resolve: {submission}"));
    for msgid in std::iter::once(submission)
        .chain(patches.iter().copied())
        .chain(std::iter::once(identity))
    {
        let details = db
            .get_patchset_details_by_msgid(msgid, None, None)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("details must resolve: {msgid}"));
        let summary = db
            .get_patchset_summary_by_msgid(msgid, None, None)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("summary must resolve: {msgid}"));
        assert_eq!(details["id"], id, "details for {msgid}");
        assert_eq!(summary["id"], id, "summary for {msgid}");
        assert_eq!(details["message_id"], identity);
        assert_eq!(details["status"], status.as_str());
        assert_eq!(summary["status"], status.as_str());
        assert_eq!(details["total_parts"], patches.len());
        assert_eq!(details["received_parts"], patches.len());
        let actual: Vec<_> = details["patches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|patch| patch["message_id"].as_str().unwrap())
            .collect();
        assert_eq!(actual, patches, "patch membership for {msgid}");
    }
    id
}

async fn assert_singleton_groups(author: &str, title: &str, order: ArrivalOrder) {
    let messages = singleton(COVER_A, PATCH_A, author, title);
    let db = ingest_api_submission(
        MessageSource::ApiInject,
        SUBMISSION_A,
        &order.messages(&messages),
    )
    .await;
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    let id = assert_submission(&db, SUBMISSION_A, &[PATCH_A], COVER_A).await;
    assert_eq!(
        db.find_patchset_id_by_msgid(COVER_A).await.unwrap(),
        Some(id)
    );
    assert_eq!(
        db.get_message_body(COVER_A).await.unwrap().unwrap(),
        COVER_BODY
    );
}

#[tokio::test]
async fn same_author_different_subjects_cover_first() {
    assert_singleton_groups(BOT, "Independent patch title", ArrivalOrder::CoverFirst).await;
}

#[tokio::test]
async fn same_author_different_subjects_patch_first() {
    assert_singleton_groups(BOT, "Independent patch title", ArrivalOrder::PatchFirst).await;
}

#[tokio::test]
async fn different_authors_same_subject_cover_first() {
    assert_singleton_groups(AUTHOR, COVER_TITLE, ArrivalOrder::CoverFirst).await;
}

#[tokio::test]
async fn different_authors_same_subject_patch_first() {
    assert_singleton_groups(AUTHOR, COVER_TITLE, ArrivalOrder::PatchFirst).await;
}

#[tokio::test]
async fn different_authors_different_subjects_cover_first() {
    assert_singleton_groups(AUTHOR, "Independent patch title", ArrivalOrder::CoverFirst).await;
}

#[tokio::test]
async fn different_authors_different_subjects_patch_first() {
    assert_singleton_groups(AUTHOR, "Independent patch title", ArrivalOrder::PatchFirst).await;
}

fn multipart(cover: &str, first: &str, second: &str, authors: [&str; 3]) -> [Vec<u8>; 3] {
    [
        message(
            cover,
            authors[0],
            "[PATCH 0/2] Series overview",
            None,
            COVER_BODY,
        ),
        message(
            first,
            authors[1],
            "[PATCH 1/2] First fix",
            Some(cover),
            DIFF,
        ),
        message(
            second,
            authors[2],
            "[PATCH 2/2] Second fix",
            Some(cover),
            &DIFF.replace("+new", "+second"),
        ),
    ]
}

/// Whether a multipart submission includes its 0/N cover letter.
#[derive(Clone, Copy)]
enum Cover {
    Included,
    Omitted,
}

/// The order in which a multipart submission's messages arrive.
#[derive(Clone, Copy)]
enum MessageOrder {
    Forward,
    Reversed,
}

async fn assert_multipart_groups(cover_letter: Cover, order: MessageOrder) {
    let [cover, p1, p2] = multipart(COVER_A, PATCH_A, PATCH_B, [BOT, AUTHOR, OTHER_AUTHOR]);
    let mut messages = vec![p1.as_slice(), p2.as_slice()];
    if let Cover::Included = cover_letter {
        messages.insert(0, cover.as_slice());
    }
    if let MessageOrder::Reversed = order {
        messages.reverse();
    }
    let db = ingest_api_submission(MessageSource::ApiInject, SUBMISSION_A, &messages).await;
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    assert_submission(&db, SUBMISSION_A, &[PATCH_A, PATCH_B], SUBMISSION_A).await;
}

#[tokio::test]
async fn multipart_different_authors_with_cover_forward() {
    assert_multipart_groups(Cover::Included, MessageOrder::Forward).await;
}

#[tokio::test]
async fn multipart_different_authors_with_cover_reverse() {
    assert_multipart_groups(Cover::Included, MessageOrder::Reversed).await;
}

#[tokio::test]
async fn multipart_different_authors_without_cover_forward() {
    assert_multipart_groups(Cover::Omitted, MessageOrder::Forward).await;
}

#[tokio::test]
async fn multipart_different_authors_without_cover_reverse() {
    assert_multipart_groups(Cover::Omitted, MessageOrder::Reversed).await;
}

async fn assert_isolated_singletons(db: &Database) {
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
    let a = assert_submission(db, SUBMISSION_A, &[PATCH_A], COVER_A).await;
    let b = assert_submission(db, SUBMISSION_B, &[PATCH_B], COVER_B).await;
    assert_ne!(a, b, "unrelated submissions must have separate patchsets");
    assert_eq!(
        db.find_patchset_id_by_msgid(COVER_A).await.unwrap(),
        Some(a)
    );
    assert_eq!(
        db.find_patchset_id_by_msgid(COVER_B).await.unwrap(),
        Some(b)
    );
}

#[tokio::test]
async fn sequential_submissions_with_same_author_and_subject_stay_separate() {
    let a = singleton(COVER_A, PATCH_A, BOT, COVER_TITLE);
    let b = singleton(COVER_B, PATCH_B, BOT, COVER_TITLE);
    let db = ingest_api_submission(
        MessageSource::ApiInject,
        SUBMISSION_A,
        &ArrivalOrder::CoverFirst.messages(&a),
    )
    .await;
    ingest_api_messages(
        &db,
        MessageSource::ApiInject,
        SUBMISSION_B,
        &ArrivalOrder::CoverFirst.messages(&b),
    )
    .await;
    assert_isolated_singletons(&db).await;
}

#[tokio::test]
async fn interleaved_submissions_with_same_author_and_subject_keep_both_covers() {
    let a = singleton(COVER_A, PATCH_A, BOT, COVER_TITLE);
    let b = singleton(COVER_B, PATCH_B, BOT, COVER_TITLE);
    let db = ingest_api_submission(MessageSource::ApiInject, SUBMISSION_A, &[&a[0]]).await;
    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_B, &[&b[0]]).await;
    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_A, &[&a[1]]).await;
    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_B, &[&b[1]]).await;
    assert_isolated_singletons(&db).await;
}

/// Checks that submission A's cover is still waiting for its patch and that
/// submission B's patch formed its own patchset.
async fn assert_cover_left_waiting(db: &Database) {
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
    let a_id = db
        .find_patchset_id_by_msgid(SUBMISSION_A)
        .await
        .unwrap()
        .unwrap();
    let a = db
        .get_patchset_details(a_id, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a["status"], ReviewStatus::Incomplete.as_str());
    assert_eq!(a["received_parts"], 0);
    assert!(a["patches"].as_array().unwrap().is_empty());
    let b_id = assert_submission(db, SUBMISSION_B, &[PATCH_B], PATCH_B).await;
    assert_ne!(a_id, b_id);
}

/// A same-author patch replying to a different cover must not be pulled into
/// submission A by author and time.
#[tokio::test]
async fn unrelated_patch_does_not_complete_another_submissions_cover() {
    let a = singleton(COVER_A, PATCH_A, BOT, COVER_TITLE);
    let b = singleton(COVER_B, PATCH_B, BOT, "Unrelated patch");
    let db = ingest_api_submission(MessageSource::ApiInject, SUBMISSION_A, &[&a[0]]).await;
    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_B, &[&b[1]]).await;
    assert_cover_left_waiting(&db).await;
}

async fn finish_review(db: &Database, patchset: i64) -> serde_json::Value {
    let details = db
        .get_patchset_details(patchset, None, None)
        .await
        .unwrap()
        .unwrap();
    let patch = details["patches"][0]["id"].as_i64().unwrap();
    let review = db
        .create_review(patchset, Some(patch), "test", "test", None, None)
        .await
        .unwrap();
    db.complete_review(
        review,
        ReviewStatus::Reviewed.as_str(),
        "No findings",
        Some("Review complete"),
        None,
        Some("No findings"),
        None,
    )
    .await
    .unwrap();
    db.update_patch_status(patch, ReviewStatus::Reviewed.as_str())
        .await
        .unwrap();
    db.update_patchset_status(patchset, ReviewStatus::Reviewed.as_str())
        .await
        .unwrap();
    db.get_review_details(review).await.unwrap().unwrap()
}

async fn assert_late_cover_preserves_review(author: &str) {
    let messages = singleton(COVER_A, PATCH_A, author, "Independent patch title");
    let db = ingest_api_submission(MessageSource::ApiInject, SUBMISSION_A, &[&messages[1]]).await;
    let id = assert_submission(&db, SUBMISSION_A, &[PATCH_A], PATCH_A).await;
    let review_before = finish_review(&db, id).await;

    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_A, &[&messages[0]]).await;

    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    let resolved = assert_submission_status(
        &db,
        SUBMISSION_A,
        &[PATCH_A],
        COVER_A,
        ReviewStatus::Reviewed,
    )
    .await;
    assert_eq!(resolved, id, "late cover must keep the reviewed patchset");
    assert_eq!(review_before["patchset_ref"], PATCH_A);
    let mut expected_review = review_before;
    expected_review["patchset_ref"] = serde_json::json!(COVER_A);
    assert_eq!(
        db.get_latest_review_for_patchset(id)
            .await
            .unwrap()
            .unwrap(),
        expected_review
    );
    assert!(db.get_pending_patchsets(10).await.unwrap().is_empty());
    assert_eq!(
        db.get_message_body(COVER_A).await.unwrap().unwrap(),
        COVER_BODY
    );
}

#[tokio::test]
async fn same_author_cover_after_review_keeps_completed_review() {
    assert_late_cover_preserves_review(BOT).await;
}

#[tokio::test]
async fn different_author_cover_after_review_keeps_completed_review() {
    assert_late_cover_preserves_review(AUTHOR).await;
}

async fn assert_multipart_isolation(cover_letter: Cover, authors: [&str; 3]) {
    let a_second = "second-a@example.com";
    let b_second = "second-b@example.com";
    let a = multipart(COVER_A, PATCH_A, a_second, authors);
    let b = multipart(COVER_B, PATCH_B, b_second, authors);
    let db = test_db().await;
    if let Cover::Included = cover_letter {
        ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_A, &[&a[0]]).await;
        ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_B, &[&b[0]]).await;
    }
    // Different indexes arrive across submissions before either series is full.
    for (submission, raw) in [
        (SUBMISSION_A, &a[1]),
        (SUBMISSION_B, &b[2]),
        (SUBMISSION_A, &a[2]),
        (SUBMISSION_B, &b[1]),
    ] {
        ingest_api_messages(&db, MessageSource::ApiInject, submission, &[raw]).await;
    }
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
    let a_id = assert_submission(&db, SUBMISSION_A, &[PATCH_A, a_second], SUBMISSION_A).await;
    let b_id = assert_submission(&db, SUBMISSION_B, &[PATCH_B, b_second], SUBMISSION_B).await;
    assert_ne!(a_id, b_id);
}

#[tokio::test]
async fn interleaved_multipart_same_author_with_covers_stay_separate() {
    assert_multipart_isolation(Cover::Included, [BOT; 3]).await;
}

#[tokio::test]
async fn interleaved_multipart_same_author_without_covers_stay_separate() {
    assert_multipart_isolation(Cover::Omitted, [BOT; 3]).await;
}

#[tokio::test]
async fn interleaved_multipart_different_authors_with_covers_stay_separate() {
    assert_multipart_isolation(Cover::Included, [BOT, AUTHOR, OTHER_AUTHOR]).await;
}

#[tokio::test]
async fn interleaved_multipart_different_authors_without_covers_stay_separate() {
    assert_multipart_isolation(Cover::Omitted, [BOT, AUTHOR, OTHER_AUTHOR]).await;
}

#[tokio::test]
async fn singleton_redelivery_keeps_the_same_patchset() {
    let messages = singleton(COVER_A, PATCH_A, BOT, "Independent patch title");
    let db = ingest_api_submission(
        MessageSource::ApiInject,
        SUBMISSION_A,
        &ArrivalOrder::CoverFirst.messages(&messages),
    )
    .await;
    let id = assert_submission(&db, SUBMISSION_A, &[PATCH_A], COVER_A).await;
    ingest_api_messages(
        &db,
        MessageSource::ApiInject,
        SUBMISSION_A,
        &ArrivalOrder::PatchFirst.messages(&messages),
    )
    .await;
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    assert_eq!(
        assert_submission(&db, SUBMISSION_A, &[PATCH_A], COVER_A).await,
        id
    );
}

/// Seconds between the cover and the patch of one submission, kept inside the
/// 24 hour window the singleton fallback uses.
const ARRIVAL_GAPS: [i64; 3] = [0, 3600, 82_800];

async fn assert_singleton_groups_with_gap(author: &str, order: ArrivalOrder, gap: i64) {
    let messages = singleton(COVER_A, PATCH_A, author, "Independent patch title");
    let db = test_db().await;
    for (position, raw) in order.messages(&messages).into_iter().enumerate() {
        let received = 2000 + gap * position as i64;
        ingest_api_messages_at(
            &db,
            MessageSource::ApiInject,
            SUBMISSION_A,
            &[raw],
            received,
        )
        .await;
    }
    assert_eq!(
        db.count_patchsets(None, None).await.unwrap(),
        1,
        "gap {gap}"
    );
    assert_submission(&db, SUBMISSION_A, &[PATCH_A], COVER_A).await;
}

#[tokio::test]
async fn different_authors_group_regardless_of_arrival_gap() {
    for gap in ARRIVAL_GAPS {
        for order in [ArrivalOrder::CoverFirst, ArrivalOrder::PatchFirst] {
            assert_singleton_groups_with_gap(AUTHOR, order, gap).await;
        }
    }
}

#[tokio::test]
async fn same_author_groups_regardless_of_arrival_gap() {
    for gap in ARRIVAL_GAPS {
        for order in [ArrivalOrder::CoverFirst, ArrivalOrder::PatchFirst] {
            assert_singleton_groups_with_gap(BOT, order, gap).await;
        }
    }
}

/// A different-author patch with no parent link must not be pulled into
/// submission A even though it is the 1/1 its 0/1 cover is waiting for.
#[tokio::test]
async fn different_author_patch_without_parent_link_stays_separate() {
    let cover = singleton(COVER_A, PATCH_A, BOT, COVER_TITLE);
    let orphan = message(PATCH_B, AUTHOR, "[PATCH 1/1] Unrelated patch", None, DIFF);
    let db = ingest_api_submission(MessageSource::ApiInject, SUBMISSION_A, &[&cover[0]]).await;
    ingest_api_messages(&db, MessageSource::ApiInject, SUBMISSION_B, &[&orphan]).await;
    assert_cover_left_waiting(&db).await;
}

fn mbox(messages: &[Vec<u8>]) -> String {
    messages
        .iter()
        .map(|raw| {
            let text = String::from_utf8(raw.clone())
                .unwrap()
                .replace("\r\n", "\n");
            format!("From sashiko@example.com Mon Jan  1 00:00:00 2024\n{text}\n")
        })
        .collect()
}

/// Submits through the real /api/submit handler, then feeds the queued event
/// through the same mbox parsing the daemon uses.
async fn submit_over_http(db: &Database, raw: String) -> String {
    let mut settings = Settings::new().unwrap();
    settings.server.testing_mode = true;
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(10);
    let (fetch_tx, _fetch_rx) = tokio::sync::mpsc::channel(10);
    let app = sashiko::server::build_router(
        std::sync::Arc::new(settings),
        // The inject path only queues an event, so the router's database is unused.
        std::sync::Arc::new(test_db().await),
        event_tx,
        fetch_tx,
        Default::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let response: serde_json::Value = reqwest::Client::new()
        .post(format!("http://{addr}/api/submit"))
        .json(&serde_json::json!({ "type": "inject", "raw": raw }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = response["id"].as_str().unwrap().to_string();

    let Some(Event::RawMboxSubmitted {
        raw,
        submission_id,
        source,
        group,
        baseline,
        skip_subjects,
        only_subjects,
        submitted_at,
    }) = event_rx.recv().await
    else {
        panic!("handler must queue a raw mbox event");
    };
    assert_eq!(submission_id, id, "returned ID must be the queued ID");
    let articles = RawMboxSubmission {
        raw,
        submission_id,
        source,
        group,
        baseline,
        skip_subjects,
        only_subjects,
        submitted_at,
    }
    .into_articles()
    .unwrap();
    let policy = sashiko::email_policy::EmailPolicyConfig::default();
    let review_settings = Settings::new().unwrap().review;
    for article in articles {
        assert_eq!(
            process_parsed_article(db, article, None, &policy, &[], &review_settings).await,
            ProcessStatus::Ingested
        );
    }
    id
}

async fn assert_http_submission_groups(author: &str, order: ArrivalOrder) {
    let messages = singleton(COVER_A, PATCH_A, author, "Independent patch title");
    let raw = mbox(&order.messages(&messages).map(<[u8]>::to_vec));
    let db = test_db().await;
    let id = submit_over_http(&db, raw).await;
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    assert_submission(&db, &id, &[PATCH_A], COVER_A).await;
}

#[tokio::test]
async fn http_submit_same_author_cover_first_groups() {
    assert_http_submission_groups(BOT, ArrivalOrder::CoverFirst).await;
}

#[tokio::test]
async fn http_submit_same_author_patch_first_groups() {
    assert_http_submission_groups(BOT, ArrivalOrder::PatchFirst).await;
}

#[tokio::test]
async fn http_submit_different_authors_cover_first_groups() {
    assert_http_submission_groups(AUTHOR, ArrivalOrder::CoverFirst).await;
}

#[tokio::test]
async fn http_submit_different_authors_patch_first_groups() {
    assert_http_submission_groups(AUTHOR, ArrivalOrder::PatchFirst).await;
}

/// Feeds messages through the mailing list path, where threads come from the
/// messages' own reply headers rather than from an API submission ID.
async fn ingest_list_messages(db: &Database, messages: &[&[u8]]) {
    let policy = sashiko::email_policy::EmailPolicyConfig::default();
    let review_settings = Settings::new().unwrap().review;
    for (article, raw) in messages.iter().enumerate() {
        let (mut metadata, patch) = sashiko::patch::parse_email(raw).unwrap();
        metadata.received_date = Some(2000);
        let article = ParsedArticle {
            group: "test.list".to_string(),
            article_id: article.to_string(),
            source: MessageSource::Nntp,
            metadata: Some(metadata),
            patch,
            baseline: None,
            failed_error: None,
            skip_filters: None,
            only_filters: None,
            mr_url: None,
            mr_title: None,
            mr_number: None,
            receipt: None,
        };
        assert_eq!(
            process_parsed_article(db, article, None, &policy, &[], &review_settings).await,
            ProcessStatus::Ingested
        );
    }
}

/// The cover/patch thread rule is not limited to API submissions: an
/// unthreaded 0/1 and 1/1 from a mailing list, sharing only author and time,
/// stay in separate patchsets.
#[tokio::test]
async fn unthreaded_mailing_list_cover_and_patch_stay_separate() {
    let cover = message(
        COVER_A,
        BOT,
        &format!("[PATCH 0/1] {COVER_TITLE}"),
        None,
        COVER_BODY,
    );
    let patch = message(
        PATCH_A,
        BOT,
        "[PATCH 1/1] Independent patch title",
        None,
        DIFF,
    );
    for order in [ArrivalOrder::CoverFirst, ArrivalOrder::PatchFirst] {
        let db = test_db().await;
        ingest_list_messages(&db, &order.messages(&[cover.clone(), patch.clone()])).await;
        assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
        assert_ne!(
            db.find_patchset_id_by_msgid(COVER_A).await.unwrap(),
            db.find_patchset_id_by_msgid(PATCH_A).await.unwrap()
        );
    }
}

/// A threaded 0/1 and 1/1 from a mailing list still group as before.
#[tokio::test]
async fn threaded_mailing_list_cover_and_patch_group() {
    let messages = singleton(COVER_A, PATCH_A, BOT, "Independent patch title");
    for order in [ArrivalOrder::CoverFirst, ArrivalOrder::PatchFirst] {
        let db = test_db().await;
        ingest_list_messages(&db, &order.messages(&messages)).await;
        assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    }
}

/// quilt mail omits In-Reply-To and links patches to the cover letter solely
/// via References, with Message-IDs that share no git-send-email hyphen stem
/// and arrive out of order over NNTP.
#[tokio::test]
async fn quilt_mail_references_only_series_collects_in_any_order() {
    let cover_id = "20261105165525.011876858@infradead.org";
    let p1_id = "20261105170157.453569788@infradead.org";
    let p2_id = "20261105170157.616859418@infradead.org";
    let p3_id = "20261105170157.765325702@infradead.org";

    let cover = format!(
        "Message-Id: <{cover_id}>\r\n\
From: Peter Zijlstra <peterz@infradead.org>\r\n\
Subject: [PATCH 0/3] sched/fair: Fix cgroup::idle preemption\r\n\
User-Agent: quilt/0.68\r\n\
\r\n\
Hi!\r\n"
    )
    .into_bytes();

    let quilt_part = |id: &str, subj: &str, file: &str| {
        format!(
            "Message-Id: <{id}>\r\n\
From: Peter Zijlstra <peterz@infradead.org>\r\n\
Subject: {subj}\r\n\
References: <{cover_id}>\r\n\
User-Agent: quilt/0.68\r\n\
\r\n\
Commit message.\r\n\
---\r\n\
--- a/{file}\r\n\
+++ b/{file}\r\n\
@@ -1 +1 @@\r\n\
-old\r\n\
+new\r\n"
        )
        .into_bytes()
    };

    let p1 = quilt_part(
        p1_id,
        "[PATCH 1/3] sched/fair: Use guard in sched_group_set_idle()",
        "kernel/sched/fair.c",
    );
    let p2 = quilt_part(
        p2_id,
        "[PATCH 2/3] sched/fair: Make cfs_rq::idle the sum of ancestor tg::idle",
        "kernel/sched/debug.c",
    );
    let p3 = quilt_part(
        p3_id,
        "[RFC][PATCH 3/3] sched/eevdf: Fix sched idle task group preemption",
        "kernel/sched/eevdf.c",
    );

    for batch in [
        vec![&cover[..], &p1[..], &p2[..], &p3[..]],
        // Out-of-order NNTP delivery: patches arrive before 0/3 cover letter.
        vec![&p2[..], &p1[..], &cover[..], &p3[..]],
        vec![&p3[..], &p2[..], &p1[..], &cover[..]],
    ] {
        let db = test_db().await;
        ingest_list_messages(&db, &batch).await;
        assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
        let ps_id = db
            .find_patchset_id_by_msgid(cover_id)
            .await
            .unwrap()
            .expect("series should adopt cover letter identity");
        let details = db
            .get_patchset_details(ps_id, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            details["subject"],
            "[PATCH 0/3] sched/fair: Fix cgroup::idle preemption"
        );
        assert_eq!(details["total_parts"], 3);
        assert_eq!(details["received_parts"], 3);
        assert_eq!(details["status"], "Pending");
    }
}

/// An independent 1/1 patch — whether posted as a follow-up in the thread of
/// an incomplete multi-part series (0/N with N > 1) or in a separate thread
/// with the same cleaned subject — must form its own patchset rather than
/// merging into the 0/N cover.
#[tokio::test]
async fn singleton_reply_does_not_merge_into_multipart_cover() {
    let cover_id = "20260401100000.000000001@linutronix.de";
    let followup_id = "87bjad88gj.ffs@tglx";

    let cover = message(
        cover_id,
        AUTHOR,
        "[PATCH 0/4] irqchip: multi-part series overview",
        None,
        COVER_BODY,
    );

    for standalone in [
        // In-thread standalone 1/1 with a different title.
        message(
            followup_id,
            AUTHOR,
            "[PATCH] genirq: independent prerequisite fix",
            Some(cover_id),
            DIFF,
        ),
        // In-thread standalone 1/1 sharing the cover letter's cleaned title.
        message(
            followup_id,
            AUTHOR,
            "[PATCH] irqchip: multi-part series overview",
            Some(cover_id),
            DIFF,
        ),
        // Unthreaded standalone 1/1 in a separate thread sharing the cover
        // letter's cleaned title within 24 hours.
        message(
            followup_id,
            AUTHOR,
            "[PATCH] irqchip: multi-part series overview",
            None,
            DIFF,
        ),
    ] {
        for batch in [[&cover[..], &standalone[..]], [&standalone[..], &cover[..]]] {
            let db = test_db().await;
            ingest_list_messages(&db, &batch).await;

            assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
            let cover_ps = db
                .find_patchset_id_by_msgid(cover_id)
                .await
                .unwrap()
                .unwrap();
            let standalone_ps = db
                .find_patchset_id_by_msgid(followup_id)
                .await
                .unwrap()
                .unwrap();
            assert_ne!(cover_ps, standalone_ps);

            let cover_details = db
                .get_patchset_details(cover_ps, None, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(cover_details["total_parts"], 4);
            assert_eq!(cover_details["received_parts"], 0);
            assert_eq!(cover_details["status"], ReviewStatus::Incomplete.as_str());

            let standalone_details = db
                .get_patchset_details(standalone_ps, None, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(standalone_details["total_parts"], 1);
            assert_eq!(standalone_details["received_parts"], 1);
            assert_eq!(standalone_details["status"], ReviewStatus::Pending.as_str());
        }

        // Even if the standalone 1/1 reply finishes review before the 0/4 cover
        // letter arrives, the late 0/4 cover must not hijack the closed 1/1
        // patchset via is_late_own_cover.
        let db = test_db().await;
        ingest_list_messages(&db, &[&standalone[..]]).await;
        let standalone_ps = db
            .find_patchset_id_by_msgid(followup_id)
            .await
            .unwrap()
            .unwrap();
        finish_review(&db, standalone_ps).await;
        ingest_list_messages(&db, &[&cover[..]]).await;

        assert_eq!(db.count_patchsets(None, None).await.unwrap(), 2);
        let cover_ps = db
            .find_patchset_id_by_msgid(cover_id)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(cover_ps, standalone_ps);
        let standalone_after = db
            .get_patchset_details(standalone_ps, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(standalone_after["message_id"], followup_id);
        assert_eq!(standalone_after["status"], ReviewStatus::Reviewed.as_str());
    }
}

const MODELS_TOML: &str = r#"
[[models]]
name = "nemotron-3.5-super-vl"
model = "nvidia/nvidia/nemotron-3.5-super-vl"

[[models]]
name = "opus-5.5"
model = "azure/anthropic/claude-opus-5-5"
description = "Claude Opus 5.5"
"#;

/// A server whose router and ingestion share `db`, as the daemon's do.
struct ModelServer {
    addr: std::net::SocketAddr,
    events: tokio::sync::mpsc::Receiver<Event>,
    _models_file: Option<tempfile::NamedTempFile>,
}

async fn model_server(db: std::sync::Arc<Database>, with_allowlist: bool) -> ModelServer {
    model_server_with_comparison(db, with_allowlist, None).await
}

/// Like [`model_server`], with `ai.comparison_model` set to `comparison`.
async fn model_server_with_comparison(
    db: std::sync::Arc<Database>,
    with_allowlist: bool,
    comparison: Option<&str>,
) -> ModelServer {
    let mut settings = Settings::new().unwrap();
    settings.server.testing_mode = true;
    settings.ai.comparison_model = comparison.map(str::to_string);
    let models_file = with_allowlist.then(|| {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), MODELS_TOML).unwrap();
        file
    });
    settings.ai.models_file = models_file
        .as_ref()
        .map(|f| f.path().to_string_lossy().to_string());
    let (event_tx, events) = tokio::sync::mpsc::channel(10);
    let (fetch_tx, _fetch_rx) = tokio::sync::mpsc::channel(10);
    let app = sashiko::server::build_router(
        std::sync::Arc::new(settings),
        db,
        event_tx,
        fetch_tx,
        Default::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    ModelServer {
        addr,
        events,
        _models_file: models_file,
    }
}

async fn post_submit(
    addr: std::net::SocketAddr,
    raw: &str,
    model: Option<&str>,
) -> reqwest::Response {
    let mut body = serde_json::json!({ "type": "inject", "raw": raw });
    if let Some(model) = model {
        body["model"] = serde_json::Value::String(model.to_string());
    }
    reqwest::Client::new()
        .post(format!("http://{addr}/api/submit"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

/// Runs the queued submission through the daemon's own parsing and storage.
async fn ingest_queued(db: &Database, events: &mut tokio::sync::mpsc::Receiver<Event>) {
    let Some(Event::RawMboxSubmitted {
        raw,
        submission_id,
        source,
        group,
        baseline,
        skip_subjects,
        only_subjects,
        submitted_at,
    }) = events.recv().await
    else {
        panic!("handler must queue a raw mbox event");
    };
    let articles = RawMboxSubmission {
        raw,
        submission_id,
        source,
        group,
        baseline,
        skip_subjects,
        only_subjects,
        submitted_at,
    }
    .into_articles()
    .unwrap();
    let policy = sashiko::email_policy::EmailPolicyConfig::default();
    let review_settings = Settings::new().unwrap().review;
    for article in articles {
        assert_eq!(
            process_parsed_article(db, article, None, &policy, &[], &review_settings).await,
            ProcessStatus::Ingested
        );
    }
}

/// The model request the reviewer would find for the one pending patchset.
async fn pending_patchset_model(db: &Database) -> Option<String> {
    let pending = db.get_pending_patchsets(10).await.unwrap();
    assert_eq!(pending.len(), 1, "expected exactly one pending patchset");
    let root = pending[0]
        .message_id
        .clone()
        .expect("patchset root message");
    db.get_model_request(&root).await.unwrap()
}

#[tokio::test]
async fn requested_model_reaches_the_pending_patchset_with_a_cover_letter() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server = model_server(db.clone(), true).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    // The name is matched ignoring case and stored as the allowlist spells it.
    let response = post_submit(server.addr, &raw, Some("OPUS-5.5")).await;
    assert_eq!(response.status(), 200);
    ingest_queued(&db, &mut server.events).await;
    assert_eq!(
        pending_patchset_model(&db).await.as_deref(),
        Some("opus-5.5")
    );
}

#[tokio::test]
async fn requested_model_reaches_the_pending_patchset_without_a_cover_letter() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server = model_server(db.clone(), true).await;
    let patch = message(PATCH_A, AUTHOR, "[PATCH] Lone patch", None, DIFF);
    let raw = mbox(&[patch]);

    let response = post_submit(server.addr, &raw, Some("opus-5.5")).await;
    assert_eq!(response.status(), 200);
    ingest_queued(&db, &mut server.events).await;
    assert_eq!(
        pending_patchset_model(&db).await.as_deref(),
        Some("opus-5.5")
    );
}

#[tokio::test]
async fn submission_without_a_model_requests_none_and_clears_an_earlier_choice() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server = model_server(db.clone(), true).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    assert_eq!(
        post_submit(server.addr, &raw, Some("opus-5.5"))
            .await
            .status(),
        200
    );
    ingest_queued(&db, &mut server.events).await;
    assert_eq!(
        pending_patchset_model(&db).await.as_deref(),
        Some("opus-5.5")
    );

    // The same messages again, this time on the default model.
    assert_eq!(post_submit(server.addr, &raw, None).await.status(), 200);
    assert_eq!(db.get_model_request(COVER_A).await.unwrap(), None);
    assert_eq!(db.get_model_request(PATCH_A).await.unwrap(), None);
}

#[tokio::test]
async fn unknown_or_malformed_model_is_refused_before_anything_is_queued() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server = model_server(db.clone(), true).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    let response = post_submit(server.addr, &raw, Some("gpt-9")).await;
    assert_eq!(response.status(), 400);
    let text = response.text().await.unwrap();
    assert!(text.contains("Unknown model 'gpt-9'"), "{text}");
    assert!(text.contains("nemotron-3.5-super-vl, opus-5.5"), "{text}");

    // A provider identifier is not an allowlist name, and is not echoed back.
    let response = post_submit(server.addr, &raw, Some("azure/anthropic/claude-opus-5-5")).await;
    assert_eq!(response.status(), 400);
    let text = response.text().await.unwrap();
    assert!(text.contains("Invalid model name"), "{text}");
    assert!(!text.contains("azure/"), "{text}");

    assert!(server.events.try_recv().is_err(), "nothing may be queued");
    assert_eq!(db.get_model_request(COVER_A).await.unwrap(), None);
}

#[tokio::test]
async fn a_server_without_an_allowlist_refuses_a_model_but_accepts_plain_submissions() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server = model_server(db.clone(), false).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    let response = post_submit(server.addr, &raw, Some("opus-5.5")).await;
    assert_eq!(response.status(), 400);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("does not allow choosing a model")
    );
    assert!(server.events.try_recv().is_err(), "nothing may be queued");

    assert_eq!(post_submit(server.addr, &raw, None).await.status(), 200);
    ingest_queued(&db, &mut server.events).await;
    assert_eq!(pending_patchset_model(&db).await, None);
}

#[tokio::test]
async fn models_endpoint_lists_the_allowlist_and_the_default() {
    let db = std::sync::Arc::new(test_db().await);
    let server = model_server(db, true).await;
    let listing: sashiko::api::ModelsResponse = reqwest::Client::new()
        .get(format!("http://{}/api/models", server.addr))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listing.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["nemotron-3.5-super-vl", "opus-5.5"]);
    assert_eq!(
        listing.models[1].description.as_deref(),
        Some("Claude Opus 5.5")
    );
    assert!(!listing.default_model.is_empty());
}

/// Ingests every submission the handler has queued and returns how many.
async fn ingest_all_queued(
    db: &Database,
    events: &mut tokio::sync::mpsc::Receiver<Event>,
) -> usize {
    let mut count = 0;
    // The handler has answered, so everything it queues is already queued.
    while !events.is_empty() {
        ingest_queued(db, events).await;
        count += 1;
    }
    count
}

async fn patchset_json(addr: std::net::SocketAddr, id: &str) -> serde_json::Value {
    reqwest::Client::new()
        .get(format!("http://{addr}/api/patchset"))
        .query(&[("id", id)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn submission_without_a_model_is_also_queued_for_the_comparison_model() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server =
        model_server_with_comparison(db.clone(), true, Some("Nemotron-3.5-Super-VL")).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    assert_eq!(post_submit(server.addr, &raw, None).await.status(), 200);
    assert_eq!(ingest_all_queued(&db, &mut server.events).await, 2);

    // Two patchsets wait for review: the submission on the default model
    // and its copy on the comparison model.
    let pending = db.get_pending_patchsets(10).await.unwrap();
    assert_eq!(pending.len(), 2);
    let main = db
        .find_patchset_id_by_msgid(COVER_A)
        .await
        .unwrap()
        .unwrap();
    let comparison_cover = format!("comparison.{COVER_A}");
    let comparison = db
        .find_patchset_id_by_msgid(&comparison_cover)
        .await
        .unwrap()
        .expect("the copy is a patchset of its own");
    assert_ne!(main, comparison);
    assert!(db.is_comparison_patchset(comparison).await.unwrap());
    assert!(!db.is_comparison_patchset(main).await.unwrap());
    assert_eq!(db.get_model_request(COVER_A).await.unwrap(), None);
    assert_eq!(
        db.get_model_request(&comparison_cover)
            .await
            .unwrap()
            .as_deref(),
        Some("nemotron-3.5-super-vl")
    );
    assert_eq!(
        db.get_model_request(&format!("comparison.{PATCH_A}"))
            .await
            .unwrap()
            .as_deref(),
        Some("nemotron-3.5-super-vl")
    );

    // Only the submission itself is listed.
    assert_eq!(db.count_patchsets(None, None).await.unwrap(), 1);
    let listed = db.get_patchsets(10, 0, None, None).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, main);

    // Each page names the other.
    let main_page = patchset_json(server.addr, COVER_A).await;
    assert_eq!(main_page["comparison"]["message_id"], comparison_cover);
    assert_eq!(main_page["comparison"]["model"], "nemotron-3.5-super-vl");
    assert!(main_page.get("comparison_of").is_none());
    let comparison_page = patchset_json(server.addr, &comparison_cover).await;
    assert_eq!(comparison_page["comparison_of"]["message_id"], COVER_A);
    assert!(comparison_page.get("comparison").is_none());
    assert_eq!(comparison_page["patches"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn submission_that_names_a_model_gets_no_comparison_review() {
    let db = std::sync::Arc::new(test_db().await);
    let mut server =
        model_server_with_comparison(db.clone(), true, Some("nemotron-3.5-super-vl")).await;
    let raw = mbox(&singleton(
        COVER_A,
        PATCH_A,
        AUTHOR,
        "Independent patch title",
    ));

    assert_eq!(
        post_submit(server.addr, &raw, Some("opus-5.5"))
            .await
            .status(),
        200
    );
    assert_eq!(ingest_all_queued(&db, &mut server.events).await, 1);
    assert_eq!(db.get_pending_patchsets(10).await.unwrap().len(), 1);
    assert_eq!(db.get_comparison_copy(COVER_A).await.unwrap(), None);
    let page = patchset_json(server.addr, COVER_A).await;
    assert!(page.get("comparison").is_none());
}

#[tokio::test]
async fn no_comparison_review_without_a_comparison_model_or_with_an_unknown_one() {
    for comparison in [None, Some("not-on-the-list")] {
        let db = std::sync::Arc::new(test_db().await);
        let mut server = model_server_with_comparison(db.clone(), true, comparison).await;
        let raw = mbox(&singleton(
            COVER_A,
            PATCH_A,
            AUTHOR,
            "Independent patch title",
        ));
        assert_eq!(post_submit(server.addr, &raw, None).await.status(), 200);
        assert_eq!(ingest_all_queued(&db, &mut server.events).await, 1);
        assert_eq!(db.get_comparison_copy(COVER_A).await.unwrap(), None);
    }
}

#[tokio::test]
async fn models_endpoint_names_the_comparison_model() {
    let db = std::sync::Arc::new(test_db().await);
    let server = model_server_with_comparison(db, true, Some("nemotron-3.5-super-vl")).await;
    let listing: sashiko::api::ModelsResponse = reqwest::Client::new()
        .get(format!("http://{}/api/models", server.addr))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        listing.comparison_name.as_deref(),
        Some("nemotron-3.5-super-vl")
    );
}
