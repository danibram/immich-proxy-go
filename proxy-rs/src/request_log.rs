use axum::{
    body::{Body, Bytes, HttpBody},
    http::{Method, StatusCode},
};
use http_body::{Frame, SizeHint};
use std::{
    io::Write,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};

pub struct RequestLog {
    pub started: Instant,
    pub method: Method,
    pub path: String,
    pub query: String,
    pub remote: String,
    pub user_agent: String,
}

pub struct LoggedBody {
    body: Body,
    record: RequestLog,
    status: StatusCode,
    bytes: u64,
}

impl RequestLog {
    pub fn body(self, status: StatusCode, body: Body) -> Body {
        Body::new(LoggedBody {
            body,
            status,
            record: self,
            bytes: 0,
        })
    }
}

impl HttpBody for LoggedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        if let Poll::Ready(Some(Ok(part))) = &frame
            && let Some(data) = part.data_ref()
        {
            self.bytes += data.len() as u64;
        }
        frame
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
}

#[derive(serde::Serialize)]
struct AccessEntry<'a> {
    bytes: u64,
    duration: f64,
    level: &'static str,
    method: &'a str,
    msg: &'static str,
    path: &'a str,
    query: &'a str,
    remote_addr: &'a str,
    status: u16,
    timestamp: String,
    user_agent: &'a str,
}

impl Drop for LoggedBody {
    fn drop(&mut self) {
        let r = &self.record;
        let entry = AccessEntry {
            bytes: self.bytes,
            duration: r.started.elapsed().as_secs_f64(),
            level: "info",
            method: r.method.as_str(),
            msg: "request",
            path: &r.path,
            query: &r.query,
            remote_addr: &r.remote,
            status: self.status.as_u16(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            user_agent: &r.user_agent,
        };
        let mut line = Vec::with_capacity(256 + r.path.len() + r.query.len() + r.user_agent.len());
        serde_json::to_writer(&mut line, &entry).expect("request log contains valid JSON");
        line.push(b'\n');
        let _ = std::io::stderr().lock().write_all(&line);
    }
}
