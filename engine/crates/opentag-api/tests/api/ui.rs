//! The files of the web UI.

use crate::engine::api;

#[tokio::test]
async fn the_ui_is_open_and_has_the_security_headers() {
    let (a, _) = api();
    let index = a.get("/ui/").await;
    assert!(index.header("Content-Type").starts_with("text/html"));
    assert!(index.header("Content-Security-Policy").contains("script-src 'self'"));
    assert_eq!((index.header("X-Frame-Options"), index.header("Cache-Control")), ("DENY", "no-cache"));
    assert!(index.expect(200).as_str().unwrap().contains("<html"));
    for (path, kind) in [("/ui/app.js", "javascript"), ("/ui/app.css", "css"), ("/ui/i18n/en.json", "json")] {
        let file = a.get(path).await;
        assert!(file.header("Content-Type").contains(kind), "{path}");
        file.expect(200);
    }
    a.get("/ui/nope.js").await.expect(404);
    for path in ["/", "/ui"] {
        let to = a.get(path).await;
        assert_eq!((to.status.as_u16(), to.header("Location")), (307, "/ui/"), "{path}");
    }
}
