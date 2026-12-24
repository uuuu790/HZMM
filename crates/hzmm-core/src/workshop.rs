//! ipc/steam-workshop-*.ts — the dev-only Steam Workshop browser: one browse
//! page scraped for item ids, then filled in through the keyless
//! GetPublishedFileDetails endpoint.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::lenient::{js_number, js_string, truthy};
use crate::net::{self, RequestOptions};
use crate::types::{WorkshopBrowseResult, WorkshopItem};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

/// tModLoader: the test target, to be swapped for HumanitZ.
pub const STEAM_WORKSHOP_APP_ID: i64 = 1281930;
/// Steam's browse page size.
pub const STEAM_PAGE_SIZE: usize = 30;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const DETAILS_ENDPOINT: &str = "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";

/// `steam:browse`'s options, as the window sends them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkshopBrowseOptions {
    pub app_id: Option<i64>,
    /// trend / toprated / mostrecent; anything else is trend.
    pub sort: Option<String>,
    pub page: Option<i64>,
    pub search: Option<String>,
}

/// UI sort → Steam's (browsesort, day window). Trend needs a window.
fn steam_sort(sort: &str) -> (&'static str, Option<u32>) {
    match sort {
        "toprated" => ("toprated", None),
        "mostrecent" => ("mostrecent", None),
        _ => ("trend", Some(7)),
    }
}

pub fn build_browse_url(opts: &WorkshopBrowseOptions) -> String {
    let (sort, days) = steam_sort(opts.sort.as_deref().unwrap_or("trend"));
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.append_pair("appid", &opts.app_id.unwrap_or(STEAM_WORKSHOP_APP_ID).to_string())
        .append_pair("browsesort", sort)
        .append_pair("actualsort", sort)
        .append_pair("p", &opts.page.unwrap_or(1).to_string());
    if let Some(d) = days {
        q.append_pair("days", &d.to_string());
    }
    if let Some(s) = opts.search.as_deref().filter(|s| !s.is_empty()) {
        q.append_pair("searchtext", s);
    }
    format!("https://steamcommunity.com/workshop/browse/?{}", q.finish())
}

static ITEM_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"filedetails/\?id=([0-9]+)").unwrap());

/// The item ids a browse page links to, in page order, each once.
pub fn parse_workshop_ids(html: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    ITEM_LINK
        .captures_iter(html)
        .map(|c| c[1].to_string())
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// GetPublishedFileDetails' form body.
pub fn build_details_body(ids: &[String]) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.append_pair("itemcount", &ids.len().to_string());
    for (i, id) in ids.iter().enumerate() {
        q.append_pair(&format!("publishedfileids[{i}]"), id);
    }
    q.finish()
}

fn text(raw: &Value, key: &str) -> String {
    raw.get(key).filter(|v| truthy(v)).map(js_string).unwrap_or_default()
}

fn count(raw: &Value, key: &str) -> i64 {
    let n = raw.get(key).map_or(f64::NAN, js_number);
    if n.is_finite() {
        n as i64
    } else {
        0
    }
}

/// One GetPublishedFileDetails entry in the window's shape; None unless
/// Steam says it is there (result 1: not deleted or hidden).
pub fn adapt_workshop_item(raw: &Value) -> Option<WorkshopItem> {
    if raw.get("result").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let id = raw.get("publishedfileid").map_or_else(|| "undefined".to_string(), js_string);
    let tags = raw
        .get("tags")
        .and_then(Value::as_array)
        .map(|tags| tags.iter().filter_map(|t| t.get("tag")).filter(|t| truthy(t)).map(js_string).collect())
        .unwrap_or_default();
    Some(WorkshopItem {
        title: text(raw, "title"),
        preview_url: text(raw, "preview_url"),
        subscriptions: count(raw, "subscriptions"),
        favorited: count(raw, "favorited"),
        views: count(raw, "views"),
        file_size: count(raw, "file_size"),
        time_updated: count(raw, "time_updated"),
        time_created: count(raw, "time_created"),
        tags,
        description_bbcode: text(raw, "description"),
        url: format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}"),
        id,
    })
}

/// The details in browse order, without the unusable ones.
pub fn merge_details(ids: &[String], details: &[Value]) -> Vec<WorkshopItem> {
    let by_id: HashMap<String, &Value> =
        details.iter().map(|d| (d.get("publishedfileid").map_or_else(|| "undefined".to_string(), js_string), d)).collect();
    ids.iter().filter_map(|id| by_id.get(id).and_then(|d| adapt_workshop_item(d))).collect()
}

fn steam_request(core: &Core, url: &str, post: Option<String>) -> Result<String> {
    let mut headers = vec![("User-Agent".to_string(), core.user_agent())];
    if post.is_some() {
        headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
    }
    let res = net::request(
        core.net.as_ref(),
        url,
        &RequestOptions {
            method: if post.is_some() { "POST" } else { "GET" },
            headers,
            body: post.map(String::into_bytes),
            timeout: REQUEST_TIMEOUT,
            timeout_message: "Steam request timed out",
            ..Default::default()
        },
    )?;
    if !(200..300).contains(&res.status) {
        return Err(Error::msg(format!("Steam request failed: {}", res.status)));
    }
    Ok(res.text())
}

fn browse_page(core: &Core, opts: &WorkshopBrowseOptions) -> Result<WorkshopBrowseResult> {
    let page = opts.page.unwrap_or(1);
    // The app id is ours to pick, not the window's.
    let url = build_browse_url(&WorkshopBrowseOptions { app_id: None, ..opts.clone() });
    let ids = parse_workshop_ids(&steam_request(core, &url, None)?);
    if ids.is_empty() {
        return Ok(WorkshopBrowseResult { ok: true, items: Vec::new(), page, has_next: false, error: None });
    }
    let json = steam_request(core, DETAILS_ENDPOINT, Some(build_details_body(&ids)))?;
    let parsed: Value = serde_json::from_str(&json).map_err(|_| Error::msg("Steam details: bad JSON"))?;
    let details = parsed.pointer("/response/publishedfiledetails").and_then(Value::as_array).cloned().unwrap_or_default();
    let items = merge_details(&ids, &details);
    Ok(WorkshopBrowseResult { ok: true, items, page, has_next: ids.len() >= STEAM_PAGE_SIZE, error: None })
}

/// `steam:browse`. Failures come back as `ok: false` for the tab's retry
/// state, and are logged: the browse page is scraped HTML, so a markup
/// change on Steam's side shows up here first.
pub fn browse(core: &Core, opts: &WorkshopBrowseOptions) -> WorkshopBrowseResult {
    browse_page(core, opts).unwrap_or_else(|e| {
        core.log.warn(format!("steam:browse failed: {}", e.message));
        let page = opts.page.filter(|&p| p != 0).unwrap_or(1);
        WorkshopBrowseResult { ok: false, items: Vec::new(), page, has_next: false, error: Some(e.message) }
    })
}

#[cfg(test)]
#[path = "workshop_tests.rs"]
mod tests;
