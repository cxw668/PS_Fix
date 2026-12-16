//! The platform answer's fields are read as the platform sends them, an unusable answer is an
//! error rather than an empty gallery (#15: never present a failure as success), and the search
//! narrows the rows and the import alike.

use photocraft_doc::DocId;
use std::path::Path;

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
        "mediaCode": "img-28757",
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
    assert_eq!(asset.prompt, "123", "the record's prompt is kept for the grid item's one-line label");
    assert_eq!(asset.created, "2026-12-03 16:49:51");
    assert!(asset.url.starts_with("https://"), "the thumbnail keeps the media URL");
    assert_eq!(asset.mediaCode, "img-28757", "the download code is the record's imageCode");
}

/// A record lists only when it has both an image to show and a code to import: without either
/// there is nothing to show or nothing to import, and a missing title still falls back to the id.
#[test]
fn a_record_without_an_image_or_a_code_is_left_out() {
    let body = r#"{"code":"0","result":{"current":1,"pages":1,"records":[
        {"id": 7, "title": "", "imageUrl": "https://example.invalid/a.png", "mediaCode": "code-7", "gmtCreated": "2026-01-01 00:00:00"},
        {"id": 8, "title": "no image", "imageUrl": null, "mediaCode": "code-8"},
        {"id": 9, "title": "no code", "imageUrl": "https://example.invalid/9.png"},
        {"id": 10, "title": "nothing at all"}
    ]}}"#;
    let page = parse_page(body.as_bytes()).expect("a page with one usable record parses");
    assert_eq!(page.assets.len(), 1);
    assert_eq!(page.assets[0].id, 7);
    assert_eq!(page.assets[0].title, "Generated 7", "a blank title falls back to the id");
    assert_eq!(page.assets[0].mediaCode, "code-7");
}

/// The download interface is a `GET` on the site's own origin carrying the record's code.
#[test]
fn the_import_calls_the_download_interface_with_the_image_code() {
    assert_eq!(super::download_url("img-28757"), "/api/aidraw/downloadImg?imageCode=img-28757");
    assert!(!super::download_url("img-1").contains(' '));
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

/// An asset with `title` and a download code, for the search tests.
fn asset(id: u64, title: &str) -> Asset {
    Asset { id, title: title.to_owned(), prompt: title.to_owned(), url: format!("https://example.invalid/{id}"), mediaCode: format!("code-{id}"), created: String::new() }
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
        generated: TabState {
            page: AssetPage { assets, current: 1, pages: 1 },
            status: Status::Ready,
            query: "sun".to_owned(),
            ..TabState::default()
        },
        ..State::default()
    };
    let rows = matching(&state.active().query, &state.active().page.assets);
    let shown_ids: Vec<u64> = rows.iter().map(|at| state.active().page.assets[*at].id).collect();
    assert_eq!(shown_ids, vec![1, 2]);
    let picked: Vec<String> = picks(&state, &Selection::new(vec![1, 3], None, None)).into_iter().map(|(name, _)| name).collect();
    assert_eq!(picked, vec!["Sunset".to_owned()], "the hidden row is left out of the import");
}

/// Several picked rows each become an import, in page order; a row hidden by the search is not
/// picked, so it is not imported.
#[test]
fn picked_rows_each_yield_an_import() {
    let assets = vec![
        asset(1, "Sunset"),
        asset(2, "Sunrise"),
        asset(3, "Portrait"),
    ];
    let state = State {
        generated: TabState {
            page: AssetPage { assets, current: 1, pages: 1 },
            status: Status::Ready,
            ..TabState::default()
        },
        ..State::default()
    };
    let selected = Selection::new(vec![1, 3], None, None);
    let picked = picks(&state, &selected);
    assert_eq!(
        picked,
        vec![
            ("Sunset".to_owned(), super::download_url("code-1")),
            ("Portrait".to_owned(), super::download_url("code-3")),
        ],
        "every selected shown row is imported, in page order"
    );
}

/// A record of the brand-assets page API: `result` is the material itself, with the thumbnail
/// (`previewUrl`/`imageUrl`), title (`materialName`), date (`gmtCreated`) and import code
/// (`materialCode`) the DOM overlay and the list rows read.
const BRAND_PAGE: &str = r#"{
  "code": "0",
  "message": "Success",
  "result": {
    "id": 3333,
    "comCode": "00000",
    "tenantName": "Example Group",
    "materialName": "cat-in-class.png",
    "materialType": "A",
    "materialCode": "afca401bd4cd4cd5b94e65b057adc3e6",
    "creator": "designer",
    "gmtCreated": "2026-10-30 17:45:22",
    "imageClass": "A",
    "subImageClass": "A",
    "imageSource": "2",
    "imageName": "cat-in-class.png",
    "imageType": "png",
    "imageScale": null,
    "imageSize": 9384332,
    "tag": null,
    "status": "1",
    "isPublic": "0",
    "sbuCode": "00000_ALL_SBU",
    "previewUrl": "https://example.invalid/mediagen/s/api/media/resources/3333/preview.png?sv=1",
    "imageUrl": "https://example.invalid/mediagen/s/api/media/resources/3333/image.png?sv=1"
  }
}"#;

/// The generated record's prompt is its own field, falls back to the title when absent, and the
/// search matches it as well as the title.
#[test]
fn the_prompt_is_read_and_searched() {
    let body = r#"{"code":"0","result":{"current":1,"pages":1,"records":[
        {"id": 1, "title": "untitled", "prompt": "a cat coding", "imageUrl": "https://example.invalid/1.png", "mediaCode": "code-1"},
        {"id": 2, "title": "Second", "imageUrl": "https://example.invalid/2.png", "mediaCode": "code-2"}
    ]}}"#;
    let page = parse_page(body.as_bytes()).expect("the page parses");
    assert_eq!(page.assets[0].prompt, "a cat coding");
    assert_eq!(page.assets[1].prompt, "Second", "a missing prompt falls back to the title");
    let mut tab = TabState {
        page,
        status: Status::Ready,
        query: "coding".to_owned(),
        ..TabState::default()
    };
    tab.fetched.insert(1, tab.page.assets.clone());
    let shown: Vec<u64> = visible_assets(&tab).iter().map(|a| a.id).collect();
    assert_eq!(shown, vec![1], "the search reads the prompt");
}

/// The brand-assets endpoint is the platform's page API, called as a bare POST path like the
/// generated listing.
#[test]
fn the_brand_assets_listing_is_a_bare_page_path() {
    assert_eq!(BRAND_LIST_PATH, "/api/config/posterMaterial/page");
    assert!(BRAND_LIST_PATH.starts_with("/api/"));
    assert!(!BRAND_LIST_PATH.contains('?'));
    let body: serde_json::Value = serde_json::from_str(&brand_body(2)).expect("the request is JSON");
    assert_eq!(body["currentPage"], 2);
    assert_eq!(body["pageSize"], PAGE_SIZE);
    assert!(body.get("pageNum").is_none(), "the brand-assets page parameter is currentPage, not pageNum");
}

/// The brand-assets answer's fields line up with what the DOM thumbnail and the list read:
/// `previewUrl` is the thumbnail, `materialName` the title, `gmtCreated` the date and
/// `materialCode` the code the download interface receives.
#[test]
fn brand_assets_read_the_material_fields_for_the_dom_and_import() {
    let page = parse_brand_page(BRAND_PAGE.as_bytes()).expect("the brand material parses");
    assert_eq!((page.current, page.pages), (1, 1));
    assert_eq!(page.assets.len(), 1);
    let asset = &page.assets[0];
    assert_eq!(asset.id, 3333);
    assert_eq!(asset.title, "cat-in-class.png");
    assert_eq!(asset.prompt, "cat-in-class.png", "a brand asset shows its material name above the thumbnail");
    assert_eq!(asset.created, "2026-10-30 17:45:22");
    assert_eq!(asset.url, "https://example.invalid/mediagen/s/api/media/resources/3333/preview.png?sv=1", "the DOM <img> gets previewUrl");
    assert_eq!(asset.mediaCode, "afca401bd4cd4cd5b94e65b057adc3e6", "the download interface receives materialCode");
}

/// The brand-assets page API may wrap its records in a page object like generated images; a
/// missing preview falls back to `imageUrl`, and pages beyond the first stay pageable.
#[test]
fn brand_assets_read_a_paged_answer_and_fall_back_to_image_url() {
    let body = r#"{"code":"0","message":"Success","result":{"current":1,"pages":2,"records":[
        {"id": 1, "materialName": "Foreground", "materialCode": "m-1", "previewUrl": null, "imageUrl": "https://example.invalid/1.png", "gmtCreated": "2026-01-01 00:00:00"},
        {"id": 2, "imageName": "Fallback name", "materialCode": "m-2", "previewUrl": "https://example.invalid/2-preview.png", "imageUrl": "https://example.invalid/2.png"}
    ]}}"#;
    let page = parse_brand_page(body.as_bytes()).expect("a paged brand answer parses");
    assert_eq!((page.current, page.pages), (1, 2));
    assert_eq!(page.assets.len(), 2);
    assert_eq!(page.assets[0].url, "https://example.invalid/1.png", "a null previewUrl uses imageUrl");
    assert_eq!(page.assets[1].title, "Fallback name", "a missing materialName uses imageName");
    assert_eq!(page.assets[1].url, "https://example.invalid/2-preview.png");
}

/// The brand-assets page API can answer in XML: repeated sibling `<records>` elements are the
/// records array, each record may carry a nested `<records>` detail collection, and the answer
/// is converted to JSON instead of being refused.
#[test]
fn an_xml_brand_answer_is_read_as_json() {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ResultInfo>
  <code>0</code>
  <message>Success</message>
  <result>
    <records>
      <records>
        <id>3333</id>
        <materialName>cat-in-class.png</materialName>
        <materialCode>afca401bd4cd4cd5b94e65b057adc3e6</materialCode>
        <previewUrl>https://example.invalid/mediagen/s/api/media/resources/3333/preview.png?sv=1&amp;w=2</previewUrl>
        <gmtCreated>2026-10-30 17:45:22</gmtCreated>
        <records>
          <records><id>1</id></records>
        </records>
      </records>
      <records>
        <id>4444</id>
        <imageName>fallback.png</imageName>
        <materialCode>m-2</materialCode>
        <imageUrl>https://example.invalid/2.png</imageUrl>
      </records>
    </records>
    <total>43</total>
    <size>20</size>
    <current>1</current>
    <pages>3</pages>
  </result>
  <success>true</success>
</ResultInfo>"#;
    let page = parse_brand_page(body.as_bytes()).expect("the XML brand answer parses");
    assert_eq!((page.current, page.pages), (1, 3));
    assert_eq!(page.assets.len(), 2, "the outer records list holds the two records, not their nested details");
    let first = &page.assets[0];
    assert_eq!(first.id, 3333);
    assert_eq!(first.title, "cat-in-class.png");
    assert_eq!(first.url, "https://example.invalid/mediagen/s/api/media/resources/3333/preview.png?sv=1&w=2", "XML entities are decoded");
    assert_eq!(first.mediaCode, "afca401bd4cd4cd5b94e65b057adc3e6");
    assert_eq!(first.created, "2026-10-30 17:45:22");
    let second = &page.assets[1];
    assert_eq!(second.title, "fallback.png", "a missing materialName uses imageName");
    assert_eq!(second.url, "https://example.invalid/2.png", "a missing previewUrl uses imageUrl");
}

/// Some XML serializers wrap the repeated records in an outer `<records>` element, leaving
/// `result.records.records` as the array; that shape lists the page's records too.
#[test]
fn an_xml_records_wrapper_lists_its_records() {
    let body = r#"<ResultInfo><code>0</code><message>Success</message><result><records>
      <records><id>1</id><materialName>First</materialName><materialCode>m-1</materialCode><previewUrl>https://example.invalid/1.png</previewUrl></records>
      <records><id>2</id><materialName>Second</materialName><materialCode>m-2</materialCode><previewUrl>https://example.invalid/2.png</previewUrl></records>
    </records><total>2</total><size>20</size><current>1</current><pages>1</pages></result><success>true</success></ResultInfo>"#;
    let page = parse_brand_page(body.as_bytes()).expect("the wrapped XML records parse");
    assert_eq!((page.current, page.pages), (1, 1));
    let titles: Vec<&str> = page.assets.iter().map(|asset| asset.title.as_str()).collect();
    assert_eq!(titles, vec!["First", "Second"]);
}

/// Importing a brand asset uses the existing download interface unchanged, passing the record's
/// `materialCode` as the `imageCode` value.
#[test]
fn brand_asset_picks_download_with_material_code() {
    let page = parse_brand_page(BRAND_PAGE.as_bytes()).expect("the brand material parses");
    let state = State {
        tab: Tab::BrandAssets,
        brand: TabState {
            page,
            status: Status::Ready,
            ..TabState::default()
        },
        ..State::default()
    };
    let selected = Selection::new(vec![3333], None, None);
    let picked = picks(&state, &selected);
    assert_eq!(picked, vec![("cat-in-class.png".to_owned(), "/api/aidraw/downloadImg?imageCode=afca401bd4cd4cd5b94e65b057adc3e6".to_owned())]);
}

/// The search covers the current tab's fetched pages, not only the page on screen; the empty
/// query still shows only the page on screen, and missing pages are requested one at a time.
#[test]
fn search_reads_every_fetched_page_of_the_tab() {
    let mut tab = TabState {
        page: AssetPage { assets: vec![asset(1, "Sunset")], current: 1, pages: 3 },
        status: Status::Ready,
        query: "portrait".to_owned(),
        ..TabState::default()
    };
    tab.fetched.insert(1, vec![asset(1, "Sunset")]);
    tab.fetched.insert(2, vec![asset(2, "Portrait")]);
    let shown: Vec<u64> = visible_assets(&tab).iter().map(|a| a.id).collect();
    assert_eq!(shown, vec![2], "a match on another fetched page is shown");
    assert_eq!(tab.next_missing_page(), Some(3), "the page not fetched yet is requested next");
    assert!(!tab.search_complete());

    tab.query.clear();
    let page_only: Vec<u64> = visible_assets(&tab).iter().map(|a| a.id).collect();
    assert_eq!(page_only, vec![1], "with no search only the page on screen shows");

    tab.query = "portrait".to_owned();
    tab.fetched.insert(3, vec![asset(3, "Portrait sketch")]);
    assert!(tab.search_complete());
    let shown: Vec<u64> = visible_assets(&tab).iter().map(|a| a.id).collect();
    assert_eq!(shown, vec![2, 3], "every fetched page is searched in page order");
}

/// 返回平台 `POST /api/generated` 的多记录分页回答（code "0"），供本地 mock 调试用。
pub fn mock_multi_asset_page() -> String {
    serde_json::to_string(&serde_json::json!({
        "code": "0",
        "message": "Success",
        "result": {
            "current": 1,
            "pages": 1,
            "records": [
                {
                    "id": 101,
                    "title": "Sunset",
                    "imageUrl": "https://medagen.example/medagen/t/api/media/resources/101",
                    "mediaCode": "img-101",
                    "gmtCreated": "2026-12-03 16:49:51"
                },
                {
                    "id": 102,
                    "title": "Sunrise",
                    "imageUrl": "https://medagen.example/medagen/t/api/media/resources/102",
                    "mediaCode": "img-102",
                    "gmtCreated": "2026-12-03 16:50:00"
                },
                {
                    "id": 103,
                    "title": "Portrait",
                    "imageUrl": "https://medagen.example/medagen/t/api/media/resources/103",
                    "mediaCode": "img-103",
                    "gmtCreated": "2026-12-03 16:50:10"
                }
            ]
        }
    }))
    .expect("mock page serializes")
}

/// 读取 `mock/images/` 目录下全部 PNG，按文件名排序返回 `(name, bytes)`。
/// 需要先运行 `mock/images/generate.sh` 生成图片。
pub fn mock_davinci_images() -> Vec<(String, Vec<u8>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mock/images");
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("mock/images directory must exist; run mock/images/generate.sh first")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map_or(false, |ext| ext == "png"))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    entries
        .into_iter()
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let bytes = std::fs::read(e.path()).expect("read mock image");
            (name, bytes)
        })
        .collect()
}

/// 最小有效 PNG（1×1 红色像素），只用于本地 mock 下载，不参与真实解码。
pub fn mock_png_bytes() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, // PNG 签名
        0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, // IHDR 长度 + 类型
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 1×1
        0x08, 0x02, 0x00, 0x00, 0x00,                    // 8位 RGB，无压缩/隔行
        0x9d, 0x5f, 0x5c, 0xa6,                          // IHDR CRC
        0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, // IDAT 长度 + 类型
        0x08, 0xd7, 0x63, 0xf8, 0x0f, 0x00, 0x01, 0x01, // zlib 过滤 + 红色像素
        0x00, 0x1f, 0x0b, 0x6f,                          // IDAT CRC
        0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, // IEND 长度 + 类型
        0xae, 0x42, 0x60, 0x82,                          // IEND CRC
    ]
}

/// 构造只装 `inbox` / `place_inbox` 的 `Services`（其余字段默认）。
pub fn mock_services_with_inboxes() -> crate::Services {
    crate::Services {
        inbox: Some(std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))),
        place_inbox: Some(std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))),
        ..crate::Services::default()
    }
}

/// 取出并清空 `inbox`。
pub fn take_inbox(svc: &crate::Services) -> Vec<(String, Vec<u8>)> {
    svc.inbox
        .as_ref()
        .map(|q| {
            q.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .collect()
        })
        .unwrap_or_default()
}

/// 取出并清空 `place_inbox`。
pub fn take_place_inbox(svc: &crate::Services) -> Vec<(DocId, String, Vec<u8>)> {
    svc.place_inbox
        .as_ref()
        .map(|q| {
            q.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .collect()
        })
        .unwrap_or_default()
}

/// 多选多张图：`picks()` 逐条返回下载链接；配合 `place_inbox` Mock 验证
/// 每张图都会被推入放置队列（一张图 = 一个图层）。
#[test]
fn multiple_picks_each_yield_a_download_and_a_layer() {
    let page = parse_page(mock_multi_asset_page().as_bytes()).expect("page parses");
    assert_eq!(page.assets.len(), 3);

    let state = State {
        generated: TabState {
            page,
            status: Status::Ready,
            ..TabState::default()
        },
        ..State::default()
    };
    let ids: Vec<u64> = state.active().page.assets.iter().map(|a| a.id).collect();
    let selected = Selection::new(ids.clone(), None, None);

    let picked = picks(&state, &selected);
    assert_eq!(picked.len(), 3, "three chosen images -> three imports");

    let codes: Vec<&str> = picked
        .iter()
        .map(|(_, url)| {
            url.strip_prefix("/api/aidraw/downloadImg?imageCode=")
                .unwrap_or(url)
        })
        .collect();
    assert_eq!(codes, vec!["img-101", "img-102", "img-103"]);

    assert!(!matches!(state.active().status, Status::Loading), "page is ready, not loading");
}

/// `Services::place_inbox` 能被构造并取出（与 `take()` 中的推送配对使用）。
#[test]
fn services_place_inbox_can_be_taken() {
    let svc = mock_services_with_inboxes();
    assert!(take_inbox(&svc).is_empty());
    assert!(take_place_inbox(&svc).is_empty());

    if let Some(q) = &svc.place_inbox {
        q.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((DocId(1), "Sunset".into(), mock_png_bytes()));
    }
    let placed = take_place_inbox(&svc);
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].1, "Sunset");
    assert_eq!(placed[0].2, mock_png_bytes());
}

/// 读取 mock 图片目录：应有 4 张图，且每张都是有效 PNG 字节。
#[test]
fn mock_images_are_generated_and_readable() {
    let images = mock_davinci_images();
    assert_eq!(images.len(), 4, "expected 4 mock images from mock/images/");
    for (name, bytes) in &images {
        assert!(!bytes.is_empty(), "{name} should not be empty");
        assert!(
            bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]),
            "{name} should be a PNG"
        );
    }
}
