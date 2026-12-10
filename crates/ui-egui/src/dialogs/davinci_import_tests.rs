//! The platform answer's fields are read as the platform sends them, an unusable answer is an
//! error rather than an empty gallery (#15: never present a failure as success), and the search
//! narrows the rows and the import alike.

use super::*;

/// The shape the platform answers `POST /api/generated` with, one record.
const PAGE: &str = r#"{
  "code": "0",
  "message": "Success",
  "result": {
    "current": 1,
    "pages": 3,
    "records": [
      {
        "id": 28757,
        "taskCode": "7e1c9b66b67d41c2bdf1b1424d1529d9",
        "generatedType": "IMAGE",
        "title": "123",
        "prompt": "123",
        "imageUrl": "https://medagen-u-apim.aiaazure.biz/medagen/u/api/media/resources/1",
        "fileSize": 210303,
        "gmtCreated": "2026-12-03 16:49:51"
      }
    ]
  }
}"#;

#[test]
fn the_platform_page_yields_its_assets_and_page_count() {
    let page = parse_page(PAGE.as_bytes()).expect("the platform's page parses");
    assert_eq!((page.current, page.pages), (1, 3));
    assert_eq!(page.assets.len(), 1);
    let asset = &page.assets[0];
    assert_eq!(asset.id, 28757);
    assert_eq!(asset.title, "123");
    assert_eq!(asset.created, "2026-12-03 16:49:51");
    assert!(asset.url.starts_with("https://"));
}

/// A record without an image, or without a title, still lists: there is simply nothing to fetch,
/// or the name falls back to the id.
#[test]
fn a_record_without_an_image_is_left_out_and_a_missing_title_uses_the_id() {
    let body = r#"{"code":"0","result":{"current":1,"pages":1,"records":[
        {"id": 7, "title": "", "imageUrl": "https://example.invalid/a.png", "gmtCreated": "2026-01-01 00:00:00"},
        {"id": 8, "title": "no image", "imageUrl": null},
        {"id": 9, "title": "no image either"}
    ]}}"#;
    let page = parse_page(body.as_bytes()).expect("a page with one usable record parses");
    assert_eq!(page.assets.len(), 1);
    assert_eq!(page.assets[0].title, "Generated 7", "a blank title falls back to the id");
}

/// The request asks for what the dialog shows: the given page, newest first, images only.
#[test]
fn the_request_names_the_page_and_the_image_type() {
    let body: serde_json::Value = serde_json::from_str(&body(2)).expect("the request is JSON");
    assert_eq!(body["pageNum"], 2);
    assert_eq!(body["pageSize"], PAGE_SIZE);
    assert_eq!(body["sortedByCreatedTimeDesc"], true);
    assert_eq!(body["generatedType"], "IMAGE");
}

/// The listing is asked for as a bare path on the site's own origin: the reverse proxy picks the
/// backend from the call's `X-Platform-Env` header, so no query field rides on the call to the
/// platform's API.
#[test]
fn the_listing_call_is_a_bare_path_with_no_query() {
    assert!(LIST_PATH.starts_with("/api/"), "the call stays on the site's own origin: {LIST_PATH}");
    assert!(!LIST_PATH.contains('?'), "the call never carries env or anything else: {LIST_PATH}");
}

/// A refusal, a body that is not JSON and an answer without records are errors: none of them may
/// read as an empty gallery.
#[test]
fn an_unusable_answer_is_an_error() {
    for body in [
        r#"{"code":"401","message":"token expired","result":null}"#,
        r#"{"code":"0","message":"Success"}"#,
        r#"{"code":"0","result":{"current":1,"pages":1}}"#,
        "<html>502 Bad Gateway</html>",
        "",
    ] {
        assert!(parse_page(body.as_bytes()).is_err(), "{body} reads as an answer");
    }
    let refusal = parse_page(br#"{"code":"401","message":"token expired"}"#).unwrap_err();
    assert!(refusal.contains("token expired"), "the platform's message is shown: {refusal}");
}

/// An asset with `title`, for the search tests.
fn asset(id: u64, title: &str) -> Asset {
    Asset { id, title: title.to_owned(), url: format!("https://example.invalid/{id}"), created: String::new() }
}

/// The search reads titles loosely: every typed character in order, ignoring case and spaces, so a
/// half-remembered name still finds its row; a query in another order does not.
#[test]
fn the_search_matches_titles_fuzzily() {
    assert!(matches("", "anything"), "an empty search shows every row");
    assert!(matches("img", "Image 3"), "the query's characters appear in order");
    assert!(matches("IMG", "image 3"), "letter case does not matter");
    assert!(matches("i m g", "Image 3"), "spaces typed in the query are ignored");
    assert!(!matches("mgi", "Image 3"), "the order is the query's");
    assert!(!matches("z", "Image 3"), "a character the title lacks rules it out");
}

/// The search shows the rows it finds, and the import takes only rows both shown and picked: a row
/// the search hides is not imported.
#[test]
fn the_search_narrows_the_rows_and_the_import() {
    let assets = vec![asset(1, "Sunset"), asset(2, "Sunrise"), asset(3, "Portrait")];
    let state = State {
        page: AssetPage { assets, current: 1, pages: 1 },
        status: Status::Ready,
        query: "sun".to_owned(),
        ..State::default()
    };
    let rows = matching(&state.query, &state.page.assets);
    let shown_ids: Vec<u64> = rows.iter().map(|at| state.page.assets[*at].id).collect();
    assert_eq!(shown_ids, vec![1, 2]);
    let picked: Vec<String> = picks(&state, &Selection::new(vec![1, 3], None, None)).into_iter().map(|(name, _)| name).collect();
    assert_eq!(picked, vec!["Sunset".to_owned()], "the hidden row is left out of the import");
}
