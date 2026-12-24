//! ipc/nexus-v2-client.ts — the Nexus Mods V2 GraphQL API: public, no key.
//! Mod list (sorted), keyword search, mod detail, mod files. The V1 calls that
//! need an API key (download links, account check) are in mods_download.
//!
//! HumanitZ's gameId 5743 was probed once (`game(domainName: "humanitz")`) and
//! kept as a constant to save a round trip per query.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::js;
use crate::lenient;
use crate::net::{self, RequestOptions};
use crate::types::{NexusModFile, V2ModCard, V2ModDetail, V2ModsPage};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

pub const GAME_DOMAIN: &str = "humanitz";
pub const GAME_ID: i64 = 5743;

/// Nexus serves at most 80 nodes per `mods` request whatever `count` asks
/// (probed 2026-11-10), so list and search page with `offset`. MAX_PAGES only
/// guards against an API that never stops — HumanitZ has ~120 mods.
pub const V2_PAGE_SIZE: i64 = 80;
const MAX_PAGES: usize = 25;
const REQUEST_TIMEOUT: Duration = Duration::from_millis(10000);
const ENDPOINT: &str = "https://api.nexusmods.com/v2/graphql";

const MOD_CARD_FIELDS: &str = "
  modId
  name
  summary
  author
  version
  pictureUrl
  thumbnailUrl
  endorsements
  downloads
  adultContent
  updatedAt
  createdAt
  modCategory { name }
";

/// The UI's sort option as a V2 `ModsSort` input; anything unknown is
/// trending. Valid keys (from the schema): relevance, name, downloads,
/// uniqueDownloads, endorsements, random, createdAt, updatedAt, size, lastComment.
pub fn sort_input(sort: Option<&str>) -> Value {
    let field = match sort {
        Some("latest_updated") => "updatedAt",
        Some("latest_added") => "createdAt",
        Some("most_downloaded") => "downloads",
        Some("relevance") => "relevance",
        _ => "endorsements",
    };
    json!({ field: { "direction": "DESC" } })
}

/// A `modFiles` entry as GraphQL sends it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct V2ModFileRaw {
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    file_id: i64,
    #[serde(deserialize_with = "lenient::string_or_empty")]
    name: String,
    #[serde(deserialize_with = "lenient::string_or_empty")]
    version: String,
    #[serde(deserialize_with = "lenient::opt_string")]
    description: Option<String>,
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    category_id: i64,
    #[serde(deserialize_with = "lenient::string_or_empty")]
    category: String,
    #[serde(deserialize_with = "lenient::bool_truthy")]
    primary: bool,
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    size: i64,
    /// GraphQL BigInt: arrives as a string.
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    size_in_bytes: i64,
    date: Value,
    #[serde(deserialize_with = "lenient::string_or_empty")]
    uri: String,
    /// None for a null: the dialogs then leave the count out.
    #[serde(deserialize_with = "lenient::opt_i64")]
    total_downloads: Option<i64>,
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    unique_downloads: i64,
    #[serde(deserialize_with = "lenient::opt_i64")]
    group_id: Option<i64>,
}

impl From<V2ModFileRaw> for NexusModFile {
    fn from(f: V2ModFileRaw) -> Self {
        NexusModFile {
            file_id: f.file_id,
            name: f.name,
            version: f.version,
            description: f.description,
            category_id: f.category_id,
            category_name: f.category,
            is_primary: f.primary,
            size: f.size,
            size_in_bytes: f.size_in_bytes,
            uploaded_timestamp: f.date,
            file_name: f.uri,
            total_downloads: f.total_downloads,
            unique_downloads: f.unique_downloads,
            group_id: f.group_id,
        }
    }
}

/// One GraphQL call; its `data` (None when the reply has none).
fn gql_request(core: &Core, query: &str, variables: Value) -> Result<Option<Value>> {
    let body = serde_json::to_vec(&json!({ "query": query, "variables": variables }))?;
    let res = net::request(
        core.net.as_ref(),
        ENDPOINT,
        &RequestOptions {
            method: "POST",
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into()),
                ("User-Agent".into(), core.user_agent()),
            ],
            body: Some(body),
            timeout: REQUEST_TIMEOUT,
            timeout_message: "Nexus V2 GraphQL request timed out",
            ..Default::default()
        },
    )?;
    let text = res.text();
    if !(200..300).contains(&res.status) {
        return Err(Error::msg(format!("V2 HTTP {}: {}", res.status, js::slice_utf16(&text, 200))));
    }
    let parsed: Value = serde_json::from_str(&text).map_err(|e| Error::msg(format!("V2 parse error: {e}")))?;
    if parsed.is_null() {
        return Err(Error::msg("Cannot read properties of null (reading 'errors')"));
    }
    if let Some(errors) = parsed.get("errors").filter(|e| lenient::truthy(e)) {
        let message = errors
            .get(0)
            .and_then(|e| e.get("message"))
            .filter(|m| lenient::truthy(m))
            .map(lenient::js_string)
            .unwrap_or_else(|| "unknown".into());
        return Err(Error::msg(format!("V2 GraphQL: {message}")));
    }
    Ok(parsed.get("data").cloned())
}

/// `data.<key>` the way JS reads it: throws on a missing / null `data`.
fn data_field(data: Option<Value>, key: &str) -> Result<Value> {
    match data {
        None => Err(Error::msg(format!("Cannot read properties of undefined (reading '{key}')"))),
        Some(Value::Null) => Err(Error::msg(format!("Cannot read properties of null (reading '{key}')"))),
        Some(v) => Ok(v.get(key).cloned().unwrap_or(Value::Null)),
    }
}

fn mods_page_query() -> String {
    format!(
        "query ModsPage($filter: ModsFilter, $sort: [ModsSort!], $count: Int, $offset: Int) {{
  mods(filter: $filter, sort: $sort, count: $count, offset: $offset) {{
    totalCount
    nodes {{ {MOD_CARD_FIELDS} }}
  }}
}}"
    )
}

/// The dedupe key: JS `String(node?.modId)`.
fn node_key(node: &Value) -> String {
    match node.get("modId") {
        None => "undefined".into(),
        Some(v) => lenient::js_string(v),
    }
}

/// Every page of a `mods` query, one after another: offset is how many nodes
/// have arrived, nodes are de-duplicated by modId (the ordering can shift
/// between two requests), and it stops on an empty page, at totalCount, or
/// at MAX_PAGES.
fn fetch_all_mod_pages(core: &Core, filter: Value, sort: Value) -> Result<V2ModsPage> {
    let query = mods_page_query();
    let mut nodes: Vec<V2ModCard> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total_count = 0.0f64;
    let mut offset: i64 = 0;
    for _ in 0..MAX_PAGES {
        let data = gql_request(
            core,
            &query,
            json!({ "filter": filter, "sort": [sort], "count": V2_PAGE_SIZE, "offset": offset }),
        )?;
        let mods = data.as_ref().and_then(|d| d.get("mods"));
        let batch: Vec<Value> = mods.and_then(|m| m.get("nodes")).and_then(Value::as_array).cloned().unwrap_or_default();
        let tc = mods.and_then(|m| m.get("totalCount")).map(lenient::js_number).unwrap_or(f64::NAN);
        total_count = if tc.is_nan() { 0.0 } else { tc };
        offset += batch.len() as i64;
        for node in &batch {
            if !seen.insert(node_key(node)) {
                continue;
            }
            if node.is_object() {
                if let Ok(card) = serde_json::from_value::<V2ModCard>(node.clone()) {
                    nodes.push(card);
                }
            }
        }
        if batch.is_empty() || offset as f64 >= total_count {
            break;
        }
    }
    Ok(V2ModsPage { total_count: total_count.trunc() as i64, nodes })
}

pub fn list_mods(core: &Core, sort: Option<&str>) -> Result<V2ModsPage> {
    fetch_all_mod_pages(core, json!({ "gameDomainName": { "value": GAME_DOMAIN } }), sort_input(sort))
}

/// nameStemmed: a fuzzy / stemmed match over the catalogue, by relevance.
pub fn search_mods(core: &Core, keyword: &str) -> Result<V2ModsPage> {
    fetch_all_mod_pages(
        core,
        json!({ "gameDomainName": { "value": GAME_DOMAIN }, "nameStemmed": { "value": keyword } }),
        sort_input(Some("relevance")),
    )
}

pub fn get_mod(core: &Core, mod_id: i64) -> Result<Option<V2ModDetail>> {
    let data = gql_request(
        core,
        "query ModDetail($modId: ID!, $gameId: ID!) {
      mod(modId: $modId, gameId: $gameId) {
        modId
        name
        summary
        description
        author
        version
        pictureUrl
        thumbnailUrl
        thumbnailLargeUrl
        endorsements
        downloads
        fileSize
        adultContent
        updatedAt
        createdAt
        modCategory { name }
        uploader { name memberId }
      }
    }",
        json!({ "modId": mod_id, "gameId": GAME_ID }),
    )?;
    let m = data_field(data, "mod")?;
    if !m.is_object() {
        return Ok(None);
    }
    Ok(serde_json::from_value(m).ok())
}

pub fn get_mod_files(core: &Core, mod_id: i64) -> Result<Vec<NexusModFile>> {
    let data = gql_request(
        core,
        "query ModFiles($modId: ID!, $gameId: ID!) {
      modFiles(modId: $modId, gameId: $gameId) {
        fileId
        name
        version
        description
        categoryId
        category
        primary
        size
        sizeInBytes
        date
        uri
        totalDownloads
        uniqueDownloads
        groupId
      }
    }",
        json!({ "modId": mod_id, "gameId": GAME_ID }),
    )?;
    let files = data_field(data, "modFiles")?;
    let list = match files {
        Value::Array(a) => a,
        v if !lenient::truthy(&v) => Vec::new(),
        _ => return Err(Error::msg("(data.modFiles || []).map is not a function")),
    };
    Ok(list
        .into_iter()
        .filter(Value::is_object)
        .filter_map(|f| serde_json::from_value::<V2ModFileRaw>(f).ok())
        .map(NexusModFile::from)
        .collect())
}

/// A file inside an upload, as Nexus lists what the uploads hold.
#[derive(Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct UploadedContent {
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    pub mod_id: i64,
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    pub file_id: i64,
    #[serde(deserialize_with = "lenient::string_or_empty")]
    pub file_path: String,
    /// GraphQL BigInt: arrives as a string.
    #[serde(deserialize_with = "lenient::i64_or_zero")]
    pub file_size: i64,
}

/// How many files one `modFileContents` request asks about.
const FILES_PER_REQUEST: usize = 20;

/// Every place in the game's uploads that has one of these files: the name
/// (in any case) and the exact size. An upload is listed some days after it
/// went up (probed 2026-12-23: the last week's weren't yet).
pub fn find_in_uploads(core: &Core, files: &[(String, u64)]) -> Result<Vec<UploadedContent>> {
    let is = |value: Value, op: &str| json!([{ "value": value, "op": op }]);
    let mut found = Vec::new();
    for asked in files.chunks(FILES_PER_REQUEST) {
        let any: Vec<Value> = asked
            .iter()
            .map(|(name, size)| {
                // Only WILDCARD takes a name in any case; a file name has no
                // wildcard of its own.
                json!({ "op": "AND", "fileNameWildcard": is(json!(name), "WILDCARD"), "fileSize": is(json!(size.to_string()), "EQUALS") })
            })
            .collect();
        let filter = json!({ "op": "AND", "gameId": is(json!(GAME_ID), "EQUALS"), "filter": [{ "op": "OR", "filter": any }] });
        let mut offset = 0;
        for _ in 0..MAX_PAGES {
            let data = gql_request(
                core,
                "query UploadContents($filter: ModFileContentSearchFilter, $count: Int, $offset: Int) {
      modFileContents(filter: $filter, count: $count, offset: $offset) {
        totalCount
        nodes { modId fileId filePath fileSize }
      }
    }",
                json!({ "filter": filter, "count": V2_PAGE_SIZE, "offset": offset }),
            )?;
            let page = data_field(data, "modFileContents")?;
            let nodes = page.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
            let total = page.get("totalCount").and_then(Value::as_i64).unwrap_or(0);
            offset += nodes.len() as i64;
            let last = nodes.is_empty() || offset >= total;
            found.extend(nodes.into_iter().filter_map(|n| serde_json::from_value::<UploadedContent>(n).ok()));
            if last {
                break;
            }
        }
    }
    Ok(found)
}

/// Which of these mod pages are public: the files of a hidden or deleted page
/// still come from the calls above.
pub fn public_pages(core: &Core, mod_ids: &[i64]) -> Result<HashSet<i64>> {
    let is = |id: i64| json!([{ "value": id.to_string(), "op": "EQUALS" }]);
    let mut public = HashSet::new();
    for asked in mod_ids.chunks(V2_PAGE_SIZE as usize) {
        // A modId is only taken with the gameId beside it.
        let any: Vec<Value> = asked.iter().map(|&id| json!({ "op": "AND", "gameId": is(GAME_ID), "modId": is(id) })).collect();
        let filter = json!({ "op": "AND", "gameId": is(GAME_ID), "filter": [{ "op": "OR", "filter": any }] });
        let data = gql_request(
            core,
            "query PublicPages($filter: ModsFilter, $count: Int) {
      mods(filter: $filter, count: $count) { nodes { modId } }
    }",
            json!({ "filter": filter, "count": V2_PAGE_SIZE }),
        )?;
        let mods = data_field(data, "mods")?;
        let nodes = mods.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
        public.extend(nodes.iter().filter_map(|n| n.get("modId").and_then(Value::as_i64)));
    }
    Ok(public)
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake V2 endpoint for tests: `modFiles` per mod id.
    use super::*;
    use crate::net::fake::{Reply, Seen};

    /// The raw V2 shape of one file, from its normalized form.
    pub fn raw_file(f: &NexusModFile) -> Value {
        json!({
            "fileId": f.file_id, "name": f.name, "version": f.version, "description": f.description,
            "categoryId": f.category_id, "category": f.category_name, "primary": f.is_primary,
            "size": f.size, "sizeInBytes": f.size_in_bytes.to_string(), "date": f.uploaded_timestamp,
            "uri": f.file_name, "totalDownloads": f.total_downloads, "uniqueDownloads": f.unique_downloads,
            "groupId": f.group_id,
        })
    }

    /// The reply to a V2 call, when `seen` is one (None for other URLs).
    pub fn answer(seen: &Seen, files_of: &dyn Fn(i64) -> Option<Vec<NexusModFile>>) -> Option<Reply> {
        if seen.url != ENDPOINT {
            return None;
        }
        let body = seen.json();
        let query = body["query"].as_str().unwrap_or_default();
        if query.contains("ModFiles") {
            let id = body["variables"]["modId"].as_i64().unwrap_or(0);
            return Some(match files_of(id) {
                Some(files) => Reply::json(&json!({ "data": { "modFiles": files.iter().map(raw_file).collect::<Vec<_>>() } })),
                None => Reply::json_status(503, &json!({ "message": "unavailable" })),
            });
        }
        if query.contains("ModDetail") {
            // No such mod.
            return Some(Reply::json(&json!({ "data": { "mod": null } })));
        }
        Some(Reply::json(&json!({ "data": null })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::net::fake::Reply;
    use crate::net::TransportError;
    use std::sync::Arc;

    fn catalogue(n: i64) -> Vec<Value> {
        (1..=n).map(|i| json!({ "modId": i, "name": format!("Mod {i}") })).collect()
    }

    /// A server that ignores any `count` above its cap, like the real one.
    fn capped(t: &crate::ctx::testing::TestCore, all: Vec<Value>, total: Option<usize>) {
        let total = total.unwrap_or(all.len());
        let all = Arc::new(all);
        t.net.route(move |s| {
            let v = &s.json()["variables"];
            let offset = v["offset"].as_u64().unwrap_or(0) as usize;
            let count = v["count"].as_u64().unwrap_or(0).min(80) as usize;
            let nodes: Vec<Value> = all.iter().skip(offset).take(count).cloned().collect();
            Reply::json(&json!({ "data": { "mods": { "totalCount": total, "nodes": nodes } } }))
        });
    }

    fn offsets(t: &crate::ctx::testing::TestCore) -> Vec<i64> {
        t.net.json_bodies().iter().map(|b| b["variables"]["offset"].as_i64().unwrap()).collect()
    }

    #[test]
    fn walks_every_page_past_the_80_node_cap() {
        let t = test_core();
        capped(&t, catalogue(119), None);
        let page = list_mods(&t, Some("trending")).unwrap();
        assert_eq!(V2_PAGE_SIZE, 80);
        assert_eq!(page.total_count, 119);
        assert_eq!(page.nodes.iter().map(|m| m.mod_id).collect::<Vec<_>>(), (1..=119).collect::<Vec<_>>());
        assert_eq!(offsets(&t), vec![0, 80]);
        assert_eq!(t.net.json_bodies()[0]["variables"]["sort"], json!([{ "endorsements": { "direction": "DESC" } }]));
        let seen = t.net.seen.lock().unwrap();
        assert_eq!(seen[0].0, "POST");
        assert!(seen[0].2.iter().any(|(k, v)| k == "User-Agent" && v == "HZMM/2.0.0"));
    }

    #[test]
    fn one_request_when_everything_fits() {
        let t = test_core();
        capped(&t, catalogue(12), None);
        let page = list_mods(&t, Some("latest_added")).unwrap();
        assert_eq!(page.nodes.len(), 12);
        assert_eq!(t.net.json_bodies().len(), 1);
        assert_eq!(t.net.json_bodies()[0]["variables"]["sort"], json!([{ "createdAt": { "direction": "DESC" } }]));
    }

    #[test]
    fn stops_on_an_empty_page_even_when_total_count_promises_more() {
        let t = test_core();
        capped(&t, catalogue(100), Some(500));
        let page = list_mods(&t, None).unwrap();
        assert_eq!(page.nodes.len(), 100);
        assert_eq!(offsets(&t), vec![0, 80, 100]);
    }

    #[test]
    fn drops_a_node_repeated_across_a_page_boundary() {
        let t = test_core();
        let all = catalogue(90);
        t.net.route(move |s| {
            let offset = s.json()["variables"]["offset"].as_u64().unwrap();
            let nodes: Vec<Value> = if offset == 0 { all[..80].to_vec() } else { all[79..90].to_vec() };
            Reply::json(&json!({ "data": { "mods": { "totalCount": 90, "nodes": nodes } } }))
        });
        let page = list_mods(&t, None).unwrap();
        assert_eq!(page.nodes.iter().map(|m| m.mod_id).collect::<Vec<_>>(), (1..=90).collect::<Vec<_>>());
    }

    #[test]
    fn search_pages_the_same_way_and_keeps_the_keyword_filter() {
        let t = test_core();
        capped(&t, catalogue(85), None);
        let page = search_mods(&t, "camera").unwrap();
        assert_eq!(page.nodes.len(), 85);
        let bodies = t.net.json_bodies();
        assert_eq!(bodies.len(), 2);
        for b in bodies {
            assert_eq!(b["variables"]["filter"]["nameStemmed"], json!({ "value": "camera" }));
            assert_eq!(b["variables"]["sort"], json!([{ "relevance": { "direction": "DESC" } }]));
        }
    }

    #[test]
    fn odd_fields_do_not_lose_the_page() {
        let t = test_core();
        t.net.push(Reply::json(&json!({ "data": { "mods": { "totalCount": "2", "nodes": [
            { "modId": 1, "name": null, "summary": null, "endorsements": "7", "modCategory": null, "adultContent": 0 },
            null,
            { "modId": "2", "name": "Two", "version": 3, "modCategory": { "name": null } },
        ] } } })));
        let page = list_mods(&t, None).unwrap();
        assert_eq!(page.total_count, 2);
        assert_eq!(page.nodes.len(), 2);
        assert_eq!(page.nodes[0].endorsements, 7);
        assert_eq!(page.nodes[0].name, "");
        assert_eq!(page.nodes[1].mod_id, 2);
        assert_eq!(page.nodes[1].version, "3");
    }

    #[test]
    fn files_are_normalized_to_snake_case() {
        let t = test_core();
        t.net.push(Reply::json(&json!({ "data": { "modFiles": [{
            "fileId": 569, "name": "Cam", "version": "5", "description": null, "categoryId": 1, "category": "MAIN",
            "primary": 1, "size": 12, "sizeInBytes": "12288", "date": 1_762_938_900, "uri": "Cam-143-5.zip",
            "totalDownloads": 10, "uniqueDownloads": 9, "groupId": "8036034"
        }] } })));
        let files = get_mod_files(&t, 143).unwrap();
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!((f.file_id, f.category_name.as_str(), f.is_primary, f.size_in_bytes), (569, "MAIN", true, 12288));
        assert_eq!(f.group_id, Some(8036034));
        assert_eq!(f.file_name, "Cam-143-5.zip");
        assert_eq!(f.uploaded_ms(), 1_762_938_900_000.0);
        assert_eq!(f.total_downloads, Some(10));
        let body = &t.net.json_bodies()[0];
        assert_eq!(body["variables"], json!({ "modId": 143, "gameId": 5743 }));

        // No count from Nexus: none, not 0.
        t.net.push(Reply::json(&json!({ "data": { "modFiles": [{ "fileId": 570, "name": "Cam", "totalDownloads": null }] } })));
        assert_eq!(get_mod_files(&t, 143).unwrap()[0].total_downloads, None);
    }

    #[test]
    fn errors_keep_their_messages() {
        let t = test_core();
        t.net.push(Reply::ok(502, "x".repeat(300)));
        let e = get_mod(&t, 1).unwrap_err();
        assert_eq!(e.message, format!("V2 HTTP 502: {}", "x".repeat(200)));
        t.net.push(Reply::ok(200, "<html>"));
        assert!(get_mod(&t, 1).unwrap_err().message.starts_with("V2 parse error: "));
        t.net.push(Reply::json(&json!({ "errors": [{ "message": "Mod not found" }], "data": null })));
        assert_eq!(get_mod(&t, 1).unwrap_err().message, "V2 GraphQL: Mod not found");
        t.net.push(Reply::json(&json!({ "errors": [] })));
        assert_eq!(get_mod(&t, 1).unwrap_err().message, "V2 GraphQL: unknown");
        t.net.push(Reply::Err(TransportError::Timeout));
        assert_eq!(get_mod(&t, 1).unwrap_err().message, "Nexus V2 GraphQL request timed out");
        t.net.push(Reply::json(&json!({ "data": { "mod": null } })));
        assert_eq!(get_mod(&t, 1).unwrap(), None);
        t.net.push(Reply::json(&json!({ "data": { "modFiles": null } })));
        assert!(get_mod_files(&t, 1).unwrap().is_empty());
    }

    #[test]
    fn detail_reads_the_card_and_its_extras() {
        let t = test_core();
        t.net.push(Reply::json(&json!({ "data": { "mod": {
            "modId": 82, "name": "HZMM", "description": "[b]x[/b]", "fileSize": 4096, "endorsements": 3,
            "uploader": { "name": "u", "memberId": 9 }, "modCategory": { "name": "Utilities" }
        } } })));
        let m = get_mod(&t, 82).unwrap().unwrap();
        assert_eq!(m.card.mod_id, 82);
        assert_eq!(m.card.mod_category, Some(crate::types::NamedRef { name: "Utilities".into() }));
        assert_eq!(m.file_size, Some(4096));
        assert_eq!(m.uploader.unwrap().member_id, 9);
        assert_eq!(m.description.as_deref(), Some("[b]x[/b]"));
    }

    #[test]
    fn a_multibyte_body_decodes_whole() {
        // The TS decoded chunk by chunk once; here the body is decoded once.
        let t = test_core();
        t.net.push(Reply::json(&json!({ "data": { "mod": { "modId": 1, "name": "完整繁體中文翻譯" } } })));
        assert_eq!(get_mod(&t, 1).unwrap().unwrap().card.name, "完整繁體中文翻譯");
    }
}
