// Ported from tests/ipc/steam-workshop-util.test.js, plus the browse call
// against a fake Steam.

use super::*;
use crate::ctx::testing::test_core;
use crate::net::fake::Reply;
use crate::test_util::log_text;
use serde_json::json;

fn opts(sort: &str, page: Option<i64>, search: Option<&str>) -> WorkshopBrowseOptions {
    WorkshopBrowseOptions { app_id: None, sort: Some(sort.into()), page, search: search.map(String::from) }
}

#[test]
fn trend_gets_a_seven_day_window_and_the_app_id() {
    let u = build_browse_url(&opts("trend", Some(1), None));
    assert_eq!(
        u,
        format!("https://steamcommunity.com/workshop/browse/?appid={STEAM_WORKSHOP_APP_ID}&browsesort=trend&actualsort=trend&p=1&days=7")
    );
}

#[test]
fn top_rated_has_no_day_window() {
    let u = build_browse_url(&opts("toprated", Some(2), None));
    assert!(u.contains("browsesort=toprated"));
    assert!(!u.contains("days="));
    assert!(u.contains("p=2"));
}

#[test]
fn the_search_text_is_form_encoded() {
    let u = build_browse_url(&opts("mostrecent", None, Some("calamity mod")));
    assert!(u.contains("searchtext=calamity+mod"));
    assert!(u.contains("p=1"));
    assert!(!build_browse_url(&opts("mostrecent", None, Some(""))).contains("searchtext"));
}

#[test]
fn an_unknown_sort_is_trend() {
    assert!(build_browse_url(&opts("bogus", None, None)).contains("browsesort=trend"));
    assert!(build_browse_url(&WorkshopBrowseOptions::default()).contains("browsesort=trend"));
}

#[test]
fn item_ids_come_in_page_order_each_once() {
    let html = r#"
      <a href="https://steamcommunity.com/sharedfiles/filedetails/?id=111">A</a>
      <a href="/sharedfiles/filedetails/?id=222">B</a>
      <a href="/sharedfiles/filedetails/?id=111">dup</a>"#;
    assert_eq!(parse_workshop_ids(html), vec!["111", "222"]);
    assert!(parse_workshop_ids("<div>none</div>").is_empty());
    assert!(parse_workshop_ids("").is_empty());
}

#[test]
fn the_details_body_counts_and_indexes_the_ids() {
    let body = build_details_body(&["10".into(), "20".into()]);
    assert_eq!(body, "itemcount=2&publishedfileids%5B0%5D=10&publishedfileids%5B1%5D=20");
}

fn raw() -> Value {
    json!({
        "result": 1, "publishedfileid": "2831752947", "title": "LuiAFK Reborn",
        "preview_url": "https://img/x", "subscriptions": 2070424, "favorited": 50091,
        "views": 1019127, "file_size": "3736327", "time_updated": 1715710825, "time_created": 1600000000,
        "tags": [{ "tag": "quality of life" }, { "tag": "1.4.4" }, {}], "description": "[h1]Hi[/h1]"
    })
}

#[test]
fn an_item_maps_every_field_and_gets_its_page_url() {
    let a = adapt_workshop_item(&raw()).unwrap();
    assert_eq!(
        a,
        WorkshopItem {
            id: "2831752947".into(),
            title: "LuiAFK Reborn".into(),
            preview_url: "https://img/x".into(),
            subscriptions: 2070424,
            favorited: 50091,
            views: 1019127,
            file_size: 3736327,
            time_updated: 1715710825,
            time_created: 1600000000,
            tags: vec!["quality of life".into(), "1.4.4".into()],
            description_bbcode: "[h1]Hi[/h1]".into(),
            url: "https://steamcommunity.com/sharedfiles/filedetails/?id=2831752947".into(),
        }
    );
    // The shape the tab reads.
    let v = serde_json::to_value(&a).unwrap();
    assert_eq!(v["descriptionBBCode"], json!("[h1]Hi[/h1]"));
    assert_eq!(v["previewUrl"], json!("https://img/x"));
}

#[test]
fn a_deleted_or_hidden_item_is_none() {
    let mut gone = raw();
    gone["result"] = json!(9);
    assert_eq!(adapt_workshop_item(&gone), None);
    assert_eq!(adapt_workshop_item(&Value::Null), None);
}

#[test]
fn missing_optional_fields_are_tolerated() {
    let a = adapt_workshop_item(&json!({ "result": 1, "publishedfileid": 5 })).unwrap();
    assert_eq!((a.id.as_str(), a.title.as_str(), a.subscriptions), ("5", "", 0));
    assert!(a.tags.is_empty());
}

#[test]
fn details_come_back_in_browse_order_without_the_unusable() {
    let ids: Vec<String> = ["2", "1", "3"].map(String::from).to_vec();
    let details = [
        json!({ "result": 1, "publishedfileid": "1", "title": "one" }),
        json!({ "result": 1, "publishedfileid": "2", "title": "two" }),
        json!({ "result": 9, "publishedfileid": "3", "title": "gone" }),
    ];
    let merged = merge_details(&ids, &details);
    assert_eq!(merged.iter().map(|m| (m.id.as_str(), m.title.as_str())).collect::<Vec<_>>(), vec![("2", "two"), ("1", "one")]);
}

// --- browse against a fake Steam ------------------------------------------------

fn page_with(ids: &[usize]) -> String {
    ids.iter().map(|id| format!("<a href=\"/sharedfiles/filedetails/?id={id}\">x</a>")).collect()
}

#[test]
fn browse_scrapes_the_page_then_fills_in_the_details() {
    let t = test_core();
    t.net.route(|s| {
        if s.url.starts_with("https://steamcommunity.com/workshop/browse/") {
            return Reply::ok(200, page_with(&[2, 1]));
        }
        assert_eq!(s.url, DETAILS_ENDPOINT);
        Reply::json(&json!({ "response": { "publishedfiledetails": [
            { "result": 1, "publishedfileid": "1", "title": "one" },
            { "result": 1, "publishedfileid": "2", "title": "two" },
        ] } }))
    });
    let r = browse(&t, &WorkshopBrowseOptions { app_id: Some(4), page: Some(3), ..opts("toprated", None, None) });
    assert!(r.ok && !r.has_next && r.error.is_none());
    assert_eq!(r.page, 3);
    assert_eq!(r.items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), vec!["two", "one"]);

    let seen = t.net.seen.lock().unwrap().clone();
    // The window's app id is not used.
    assert_eq!(
        seen[0].1,
        format!("https://steamcommunity.com/workshop/browse/?appid={STEAM_WORKSHOP_APP_ID}&browsesort=toprated&actualsort=toprated&p=3")
    );
    let (method, _, headers) = &seen[1];
    assert_eq!(method, "POST");
    assert_eq!(net::header(headers, "content-type"), Some("application/x-www-form-urlencoded"));
    assert_eq!(net::header(headers, "user-agent"), Some("HZMM/2.0.0"));
    let body = t.net.bodies.lock().unwrap()[1].clone().unwrap();
    assert_eq!(String::from_utf8(body).unwrap(), "itemcount=2&publishedfileids%5B0%5D=2&publishedfileids%5B1%5D=1");
}

#[test]
fn a_full_page_has_a_next_one_and_an_empty_page_asks_for_no_details() {
    let t = test_core();
    let ids: Vec<usize> = (1..=STEAM_PAGE_SIZE).collect();
    t.net.route(move |s| {
        if s.url.contains("p=1") {
            Reply::ok(200, page_with(&ids))
        } else if s.url == DETAILS_ENDPOINT {
            Reply::json(&json!({ "response": {} }))
        } else {
            Reply::ok(200, "<div>no items</div>")
        }
    });
    let full = browse(&t, &opts("trend", Some(1), None));
    assert!(full.ok && full.has_next && full.items.is_empty());

    let empty = browse(&t, &opts("trend", Some(2), None));
    assert_eq!(empty, WorkshopBrowseResult { ok: true, items: vec![], page: 2, has_next: false, error: None });
    assert_eq!(t.net.urls().len(), 3);
}

#[test]
fn a_failure_comes_back_for_the_retry_state_and_is_logged() {
    let t = test_core();
    t.net.route(|_| Reply::ok(503, "busy"));
    let r = browse(&t, &opts("trend", Some(0), None));
    let failed = |e: &str| WorkshopBrowseResult { ok: false, items: vec![], page: 1, has_next: false, error: Some(e.into()) };
    assert_eq!(r, failed("Steam request failed: 503"));
    assert!(log_text(&t).contains("steam:browse failed: Steam request failed: 503"));

    let t = test_core();
    t.net.route(|s| if s.url == DETAILS_ENDPOINT { Reply::ok(200, "<html>") } else { Reply::ok(200, page_with(&[7])) });
    assert_eq!(browse(&t, &WorkshopBrowseOptions::default()), failed("Steam details: bad JSON"));
}
