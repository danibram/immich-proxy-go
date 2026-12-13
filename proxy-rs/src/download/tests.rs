use super::*;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use futures_util::TryStreamExt;
use serde_json::json;
use std::{
    io::{Cursor, Read},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    time::{sleep, timeout},
};
use zip::ZipArchive;

const ONE: &str = "00000000-0000-0000-0000-000000000001";
const TWO: &str = "00000000-0000-0000-0000-000000000002";
const OTHER: &str = "00000000-0000-0000-0000-000000000003";

fn credentials(key: &str) -> Credentials {
    Credentials::new(
        crate::share::ShareRef::Slug(key.into()),
        std::time::Instant::now(),
    )
}

fn request(data: impl Into<Body>) -> Request {
    Request::new(data.into())
}

fn selection(ids: &[&str]) -> Request {
    request(json!({"assetIds":ids}).to_string())
}

async fn body(response: Response) -> Bytes {
    to_bytes(response.into_body(), 1024 * 1024).await.unwrap()
}

async fn json_body(response: Response) -> Value {
    assert_eq!(response.status(), 200);
    serde_json::from_slice(&body(response).await).unwrap()
}

async fn fixture(router: Router, quality: &str, enabled: bool) -> App {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.immich.url = format!("http://{}", listener.local_addr().unwrap());
    cfg.options.allow_download = enabled;
    cfg.options.max_download_quality = quality.into();
    cfg.security.chunked_upload_enabled = false;
    cfg.security.max_concurrent_download_jobs = 1;
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    crate::AppState::new(cfg, Default::default()).unwrap()
}

async fn start(app: &App, ids: &[&str]) -> String {
    let res = create(app.clone(), credentials("album"), selection(ids)).await;
    json_body(res).await["jobId"].as_str().unwrap().to_owned()
}

async fn until(app: &App, id: &str, condition: impl Fn(&Value) -> bool) -> Value {
    timeout(Duration::from_secs(5), async {
        loop {
            let value = json_body(status(app.clone(), credentials("album"), id).await).await;
            if condition(&value) {
                return value;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("job did not reach expected state")
}

#[tokio::test]
async fn album_job_reports_progress_and_serves_every_entry_in_order() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let video_gate = Arc::new(Semaphore::new(0));
    let router = Router::new()
        .route(
            "/api/shared-links/me",
            get(|| async {
                Json(json!({"type":"ALBUM","allowDownload":true,"album":{"id":"photos"}}))
            }),
        )
        .route(
            "/api/albums/photos",
            get(|| async {
                Json(json!({"albumName":"May/June","assets":[
                    {"id":ONE,"type":"IMAGE","originalFileName":"sun.heic"},
                    {"id":TWO,"type":"VIDEO","originalFileName":"sun.jpg"}
                ]}))
            }),
        )
        .route(
            "/api/assets/{id}/thumbnail",
            get({
                let attempts = attempts.clone();
                move |Path(id): Path<String>,
                      Query(q): Query<HashMap<String, String>>,
                      headers: HeaderMap| {
                    let attempts = attempts.clone();
                    async move {
                        assert_eq!(id, ONE);
                        assert_eq!(headers["x-immich-share-slug"], "album");
                        assert_eq!((&q["slug"][..], &q["size"][..]), ("album", "preview"));
                        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            return StatusCode::BAD_GATEWAY.into_response();
                        }
                        (
                            [("content-type", "image/jpeg")],
                            b"resized image".as_slice(),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/api/assets/{id}/original",
            get({
                let gate = video_gate.clone();
                move |Path(id): Path<String>| {
                    let gate = gate.clone();
                    async move {
                        assert_eq!(id, TWO);
                        gate.acquire().await.unwrap().forget();
                        b"original video".as_slice()
                    }
                }
            }),
        );
    let app = fixture(router, "preview", true).await;
    let id = start(&app, &[TWO, ONE]).await;
    let snapshot = until(&app, &id, |s| s["progress"] == 1).await;
    assert_eq!(snapshot["total"], 2);
    assert_eq!(snapshot["status"], "processing");
    assert_eq!(
        file(app.clone(), credentials("album"), request(""), &id)
            .await
            .status(),
        409
    );
    assert_eq!(
        create(app.clone(), credentials("album"), selection(&[ONE, TWO]))
            .await
            .status(),
        429
    );
    for other in [
        credentials("other"),
        Credentials::new(
            crate::share::ShareRef::Key("album".into()),
            std::time::Instant::now(),
        ),
    ] {
        assert_eq!(status(app.clone(), other.clone(), &id).await.status(), 404);
        assert_eq!(
            file(app.clone(), other, request(""), &id).await.status(),
            404
        );
    }
    video_gate.add_permits(1);
    let ready = until(&app, &id, |s| s["status"] == "ready").await;
    assert_eq!(
        ready,
        json!({"status":"ready","progress":2,"total":2,"id":id,"filename":"May_June.zip"})
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let res = file(app.clone(), credentials("album"), request(""), &id).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "application/zip");
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"May_June.zip\""
    );
    assert_eq!(res.headers()["cache-control"], "no-store");
    let bytes = body(res).await;
    let mut zip = ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(zip.len(), 2);
    for (i, (name, data)) in [
        ("sun.jpg", "original video"),
        ("sun_2.jpg", "resized image"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut entry = zip.by_index(i).unwrap();
        assert_eq!(entry.name(), name);
        assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
        let mut actual = String::new();
        entry.read_to_string(&mut actual).unwrap();
        assert_eq!(actual, data);
    }
    let req = Request::builder()
        .header("range", "bytes=1-7")
        .body(Body::empty())
        .unwrap();
    let partial = file(app.clone(), credentials("album"), req, &id).await;
    assert_eq!(partial.status(), 206);
    assert_eq!(
        partial.headers()["content-range"],
        format!("bytes 1-7/{}", bytes.len())
    );
    assert_eq!(body(partial).await[..], bytes[1..8]);
}

#[tokio::test]
async fn permanent_and_exhausted_transient_errors_leave_no_downloadable_file() {
    for (failure, expected) in [
        (StatusCode::NOT_FOUND, 1),
        (StatusCode::SERVICE_UNAVAILABLE, 3),
    ] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route(
                "/api/shared-links/me",
                get(|| async {
                    Json(json!({"allowDownload":true,"assets":[{"id":ONE},{"id":TWO}]}))
                }),
            )
            .route(
                "/api/assets/{id}/original",
                get({
                    let attempts = attempts.clone();
                    move |Path(id): Path<String>| {
                        let attempts = attempts.clone();
                        async move {
                            if id == ONE {
                                return "one".into_response();
                            }
                            attempts.fetch_add(1, Ordering::SeqCst);
                            failure.into_response()
                        }
                    }
                }),
            );
        let app = fixture(router, "original", true).await;
        let id = start(&app, &[ONE, TWO]).await;
        let failed = until(&app, &id, |s| s["status"] == "failed").await;
        assert_eq!(failed["error"], "Could not prepare every requested file");
        assert_eq!(attempts.load(Ordering::SeqCst), expected);
        assert_eq!(
            file(app.clone(), credentials("album"), request(""), &id)
                .await
                .status(),
            409
        );
        assert!(app.downloads.reserve().is_ok());
    }
}

#[tokio::test]
async fn create_checks_permissions_expiration_and_the_whole_selection() {
    for (enabled, allow, expiry, code, message) in [
        (false, true, Value::Null, 403, "Downloads are disabled"),
        (
            true,
            false,
            Value::Null,
            403,
            "Downloads are disabled for this share",
        ),
        (
            true,
            true,
            json!("2000-01-01T00:00:00Z"),
            410,
            "Shared link has expired",
        ),
        (
            true,
            true,
            Value::Null,
            400,
            "One or more requested assets are unavailable",
        ),
    ] {
        let data = json!({"allowDownload":allow,"expiresAt":expiry,"assets":[{"id":ONE},{"id":TWO,"isTrashed":true}]});
        let router = Router::new().route(
            "/api/shared-links/me",
            get(move || {
                let data = data.clone();
                async move { Json(data) }
            }),
        );
        let app = fixture(router, "original", enabled).await;
        for id in [TWO, OTHER] {
            let res = create(app.clone(), credentials("album"), selection(&[ONE, id])).await;
            assert_eq!(res.status(), code);
            assert_eq!(body(res).await, format!("{message}\n"));
        }
    }
}

#[test]
fn validates_request_ids_before_contacting_upstream() {
    let repeated = json!({"assetIds":[ONE, ONE]}).to_string();
    assert_eq!(
        requested_ids(repeated.as_bytes()).unwrap_err(),
        "Duplicate asset ID"
    );
    for (data, error) in [
        ("{", "Invalid request body"),
        (r#"{"assetIds":[1,2]}"#, "Invalid request body"),
        ("null", "At least 2 assets required for bulk download"),
        (
            r#"{"assetIds":null}"#,
            "At least 2 assets required for bulk download",
        ),
        (r#"{"assetIds":["one","two"]}"#, "Invalid asset ID format"),
    ] {
        assert_eq!(requested_ids(data.as_bytes()).unwrap_err(), error);
    }
}

#[test]
fn password_owned_jobs_require_the_same_password_for_progress_and_delivery() {
    let jobs = Jobs::new(1, DiskQuota::new(1024, 0), 512);
    let access = crate::share::ShareAccess::default();
    let visitor = |password: &str| {
        let headers = HeaderMap::from_iter([(
            http::HeaderName::from_static("x-immich-share-password"),
            password.parse().unwrap(),
        )]);
        access
            .sessions
            .resolve(crate::share::ShareRef::Slug("album".into()), &headers)
            .0
    };
    let id = jobs
        .create(
            &visitor("first"),
            "link".into(),
            "photos.zip".into(),
            vec![ONE.into(), TWO.into()],
            LinkExpiry::default(),
        )
        .unwrap();
    assert!(jobs.progress(&id, &visitor("first")).is_ok());
    assert!(jobs.for_delivery(&id, &visitor("first")).is_ok());
    for visitor in [visitor("second"), credentials("album")] {
        assert_eq!(jobs.progress(&id, &visitor).unwrap_err().0, 404);
        assert_eq!(jobs.for_delivery(&id, &visitor).err().unwrap().0, 404);
    }
}

#[test]
fn local_progress_respects_the_share_deadline() {
    let jobs = Jobs::new(1, DiskQuota::new(1024, 0), 512);
    let owner = credentials("album");
    let job = jobs
        .create(
            &owner,
            String::new(),
            "album.zip".into(),
            vec![ONE.into(), TWO.into()],
            LinkExpiry(Some(chrono::Utc::now().fixed_offset())),
        )
        .unwrap();
    assert_eq!(jobs.progress(&job, &owner).unwrap_err().0, 410);
}

#[tokio::test]
async fn retention_releases_the_completed_zip_and_keeps_failed_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = Jobs::new(1, DiskQuota::new(1024, 0), 512);
    let owner = credentials("album");
    let ready = jobs
        .create(
            &owner,
            String::new(),
            "a.zip".into(),
            vec![ONE.into(), TWO.into()],
            LinkExpiry::default(),
        )
        .unwrap();
    let zip = tempfile::NamedTempFile::new_in(&dir)
        .unwrap()
        .into_temp_path();
    let path = zip.to_path_buf();
    jobs.finish(
        ready.clone(),
        Ok(archive::Archive {
            path: zip,
            reservation: jobs.quota.reserve(&path, 8).unwrap(),
        }),
        Duration::ZERO,
    );
    let failed = jobs
        .create(
            &owner,
            String::new(),
            "b.zip".into(),
            vec![ONE.into(), TWO.into()],
            LinkExpiry::default(),
        )
        .unwrap();
    jobs.finish(
        failed.clone(),
        Err("Failed to prepare download"),
        Duration::from_secs(60),
    );
    timeout(Duration::from_secs(2), async {
        while jobs.for_delivery(&ready, &owner).is_ok() {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    assert!(!path.exists());
    assert_eq!(jobs.quota.used(), 0);
    let failed_status = jobs.for_delivery(&failed, &owner).unwrap().status(&failed);
    assert_eq!(failed_status["status"], "failed");
    assert_eq!(failed_status["error"], "Failed to prepare download");
    assert_eq!(
        jobs.for_delivery("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", &owner)
            .err()
            .unwrap()
            .0,
        400
    );
}

#[test]
fn filenames_use_headers_or_mime() {
    use names::*;
    assert_eq!(archive_name("... "), "immich-download.zip");
    assert_eq!(sanitize("../../etc/passwd"), "_.._etc_passwd");
    assert_eq!(sanitize(&format!("{}á", "a".repeat(99))).len(), 99);
    assert_eq!(
        entry_name(
            ONE,
            "",
            "",
            false,
            "image/jpeg",
            r#"inline; filename="p;a.jpg""#
        ),
        "p;a.jpg"
    );
    assert_eq!(
        entry_name(
            ONE,
            "",
            "",
            false,
            "",
            "attachment; filename=x; filename*=UTF-8''%C3%B1.png"
        ),
        "ñ.png"
    );
    assert_eq!(
        entry_name(ONE, "photo.heic", "", true, "image/png; charset=utf-8", ""),
        "photo.png"
    );
    assert_eq!(
        entry_name(ONE, "", "video/webm", false, "", "invalid"),
        format!("{ONE}.webm")
    );
}

#[tokio::test]
async fn retries_interrupted_stream_and_discards_its_partial_bytes() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/api/shared-links/me",
            get(|| async { Json(json!({"allowDownload":true,"assets":[{"id":ONE},{"id":TWO}]})) }),
        )
        .route(
            "/api/assets/{id}/original",
            get({
                let attempts = attempts.clone();
                move |Path(id): Path<String>| {
                    let attempts = attempts.clone();
                    async move {
                        if id == ONE && attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            let stream = futures_util::stream::unfold(0, |step| async move {
                                match step {
                                    0 => Some((Ok(Bytes::from_static(b"partial bytes")), 1)),
                                    1 => {
                                        sleep(Duration::from_millis(5)).await;
                                        Some((Err(std::io::ErrorKind::ConnectionReset), 2))
                                    }
                                    _ => None,
                                }
                            })
                            .map_err(std::io::Error::from);
                            return Response::new(Body::from_stream(stream));
                        }
                        ([(axum::http::header::CONTENT_TYPE, "image/png")], id).into_response()
                    }
                }
            }),
        );
    let app = fixture(router, "original", true).await;
    let id = start(&app, &[ONE, TWO]).await;
    until(&app, &id, |job| job["status"] == "ready").await;
    let bytes = body(file(app, credentials("album"), request(""), &id).await).await;
    let mut zip = ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut actual = String::new();
    zip.by_name(&format!("{ONE}.png"))
        .unwrap()
        .read_to_string(&mut actual)
        .unwrap();
    assert_eq!(actual, ONE);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn file_handles_multirange_resume_head_and_conditional_requests() {
    let source = b"abcdefghij";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.zip");
    std::fs::write(&path, source).unwrap();
    let res = serve::zip(&path, "a.zip", request("")).await;
    let modified = res.headers()["last-modified"].clone();
    assert_eq!(body(res).await[..], source[..]);
    let req = Request::builder()
        .header("range", "bytes=0-1,-3")
        .body(Body::empty())
        .unwrap();
    let res = serve::zip(&path, "a.zip", req).await;
    assert_eq!(res.status(), 206);
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("multipart/byteranges; boundary=")
    );
    let length = res.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let bytes = body(res).await;
    assert_eq!(bytes.len(), length);
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("bytes 0-1/10") && text.contains("\r\n\r\nab\r\n"));
    assert!(text.contains("bytes 7-9/10") && text.contains("\r\n\r\nhij\r\n"));
    let req = Request::builder()
        .method("HEAD")
        .header("range", "bytes=2-")
        .header("if-range", &modified)
        .body(Body::empty())
        .unwrap();
    let res = serve::zip(&path, "a.zip", req).await;
    assert_eq!(res.status(), 206);
    assert_eq!(res.headers()["content-length"], "8");
    assert!(body(res).await.is_empty());
    let req = Request::builder()
        .header("if-modified-since", modified)
        .body(Body::empty())
        .unwrap();
    assert_eq!(serve::zip(&path, "a.zip", req).await.status(), 304);
    let req = Request::builder()
        .header("range", "bytes=10-")
        .body(Body::empty())
        .unwrap();
    let res = serve::zip(&path, "a.zip", req).await;
    assert_eq!(res.status(), 416);
    assert_eq!(res.headers()["content-range"], "bytes */10");
}

#[tokio::test]
async fn key_and_slug_downloads_use_v3_album_timeline() {
    let upstream = Router::new()
        .route(
            "/api/shared-links/me",
            get(|| async {
                Json(json!({"type":"ALBUM","allowDownload":true,"album":{"id":"photos"}}))
            }),
        )
        .route(
            "/api/albums/photos",
            get(|| async { Json(json!({"albumName":"photos","assetCount":2})) }),
        )
        .route(
            "/api/timeline/buckets",
            get(|| async { Json(json!([{"timeBucket":"2025-01-01"}])) }),
        )
        .route(
            "/api/timeline/bucket",
            get(|| async { Json(json!({"id":[ONE,TWO],"isImage":[true,false]})) }),
        )
        .route(
            "/api/assets/{id}/original",
            get(|Path(id): Path<String>, headers: HeaderMap| async move {
                let name = match (
                    headers.get("x-immich-share-key"),
                    headers.get("x-immich-share-slug"),
                ) {
                    (Some(key), None) if key == "long" => "key",
                    (None, Some(slug)) if slug == "short" => "slug",
                    _ => return StatusCode::UNAUTHORIZED.into_response(),
                };
                (
                    [(
                        "content-disposition",
                        format!("inline; filename=\"{name}-{id}.jpg\""),
                    )],
                    id,
                )
                    .into_response()
            }),
        );
    let app = fixture(upstream, "original", true).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, crate::server::router(app))
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (prefix, kind) in [("share/long", "key"), ("s/short", "slug")] {
        let base = format!("http://{address}/{prefix}/api");
        let created: Value = client
            .post(format!("{base}/assets/download"))
            .json(&json!({"assetIds":[TWO,ONE]}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let status_url = format!(
            "{base}/download/jobs/{}",
            created["jobId"].as_str().unwrap()
        );
        timeout(Duration::from_secs(5), async {
            loop {
                let job: Value = client
                    .get(&status_url)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if job["status"] == "ready" {
                    break;
                }
                assert_eq!(job["status"], "processing");
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let bytes = client
            .get(format!("{status_url}/file"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 2);
        for (index, id) in [TWO, ONE].into_iter().enumerate() {
            let mut item = zip.by_index(index).unwrap();
            assert_eq!(item.name(), format!("{kind}-{id}.jpg"));
            let mut data = String::new();
            item.read_to_string(&mut data).unwrap();
            assert_eq!(data, id);
        }
    }
}

#[tokio::test]
async fn repeated_and_presuffixed_names_preserve_every_member_by_index() {
    const FOUR: &str = "00000000-0000-0000-0000-000000000004";
    let upstream = Router::new()
        .route(
            "/api/shared-links/me",
            get(|| async {
                Json(json!({"allowDownload":true, "assets":[
                    {"id":ONE, "originalFileName":"sun.jpg"},
                    {"id":TWO, "originalFileName":"sun.jpg"},
                    {"id":OTHER, "originalFileName":"sun.jpg"},
                    {"id":FOUR, "originalFileName":"sun_2.jpg"}
                ]}))
            }),
        )
        .route(
            "/api/assets/{id}/original",
            get(|Path(id): Path<String>| async move { id }),
        );
    let app = fixture(upstream, "original", true).await;
    for (ids, expected_names) in [
        (
            [ONE, TWO, OTHER, FOUR],
            ["sun.jpg", "sun_2.jpg", "sun_2.jpg", "sun_2_3.jpg"],
        ),
        (
            [FOUR, ONE, TWO, OTHER],
            ["sun_2.jpg", "sun.jpg", "sun_2.jpg", "sun_2.jpg"],
        ),
    ] {
        let id = start(&app, &ids).await;
        let terminal = until(&app, &id, |job| job["status"] != "processing").await;
        assert_eq!(terminal["status"], "ready");
        assert_eq!(terminal["progress"], ids.len());
        let res = file(app.clone(), credentials("album"), request(""), &id).await;
        assert_eq!(res.status(), 200);
        let bytes = body(res).await;
        let zip = rawzip::ZipArchive::from_slice(&bytes[..]).unwrap();
        let mut entries = zip.entries();
        for (index, asset_id) in ids.iter().enumerate() {
            let item = entries.next_entry().unwrap().unwrap();
            assert_eq!(
                item.file_path().as_bytes(),
                expected_names[index].as_bytes()
            );
            assert_eq!(item.compression_method(), rawzip::CompressionMethod::STORE);
            let member = zip.get_entry(item.wayfinder()).unwrap();
            let mut original = Vec::new();
            member
                .verifying_reader(member.data())
                .read_to_end(&mut original)
                .unwrap();
            assert_eq!(original, asset_id.as_bytes(), "entry {index}");
        }
        assert!(entries.next_entry().unwrap().is_none());
    }
}

#[tokio::test]
async fn public_api_rechecks_permissions_after_preparing_an_archive() {
    use axum::routing::post;
    use std::sync::RwLock;

    let public = json!({
        "id":"first", "type":"ALBUM", "allowDownload":true,
        "album":{"id":"photos","assets":[{"id":ONE},{"id":TWO}]}
    });
    let link = Arc::new(RwLock::new(public.clone()));
    let members = Arc::new(RwLock::new(Some(json!({"assets":[{"id":ONE},{"id":TWO}]}))));
    let password = Arc::new(RwLock::new(String::new()));
    let upstream = Router::new()
        .route(
            "/api/shared-links/login",
            post({
                let password = password.clone();
                move |Json(body): Json<Value>| {
                    let matches =
                        body["password"].as_str() == Some(password.read().unwrap().as_str());
                    async move {
                        if matches {
                            (
                                StatusCode::CREATED,
                                [("set-cookie", "immich_shared_link_token=session")],
                            )
                                .into_response()
                        } else {
                            StatusCode::UNAUTHORIZED.into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/api/shared-links/me",
            get({
                let link = link.clone();
                let password = password.clone();
                move |headers: HeaderMap| {
                    let allowed = password.read().unwrap().is_empty()
                        || headers
                            .get("cookie")
                            .is_some_and(|v| v == "immich_shared_link_token=session");
                    let current = link.read().unwrap().clone();
                    async move {
                        if !allowed {
                            StatusCode::UNAUTHORIZED.into_response()
                        } else if current.is_null() {
                            StatusCode::NOT_FOUND.into_response()
                        } else {
                            Json(current).into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/api/albums/photos",
            get({
                let members = members.clone();
                move || {
                    let album = members.read().unwrap().clone();
                    async move {
                        album.map_or_else(
                            || StatusCode::SERVICE_UNAVAILABLE.into_response(),
                            |a| Json(a).into_response(),
                        )
                    }
                }
            }),
        )
        .route(
            "/api/assets/{id}/original",
            get(|| async { "original photo" }),
        )
        .route("/api/assets/{id}/thumbnail", get(|| async { "thumbnail" }))
        .route("/api/assets/{id}/video/playback", get(|| async { "video" }));
    let app = fixture(upstream, "original", true).await;
    let id = start(&app, &[ONE, TWO]).await;
    until(&app, &id, |job| job["status"] == "ready").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/s/album", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, crate::server::router(app))
            .await
            .unwrap()
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let job = format!("{base}/api/download/jobs/{id}");
    let file = format!("{job}/file");
    let thumb = format!("{base}/api/assets/{ONE}/thumbnail.jpg");
    let video = format!("{base}/api/assets/{TWO}/video/playback");
    let get = |url: &str| client.get(url).header("range", "bytes=0-4");

    assert_eq!(get(&file).send().await.unwrap().status(), 206);
    assert_eq!(get(&thumb).send().await.unwrap().status(), 200);
    let cover = client.get(format!("{base}/raw")).send().await.unwrap();
    assert_eq!(cover.status(), 200);
    assert!(
        cover.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store")
    );

    for (state, expected) in [
        (json!({"assets":[{"id":ONE}]}), 404),
        (
            json!({"assets":[{"id":ONE},{"id":TWO,"isTrashed":true}]}),
            404,
        ),
        (Value::Null, 502),
    ] {
        *members.write().unwrap() = (!state.is_null()).then_some(state);
        let response = get(&file).send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert!(!response.headers().contains_key("content-disposition"));
        assert_eq!(get(&job).send().await.unwrap().status(), 200);
    }
    *members.write().unwrap() = Some(json!({"assets":[{"id":ONE},{"id":TWO}]}));
    for (field, value, expected) in [
        ("allowDownload", json!(false), 403),
        ("expiresAt", json!("2000-01-01T00:00:00Z"), 410),
        ("id", json!("different-link-with-same-slug"), 404),
    ] {
        let mut current = public.clone();
        current[field] = value;
        *link.write().unwrap() = current;
        assert_eq!(get(&file).send().await.unwrap().status(), expected);
        if field == "expiresAt" {
            let original = format!("{base}/api/assets/{ONE}/original");
            assert_eq!(get(&original).send().await.unwrap().status(), 410);
        }
    }
    *link.write().unwrap() = public;
    *password.write().unwrap() = "first-password".into();
    let access = format!("{base}/api/shared-links/me?accessOnly=1");
    assert_eq!(get(&access).send().await.unwrap().status(), 401);
    let login = client
        .post(format!("{base}/api/shared-links/me/password"))
        .json(&json!({"password":"first-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let cookie = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    for url in [&thumb, &video, &file] {
        assert_eq!(get(url).send().await.unwrap().status(), 401);
        assert!(
            get(url)
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }
    *password.write().unwrap() = "new-password".into();
    assert_eq!(
        get(&access)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for url in [&thumb, &video, &file] {
        assert_eq!(
            get(url)
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    *password.write().unwrap() = String::new();
    *link.write().unwrap() = Value::Null;
    assert_eq!(get(&access).send().await.unwrap().status(), 404);
    for url in [&thumb, &video, &file] {
        assert_eq!(get(url).send().await.unwrap().status(), 404);
    }
}

#[tokio::test]
async fn zip_charges_staging_output_and_open_responses_against_storage_limits() {
    let upstream = || {
        Router::new()
            .route(
                "/api/shared-links/me",
                get(|| async {
                    Json(json!({"allowDownload":true, "assets":[{"id":ONE},{"id":TWO}]}))
                }),
            )
            .route(
                "/api/assets/{id}/original",
                get(|| async {
                    let bytes =
                        futures_util::stream::iter([Ok::<_, std::io::Error>("abc"), Ok("def")]);
                    Body::from_stream(bytes)
                }),
            )
    };
    for (total, zip_limit) in [(11, 1024), (23, 1024), (1024, 12)] {
        let mut app = fixture(upstream(), "original", true).await;
        let quota = DiskQuota::new(total, 0);
        Arc::get_mut(&mut app).unwrap().downloads = Jobs::new(1, quota.clone(), zip_limit);
        let id = start(&app, &[ONE, TWO]).await;
        until(&app, &id, |job| job["status"] == "failed").await;
        assert_eq!(quota.used(), 0);
    }
    let app = fixture(upstream(), "original", true).await;
    let quota = app.downloads.quota.clone();
    let id = start(&app, &[ONE, TWO]).await;
    until(&app, &id, |job| job["status"] == "ready").await;
    let response = file(app, credentials("album"), request(""), &id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let len = response.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(quota.used(), len);
    drop(response);
    assert_eq!(quota.used(), 0);
}

#[tokio::test]
async fn an_open_original_holds_a_slot_for_the_same_immich_link_until_cancelled() {
    let router = Router::new()
        .route(
            "/api/shared-links/me",
            get(|| async {
                Json(json!({"id":"shared-id", "type":"INDIVIDUAL","allowDownload":true}))
            }),
        )
        .route("/api/assets/{id}/original", get(|| async { "file" }));
    let mut app = fixture(router, "original", true).await;
    Arc::get_mut(&mut app).unwrap().transfers = crate::transfer::TransferPolicy::new(1);
    let response = original(app.clone(), credentials("album"), ONE).await;
    assert_eq!(response.status(), 200);
    let blocked = create(app.clone(), credentials("alias"), selection(&[ONE, TWO])).await;
    assert_eq!(blocked.status(), 429);
    drop(response);
    assert_eq!(original(app, credentials("alias"), ONE).await.status(), 200);
}
