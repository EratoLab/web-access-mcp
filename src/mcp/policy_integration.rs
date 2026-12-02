//! Exercise the real network clients against a loopback-only fixture.
//! Set LIGHTPANDA to the binary path when running the ignored Lightpanda test.
use super::*;
use crate::{
    browser::{BrowserEngine, LaunchOptions},
    tools::get_page_as_markdown::GetPageAsMarkdownParams,
};
use axum::{
    Router,
    response::{Html, Redirect},
    routing::get,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

async fn fixture() -> (String, OutboundPolicy, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let allowed_hits = Arc::new(AtomicUsize::new(0));
    let denied_hits = Arc::new(AtomicUsize::new(0));
    let allowed = allowed_hits.clone();
    let denied = denied_hits.clone();
    let denied_url = format!("http://127.0.0.1:{port}/denied");
    let page = format!(
        r#"<html><script src="/allowed"></script><script src="{denied_url}"></script><body>Fixture content</body></html>"#
    );
    let router = Router::new()
        .route("/page", get(move || async { Html(page) }))
        .route(
            "/redirect",
            get(move || async move { Redirect::temporary(&denied_url) }),
        )
        .route(
            "/allowed",
            get(move || async move {
                allowed.fetch_add(1, Ordering::SeqCst);
                "/* fixture */"
            }),
        )
        .route(
            "/denied",
            get(move || async move {
                denied.fetch_add(1, Ordering::SeqCst);
                ""
            }),
        );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let policy = OutboundPolicy::new(&[format!("localhost:{port}")], vec![], true).unwrap();
    (
        format!("http://localhost:{port}"),
        policy,
        allowed_hits,
        denied_hits,
    )
}

#[tokio::test]
async fn download_checks_each_redirect_destination() {
    let (base, policy, allowed, denied) = fixture().await;
    tokio::task::spawn_blocking(move || {
        retrieve_file::download_file(format!("{base}/allowed").parse().unwrap(), &policy).unwrap();
        let result =
            retrieve_file::download_file(format!("{base}/redirect").parse().unwrap(), &policy);
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("blocked by outbound policy")
        );
    })
    .await
    .unwrap();
    assert_eq!(allowed.load(Ordering::SeqCst), 1);
    assert_eq!(denied.load(Ordering::SeqCst), 0);
}

async fn browser_checks_subresources(engine: BrowserEngine) {
    let (base, policy, allowed, denied) = fixture().await;
    tokio::task::spawn_blocking(move || {
        let options = LaunchOptions {
            browser_engine: engine,
            ..Default::default()
        };
        let server = BrowserServer::with_options(options)
            .unwrap()
            .with_outbound_policy(policy);
        let params = GetPageAsMarkdownParams {
            url: format!("{base}/page"),
            ..Default::default()
        };
        let result = server
            .browser_get_page_as_markdown(Parameters(params))
            .unwrap();
        assert!(format!("{:?}", result.content).contains("Fixture content"));
    })
    .await
    .unwrap();
    assert_eq!(allowed.load(Ordering::SeqCst), 1);
    assert_eq!(denied.load(Ordering::SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires installed Chrome and loopback sockets"]
async fn chrome_checks_subresources() {
    browser_checks_subresources(BrowserEngine::Chrome).await
}

#[tokio::test]
#[ignore = "requires installed Lightpanda and loopback sockets"]
async fn lightpanda_checks_subresources() {
    browser_checks_subresources(BrowserEngine::Lightpanda).await
}
