use crate::{error, server::file};
use axum::{
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use std::{io, path::Path};
use tokio::fs::File;

pub(super) async fn zip(path: &Path, filename: &str, req: Request) -> Response {
    let file = match File::open(path).await {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return error(404, "404 page not found");
        }
        Err(_) => return error(500, "500 Internal Server Error"),
    };
    let Ok(meta) = file.metadata().await else {
        return error(500, "500 Internal Server Error");
    };
    let mut response = file::serve(file, &meta, "application/zip", &req);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\"")
            .parse()
            .unwrap(),
    );
    if response.status() != StatusCode::RANGE_NOT_SATISFIABLE {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if response.status() == StatusCode::PRECONDITION_FAILED {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
    }
    response
}
