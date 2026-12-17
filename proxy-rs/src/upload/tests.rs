use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::State,
    http::HeaderMap,
    routing::{get, post, put},
};
use serde_json::{Value, json};
use std::{fs, sync::Mutex};
use tempfile::{TempDir, tempdir};

use super::*;

const MATCH: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";
const MATCH_B64: &str = "qZk+NkcGgWq6PiVxeFDCbJzQ2J0=";
const MISS: &str = "0000000000000000000000000000000000000000";

fn credentials(key: &str) -> Credentials {
    Credentials::new(
        crate::share::ShareRef::Key(key.into()),
        std::time::Instant::now(),
    )
}

fn first(name: &str, checksum: &str, size: u64) -> Metadata {
    let mut headers = HeaderMap::new();
    headers.insert("x-upload-filename", name.parse().unwrap());
    headers.insert(
        "x-upload-content-type",
        "image/PNG; charset=binary".parse().unwrap(),
    );
    headers.insert("x-upload-checksum", checksum.parse().unwrap());
    Metadata::parse(&headers, size).unwrap()
}

fn start(meta: Metadata) -> Start {
    Start {
        meta,
        link_id: String::new(),
        expiry: Default::default(),
    }
}

fn range(index: u64, total: u64, length: u64) -> Range {
    Range {
        index,
        total,
        length,
    }
}

fn open(dir: &TempDir, ttl: Duration) -> Arc<Spool> {
    Spool::open(dir.path().into(), 2, 8, 2, 1, ttl, DiskQuota::new(16, 0)).unwrap()
}

#[tokio::test]
async fn retries_parallel_chunks_and_sealed_files_have_distinct_owners() {
    let dir = tempdir().unwrap();
    let spool = open(&dir, Duration::from_secs(60));
    let key = session_key(&credentials("share-a"), "upload-id");
    let begin = || {
        spool.begin(
            key.clone(),
            range(0, 5, 2),
            Some(start(first("x.png", "", 5))),
        )
    };
    let write = begin().unwrap();
    assert_eq!(begin().err().unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        write.receive(Body::from("a")).await.err().unwrap().0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    assert!(
        begin()
            .unwrap()
            .receive(Body::from("xx"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        begin()
            .unwrap()
            .receive(Body::from("ab"))
            .await
            .unwrap()
            .is_none()
    );
    let last = spool.begin(key.clone(), range(2, 5, 1), None).unwrap();
    let middle = spool.begin(key.clone(), range(1, 5, 2), None).unwrap();
    assert!(last.receive(Body::from("e")).await.unwrap().is_none());
    let old_rewrite = begin().unwrap();
    let mut sealed = middle.receive(Body::from("cd")).await.unwrap().unwrap();
    assert_eq!(begin().err().unwrap().0, StatusCode::CONFLICT);
    spool.abort(&key);
    tokio::time::timeout(Duration::from_secs(1), sealed.cancelled())
        .await
        .unwrap();
    assert!(
        begin()
            .unwrap()
            .receive(Body::from("zz"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        old_rewrite.receive(Body::from("yy")).await.err().unwrap().0,
        StatusCode::NOT_FOUND
    );
    spool.abort(&key);
    assert_eq!(fs::read(sealed.session.chunk(0)).unwrap(), b"ab");
    assert_eq!(fs::read(sealed.session.chunk(1)).unwrap(), b"cd");
    assert_eq!(fs::read(sealed.session.chunk(2)).unwrap(), b"e");
    drop(sealed);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn checksums_and_disk_sizes_are_checked_before_forwarding() {
    let dir = tempdir().unwrap();
    let spool = open(&dir, Duration::from_secs(60));
    for checksum in [MATCH, MATCH_B64, MISS] {
        let key = session_key(&credentials("share"), "upload-id");
        spool
            .begin(
                key.clone(),
                range(0, 3, 2),
                Some(start(first("x.png", checksum, 3))),
            )
            .unwrap()
            .receive(Body::from("ab"))
            .await
            .unwrap();
        let session = spool
            .begin(key, range(1, 3, 1), None)
            .unwrap()
            .receive(Body::from("c"))
            .await
            .unwrap()
            .unwrap();
        let verdict = forward::verify(&session.session, false).await;
        if checksum == MISS {
            assert_eq!(verdict.unwrap_err().0, StatusCode::UNPROCESSABLE_ENTITY);
        } else {
            verdict.unwrap();
        }
        fs::write(session.session.chunk(1), []).unwrap();
        assert_eq!(
            forward::verify(&session.session, false)
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
        session.finish(StatusCode::BAD_REQUEST);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn expiry_and_abort_release_slots_and_scopes() {
    let dir = tempdir().unwrap();
    let spool = open(&dir, Duration::from_millis(10));
    let key = session_key(&credentials("same-name"), "upload-id");
    let other = Key {
        share: crate::share::ShareRef::Slug("same-name".into()),
        ..key.clone()
    };
    let make = |k| spool.begin(k, range(0, 4, 2), Some(start(first("x.png", "", 4))));
    make(key.clone())
        .unwrap()
        .receive(Body::from("ab"))
        .await
        .unwrap();
    let continuation = |k| spool.begin(k, range(1, 4, 2), None);
    assert_eq!(
        continuation(other.clone()).err().unwrap().0,
        StatusCode::NOT_FOUND
    );
    let mut second = key.clone();
    second.id = "second-id".into();
    assert_eq!(
        make(second.clone()).err().unwrap().0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let write = make(other.clone()).unwrap();
    assert_eq!(
        make(session_key(&credentials("third"), "upload-id"))
            .err()
            .unwrap()
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    spool.abort(&other);
    assert_eq!(
        write.receive(Body::from("ab")).await.err().unwrap().0,
        StatusCode::NOT_FOUND
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    spool.sweep();
    assert_eq!(continuation(key).err().unwrap().0, StatusCode::NOT_FOUND);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    drop(make(second).unwrap());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn sealed_session_counts_against_disk_budget_until_forward_finishes() {
    let dir = tempdir().unwrap();
    let spool = Spool::open(
        dir.path().into(),
        2,
        2,
        1,
        1,
        Duration::from_secs(60),
        DiskQuota::new(16, 0),
    )
    .unwrap();
    let make = || {
        spool.begin(
            session_key(&credentials("s"), "upload-id"),
            range(0, 2, 2),
            Some(start(first("x.png", "", 2))),
        )
    };
    let sealed = make()
        .unwrap()
        .receive(Body::from("ab"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(make().err().unwrap().0, StatusCode::CONFLICT);
    drop(sealed);
    drop(make().unwrap());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn startup_preserves_foreign_directories_and_clears_previous_uploads() {
    let root = tempdir().unwrap();
    let stale = root
        .path()
        .join("1234567890abcdef-upload-id-abcdef1234567890");
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("0.chunk"), b"abcd").unwrap();
    let foreign = root.path().join("photos");
    fs::create_dir(&foreign).unwrap();
    let open = || {
        Spool::open(
            root.path().into(),
            2,
            8,
            1,
            1,
            Duration::from_secs(60),
            DiskQuota::new(16, 0),
        )
    };
    assert!(open().is_err());
    assert!(foreign.is_dir() && stale.is_dir());
    fs::remove_dir(foreign).unwrap();
    fs::write(stale.join("photo.png"), b"keep").unwrap();
    assert!(open().is_err());
    assert_eq!(fs::read(stale.join("photo.png")).unwrap(), b"keep");
    fs::remove_file(stale.join("photo.png")).unwrap();
    drop(open().unwrap());
    assert!(!stale.exists());
}

#[test]
fn headers_validate_sizes_and_normalize_media_metadata() {
    let mut headers = HeaderMap::new();
    for (input, status) in [
        ("bytes */3", 400),
        ("bytes 0-3/3", 400),
        ("bytes 1-2/3", 400),
        ("bytes 0-0/3", 400),
        ("bytes 0-1/9", 413),
        ("bytes 0-9223372036854775807/1", 400),
    ] {
        headers.insert("content-range", input.parse().unwrap());
        assert_eq!(
            Range::parse(&headers, 2, 8).err().unwrap().0.as_u16(),
            status
        );
    }
    headers.insert("content-range", "bytes 2-2/3".parse().unwrap());
    headers.insert("content-length", "2".parse().unwrap());
    assert_eq!(Range::parse(&headers, 2, 8).err().unwrap().0.as_u16(), 400);
    let meta = first(r"C:\some\file.png", MATCH_B64, 3);
    assert_eq!(meta.name, "file.png");
    assert_eq!(meta.mime, "image/png");
    assert!(chrono::DateTime::parse_from_rfc3339(&meta.created).is_ok());
    assert!(!valid_id("x") && valid_id("A_B-c123"));
}

#[test]
fn encoded_filenames_are_decoded_once_before_validation() {
    let mut headers = HeaderMap::new();
    headers.insert("x-upload-content-type", "video/mp4".parse().unwrap());
    headers.insert("x-upload-filename", "100%20.mp4".parse().unwrap());
    assert_eq!(Metadata::parse(&headers, 3).unwrap().name, "100%20.mp4");
    headers.insert(
        "x-upload-filename-utf8",
        "folder%2Fma%C3%B1ana%20%F0%9F%8C%85%2520.mp4"
            .parse()
            .unwrap(),
    );
    assert_eq!(
        Metadata::parse(&headers, 3).unwrap().name,
        "mañana 🌅%20.mp4"
    );
    for invalid in ["%FF", "%00.jpg", "%2E%2E", "a%0Ab.jpg"] {
        headers.insert("x-upload-filename-utf8", invalid.parse().unwrap());
        assert_eq!(
            Metadata::parse(&headers, 3).err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[derive(Default)]
struct Immich {
    uploads: Mutex<Vec<(HeaderMap, Bytes)>>,
    album_adds: Mutex<Vec<Value>>,
    version_three: bool,
    probing: tokio::sync::Notify,
}

async fn link(headers: HeaderMap) -> Json<Value> {
    let share = header(&headers, "x-immich-share-key");
    let mut link =
        json!({"type":"ALBUM", "allowUpload":share != "readonly", "album":{"id":"fixture-album"}});
    if share == "expired" {
        link["expiresAt"] = "2020-01-01T00:00:00Z".into();
    }
    Json(link)
}

async fn asset(State(mock): State<Arc<Immich>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, 3 * MIB as usize).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match header(&parts.headers, "x-immich-share-key") {
        "duplicate" => {
            return Json(json!({"status":"duplicate","id":"existing-id"})).into_response();
        }
        "upstream-error" => return (StatusCode::SERVICE_UNAVAILABLE, "try later").into_response(),
        _ => {}
    }
    mock.uploads.lock().unwrap().push((parts.headers, bytes));
    (
        StatusCode::CREATED,
        [("x-fixture", "yes")],
        Json(json!({"id":"asset-id"})),
    )
        .into_response()
}

async fn fixture(version_three: bool) -> (App, Arc<Immich>, TempDir) {
    let mock = Arc::new(Immich {
        version_three,
        ..Default::default()
    });
    let server = Router::new()
        .route("/api/shared-links/me", get(link))
        .route(
            "/api/shared-links/login",
            post(
                |State(m): State<Arc<Immich>>, headers: HeaderMap| async move {
                    match header(&headers, "x-immich-share-key") {
                        "probe-fail" => return StatusCode::SERVICE_UNAVAILABLE,
                        "probe-blocked" => {
                            m.probing.notify_one();
                            std::future::pending::<()>().await;
                        }
                        _ => (),
                    }
                    if m.version_three {
                        StatusCode::UNAUTHORIZED
                    } else {
                        StatusCode::NOT_FOUND
                    }
                },
            ),
        )
        .route(
            "/api/albums/fixture-album/assets",
            put(
                |State(m): State<Arc<Immich>>, Json(add): Json<Value>| async move {
                    m.album_adds.lock().unwrap().push(add);
                    StatusCode::OK
                },
            ),
        )
        .route("/api/assets", post(asset))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dirs = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.immich.url = format!("http://{}", listener.local_addr().unwrap());
    cfg.security.upload_spool_dir = dirs.path().to_str().unwrap().into();
    cfg.security.max_upload_size = 1;
    cfg.security.upload_chunk_size = 1;
    let app = crate::AppState::new(cfg, dirs.path().into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    (app, mock, dirs)
}

fn request(data: impl Into<Body>) -> Request {
    Request::new(data.into())
}

#[tokio::test]
async fn rejects_large_declared_upload_before_contacting_immich() {
    let (app, mock, _dir) = fixture(true).await;
    let mut req = request(Body::empty());
    req.headers_mut().insert("content-length", (MIB + 1).into());
    let res = direct(app, credentials("probe-fail"), req).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(mock.uploads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn direct_relays_bytes_without_a_client_checksum_and_only_adds_v2_album_assets() {
    for version_three in [true, false] {
        let (app, mock, _dir) = fixture(version_three).await;
        let mut req = request("abc");
        req.headers_mut()
            .insert("content-type", "image/png".parse().unwrap());
        req.headers_mut()
            .insert("x-immich-checksum", MATCH.parse().unwrap());
        let res = direct(app.clone(), credentials("public"), req).await;
        assert_eq!(res.status(), StatusCode::CREATED);
        assert!(!res.headers().contains_key("x-fixture"));
        assert_eq!(mock.uploads.lock().unwrap()[0].1.as_ref(), b"abc");
        assert!(
            !mock.uploads.lock().unwrap()[0]
                .0
                .contains_key("x-immich-checksum")
        );
        let adds = mock.album_adds.lock().unwrap();
        if version_three {
            assert!(adds.is_empty());
        } else {
            assert_eq!(&*adds, &[json!({"ids":["asset-id"]})]);
        }
    }
}

fn chunk_request(bytes: &'static str, content_range: &str, checksum: &str) -> Request {
    let mut req = request(bytes);
    for (name, value) in [
        ("content-range", content_range),
        ("x-upload-id", "upload-id"),
        ("x-upload-filename", "../file.png"),
        ("x-upload-content-type", "image/png"),
        ("x-upload-checksum", checksum),
    ] {
        req.headers_mut().insert(name, value.parse().unwrap());
    }
    req
}

#[tokio::test]
async fn chunk_handler_verifies_and_forwards_multipart_with_file_metadata() {
    let (app, mock, dir) = fixture(true).await;
    for (checksum, status) in [(MATCH_B64, 201), (MISS, 422)] {
        let res = chunk(
            app.clone(),
            credentials("public"),
            chunk_request("abc", "bytes 0-2/3", checksum),
        )
        .await;
        assert_eq!(res.status().as_u16(), status);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 1);
    let (headers, bytes) = &uploads[0];
    assert!(!headers.contains_key("x-immich-checksum"));
    let payload = std::str::from_utf8(bytes).unwrap();
    assert!(payload.contains("filename=\"file.png\"") && payload.contains("\r\n\r\nabc\r\n"));
    for field in [
        "deviceId",
        "deviceAssetId",
        "fileCreatedAt",
        "fileModifiedAt",
    ] {
        assert!(payload.contains(&format!("name=\"{field}\"")));
    }
}

#[tokio::test]
async fn rejected_uploads_do_not_reach_the_asset_endpoint() {
    let (app, mock, dir) = fixture(true).await;
    for (key, status) in [("readonly", 403), ("expired", 410)] {
        assert_eq!(
            direct(app.clone(), credentials(key), request(""))
                .await
                .status()
                .as_u16(),
            status
        );
        assert_eq!(
            chunk(
                app.clone(),
                credentials(key),
                chunk_request("abc", "bytes 0-2/3", "")
            )
            .await
            .status()
            .as_u16(),
            status
        );
        assert_eq!(
            abort(app.clone(), credentials(key), "upload-id")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let mut req = request(vec![0u8; 1 + MIB as usize]);
    req.headers_mut()
        .insert("content-type", "video/mp4".parse().unwrap());
    assert_eq!(
        direct(app.clone(), credentials("public"), req)
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        direct(app.clone(), credentials("readonly"), request(""))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        direct(app, credentials("public"), request(""))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(mock.uploads.lock().unwrap().is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn public_routes_resume_and_abort_multipart_uploads() {
    let (app, mock, dir) = fixture(true).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, crate::server::router(app))
            .await
            .unwrap()
    });

    let mut defaults = HeaderMap::new();
    defaults.insert("sec-fetch-site", "same-origin".parse().unwrap());
    defaults.insert("sec-fetch-dest", "empty".parse().unwrap());
    let client = reqwest::Client::builder()
        .no_proxy()
        .default_headers(defaults)
        .build()
        .unwrap();
    let first = Bytes::from(vec![b'a'; MIB as usize]);
    let first_range = format!("bytes 0-{}/{}", MIB - 1, MIB + 1);
    let last_range = format!("bytes {0}-{0}/{1}", MIB, MIB + 1);
    for prefix in ["share", "s"] {
        let url = format!("{base}/{prefix}/public/api/upload");
        let start = || {
            client
                .post(&url)
                .header("x-upload-id", "upload-id")
                .header("content-range", &first_range)
                .header("x-upload-filename", "fixture.png")
                .header("x-upload-content-type", "image/png")
                .body(first.clone())
                .send()
        };
        let finish = || {
            client
                .post(&url)
                .header("x-upload-id", "upload-id")
                .header("content-range", &last_range)
                .body("z")
                .send()
        };
        assert_eq!(start().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(
            client
                .delete(format!("{url}/upload-id"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(finish().await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(start().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(start().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(finish().await.unwrap().status(), StatusCode::CREATED);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    assert_eq!(uploads[0].0["x-immich-share-key"], "public");
    assert_eq!(uploads[1].0["x-immich-share-slug"], "public");
    for (_, body) in uploads.iter() {
        let start = body.windows(4).position(|s| s == b"\r\n\r\n").unwrap() + 4;
        assert_eq!(&body[start..start + first.len()], &first[..]);
        assert_eq!(body[start + first.len()], b'z');
    }
}

#[tokio::test]
async fn disabled_spool_returns_404_before_link_resolution() {
    let dir = tempdir().unwrap();
    let mut config = Config::default();
    config.security.chunked_upload_enabled = false;
    config.security.upload_spool_dir = dir.path().to_str().unwrap().into();
    config.immich.url = "http://127.0.0.1:0".into();
    let app = crate::AppState::new(config, dir.path().into()).unwrap();
    assert!(!app.uploads.available());
    assert_eq!(
        abort(app.clone(), credentials("public"), "upload-id")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        chunk(app, credentials("public"), request(""))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn retry_accepts_identical_bytes_with_no_room_for_another_chunk() {
    let dir = tempdir().unwrap();
    let spool = Spool::open(
        dir.path().into(),
        2,
        3,
        1,
        1,
        Duration::from_secs(60),
        DiskQuota::new(16, 0),
    )
    .unwrap();
    let key = session_key(&credentials("s"), "upload-id");
    let begin = || {
        spool.begin(
            key.clone(),
            range(0, 3, 2),
            Some(start(first("x.png", "", 3))),
        )
    };
    begin().unwrap().receive(Body::from("ab")).await.unwrap();
    assert!(
        begin()
            .unwrap()
            .receive(Body::from("ab"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        begin()
            .unwrap()
            .receive(Body::from("zz"))
            .await
            .err()
            .unwrap()
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let sealed = spool
        .begin(key, range(1, 3, 1), None)
        .unwrap()
        .receive(Body::from("c"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(sealed.session.chunk(0)).unwrap(), b"ab");
}

#[tokio::test]
async fn complete_relays_duplicate_and_error_responses_and_cleans_the_spool() {
    let (app, mock, dir) = fixture(false).await;
    for (key, status) in [
        ("duplicate", StatusCode::OK),
        ("upstream-error", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = chunk(
            app.clone(),
            credentials(key),
            chunk_request("abc", "bytes 0-2/3", MATCH),
        )
        .await;
        assert_eq!(response.status(), status);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        if key == "duplicate" {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"status":"duplicate"})
            );
        } else {
            assert_eq!(&body[..], b"Failed to upload asset\n");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    assert!(mock.album_adds.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failed_forward_retains_the_original_session_and_disk_charge_until_retry_or_abort() {
    let dir = tempdir().unwrap();
    let quota = DiskQuota::new(5, 0);
    let spool = Spool::open(
        dir.path().into(),
        2,
        4,
        2,
        2,
        Duration::from_secs(60),
        quota.clone(),
    )
    .unwrap();
    let key = session_key(&credentials("album"), "upload-id");
    let retry = || spool.begin(key.clone(), range(1, 3, 1), None);
    let competing_zip = quota.limited(4).reserve(dir.path(), 2).unwrap();
    spool
        .begin(
            key.clone(),
            range(0, 3, 2),
            Some(start(first("photo.png", "", 3))),
        )
        .unwrap()
        .receive(Body::from("ab"))
        .await
        .unwrap();
    let send = retry()
        .unwrap()
        .receive(Body::from("c"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry().err().unwrap().0, StatusCode::CONFLICT);
    send.finish(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(quota.used(), 5);
    assert!(quota.reserve(dir.path(), 1).is_err());
    let again = retry()
        .unwrap()
        .receive(Body::from("c"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(again.session.chunk(0)).unwrap(), b"ab");
    drop(again);
    assert_eq!(quota.used(), 5);
    drop(competing_zip);
    assert_eq!(quota.used(), 3);
    spool.abort(&key);
    assert_eq!(quota.used(), 0);
    assert!(retry().is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn album_capability_failure_and_abort_stop_the_forward_before_uploading() {
    let (app, mock, dir) = fixture(true).await;
    let mut req = request("abc");
    req.headers_mut()
        .insert("content-type", "image/png".parse().unwrap());
    assert_eq!(
        direct(app.clone(), credentials("probe-fail"), req)
            .await
            .status(),
        502
    );
    let send = tokio::spawn(chunk(
        app.clone(),
        credentials("probe-blocked"),
        chunk_request("abc", "bytes 0-2/3", MATCH),
    ));
    tokio::time::timeout(Duration::from_secs(2), mock.probing.notified())
        .await
        .unwrap();
    let result = abort(app, credentials("probe-blocked"), "upload-id").await;
    assert_eq!(result.status(), 204);
    let response = tokio::time::timeout(Duration::from_secs(2), send)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), 404);
    assert!(mock.uploads.lock().unwrap().is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn shared_writable_spool_disables_chunked_uploads() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o770)).unwrap();
    let mut config = Config::default();
    config.security.upload_spool_dir = dir.path().to_str().unwrap().into();
    assert!(!Store::new(&config, DiskQuota::new(MIB, 0)).available());
}

#[tokio::test]
async fn strict_uploads_reject_inconsistent_media_before_forwarding() {
    let (mut app, mock, dir) = fixture(true).await;
    Arc::get_mut(&mut app)
        .unwrap()
        .config
        .security
        .validate_upload_content = true;
    let gif = "GIF89a";
    let raw = |data: &'static str| {
        let mut req = request(data);
        req.headers_mut()
            .insert("content-type", "image/gif".parse().unwrap());
        req
    };
    let form = |data: &str, extra: &str| {
        let mut req = request(format!(
            "--part\r\nContent-Disposition: form-data; name=\"assetData\"; filename=\"a.gif\"\r\nContent-Type: image/gif\r\n\r\n{data}\r\n{extra}--part\r\nContent-Disposition: form-data; name=\"deviceId\"\r\n\r\nweb\r\n--part--\r\n"
        ));
        req.headers_mut().insert(
            "content-type",
            "multipart/form-data; boundary=part".parse().unwrap(),
        );
        req
    };
    for req in [raw("not media"), form("not media", "")] {
        let res = direct(app.clone(), credentials("public"), req).await;
        assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let repeated = "--part\r\nContent-Disposition: form-data; name=\"assetData\"; filename=\"b.gif\"\r\nContent-Type: image/gif\r\n\r\nGIF89a\r\n";
    assert_eq!(
        direct(app.clone(), credentials("public"), form(gif, repeated))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let res = chunk(
        app.clone(),
        credentials("public"),
        chunk_request(gif, "bytes 0-5/6", ""),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(mock.uploads.lock().unwrap().is_empty());
    assert_eq!(app.uploads.quota.used(), 0);
    for req in [raw(gif), form(gif, "")] {
        let res = direct(app.clone(), credentials("public"), req).await;
        assert_eq!(res.status(), StatusCode::CREATED);
    }
    let mut req = chunk_request(gif, "bytes 0-5/6", "");
    req.headers_mut()
        .insert("x-upload-content-type", "image/gif".parse().unwrap());
    req.headers_mut()
        .insert("x-upload-filename", "a.gif".parse().unwrap());
    assert_eq!(
        chunk(app.clone(), credentials("public"), req)
            .await
            .status(),
        StatusCode::CREATED
    );
    let uploads = mock.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 3);
    assert_eq!(uploads[0].1.as_ref(), gif.as_bytes());
    assert!(
        std::str::from_utf8(&uploads[1].1)
            .unwrap()
            .contains("\r\n\r\nGIF89a\r\n")
    );
    assert_eq!(app.uploads.quota.used(), 0);
}
