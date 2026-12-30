//! A site of plain files, asked as a browser does.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use hostrix_functions::{Answer, Site};
use http::{Method, Request};
use http_body_util::{BodyExt as _, Empty, Full};

fn site(files: &[(&str, &str)]) -> (tempfile::TempDir, Arc<Site>) {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), files);
    let site = Arc::new(Site::open(dir.path(), dir.path()).unwrap());
    (dir, site)
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let file = dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

fn nothing() -> Empty<Bytes> {
    Empty::new()
}

async fn ask(site: &Arc<Site>, path: &str, headers: &[(&str, &str)]) -> Answer {
    let mut request = Request::builder().uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Arc::clone(site)
        .answer(request.body(nothing()).unwrap())
        .await
}

fn header<'a>(answer: &'a Answer, name: &str) -> &'a str {
    answer
        .headers()
        .get(name)
        .map_or("", |value| value.to_str().unwrap())
}

/// The status and the text of an answer.
async fn read(answer: Answer) -> (u16, String) {
    let status = answer.status().as_u16();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

const PAGE: &[(&str, &str)] = &[("accept", "text/html,*/*")];

#[tokio::test]
async fn the_addresses_of_a_site_lead_to_its_pages() {
    let (_dir, site) = site(&[
        ("index.html", "home"),
        ("about.html", "about"),
        ("docs/index.html", "docs"),
        ("a b/index.html", "space"),
        ("404.html", "lost"),
        ("empty/x.txt", "x"),
    ]);
    for (path, status, text) in [
        ("/", 200, "home"),
        ("/index.html", 200, "home"),
        ("/about", 200, "about"),
        ("/about.html", 200, "about"),
        ("/docs/", 200, "docs"),
        ("/docs/?page=2", 200, "docs"),
        ("/a%20b/", 200, "space"),
        ("/empty/x.txt", 200, "x"),
        // Never listed.
        ("/empty/", 404, "lost"),
        ("/nothing", 404, "lost"),
        ("/%zz", 404, "lost"),
    ] {
        let answer = read(ask(&site, path, PAGE).await).await;
        assert_eq!(answer, (status, text.to_owned()), "{path}");
    }
    for (path, to) in [
        ("/docs", "/docs/"),
        ("/docs?page=2", "/docs/?page=2"),
        ("/a%20b", "/a%20b/"),
        ("/about/", "/about"),
        // Never another site.
        ("//docs", "/docs/"),
    ] {
        let answer = ask(&site, path, PAGE).await;
        assert_eq!(answer.status(), 307, "{path}");
        assert_eq!(header(&answer, "location"), to, "{path}");
    }
    assert_eq!(
        header(&ask(&site, "/about", &[]).await, "content-type"),
        "text/html; charset=utf-8"
    );
}

#[tokio::test]
async fn an_application_of_one_page_reads_the_address_itself() {
    let (dir, one) = site(&[("index.html", "app"), ("assets/index-DiwrgTda.js", "js")]);
    let deep = ask(&one, "/orders/42", PAGE).await;
    assert_eq!(read(deep).await, (200, "app".to_owned()));
    // A script that is gone is not a page.
    let gone = ask(&one, "/assets/index-Old12345.js", &[("accept", "*/*")]).await;
    assert_eq!(gone.status(), 404);
    // Nor is a file kept private.
    write(dir.path(), &[(".env", "SECRET=1")]);
    let (status, text) = read(ask(&one, "/.env", PAGE).await).await;
    assert_eq!((status, text.contains("SECRET")), (404, false));

    // With other pages, an unknown address is an error.
    let (_dir, many) = site(&[("index.html", "home"), ("blog/one.html", "one")]);
    assert_eq!(ask(&many, "/orders/42", PAGE).await.status(), 404);
}

#[tokio::test]
async fn what_is_not_of_the_site_is_not_shown() {
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), &[("secret.txt", "SECRET")]);
    let (dir, site) = site(&[
        ("index.html", "home"),
        ("about.html", "about"),
        (".env", "SECRET"),
        (".git/config", "SECRET"),
        ("hostrix.toml", "SECRET"),
        ("sub/.env", "SECRET"),
        (".well-known/security.txt", "write to us"),
    ]);
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let up = format!(
        "/..%2f{}/secret.txt",
        outside.path().file_name().unwrap().to_str().unwrap()
    );
    for path in [
        "/.env",
        "/%2eenv",
        "//.env",
        "/.env/",
        "/.git/config",
        "/hostrix.toml",
        "/hostrix.toml/",
        "/sub/.env",
        "/sub/..%2f.env",
        "/link/secret.txt",
        "/%2e%2e/secret.txt",
        "/sub%5c..%5c.env",
        "/index.html%00.txt",
        &up,
    ] {
        let (status, text) = read(ask(&site, path, PAGE).await).await;
        assert_eq!((status, text.contains("SECRET")), (404, false), "{path}");
    }
    let known = ask(&site, "/.well-known/security.txt", &[]).await;
    assert_eq!(known.status(), 200);
}

#[tokio::test]
async fn a_browser_keeps_what_did_not_change() {
    let files = [
        ("index.html", "one"),
        ("assets/index-DiwrgTda.js", "js"),
        ("assets/my-document.js", "js"),
        ("_astro/a.css", "css"),
        ("main-FFKXMKQB.js", "js"),
    ];
    let (_dir, first) = site(&files);
    let answer = ask(&first, "/", &[]).await;
    let mark = header(&answer, "etag").to_owned();
    assert!(header(&answer, "cache-control").contains("max-age=0"));
    assert_eq!(read(answer).await.1, "one");
    let again = ask(&first, "/", &[("if-none-match", &format!("W/{mark}"))]).await;
    assert_eq!(header(&again, "etag"), mark);
    assert_eq!(read(again).await, (304, String::new()));

    // The release before, whatever the date of its files.
    let (_dir, second) = site(&[("index.html", "two")]);
    let changed = ask(&second, "/", &[("if-none-match", &mark)]).await;
    assert_eq!(read(changed).await, (200, "two".to_owned()));

    for (path, year) in [
        ("/assets/index-DiwrgTda.js", true),
        ("/_astro/a.css", true),
        ("/main-FFKXMKQB.js", true),
        ("/assets/my-document.js", false),
    ] {
        let answer = ask(&first, path, &[]).await;
        let kept = header(&answer, "cache-control").contains("immutable");
        assert_eq!(kept, year, "{path}");
    }
}

#[tokio::test]
async fn a_part_of_a_film_is_given() {
    let film = "0123456789".repeat(20_000);
    let (_dir, site) = site(&[("film.mp4", &film)]);
    let whole = ask(&site, "/film.mp4", &[]).await;
    assert_eq!(header(&whole, "accept-ranges"), "bytes");
    assert_eq!(header(&whole, "content-length"), "200000");
    let mark = header(&whole, "etag").to_owned();
    assert_eq!(read(whole).await, (200, film.clone()));

    for (range, said, text) in [
        ("bytes=5-7", "bytes 5-7/200000", "567"),
        ("bytes=199998-", "bytes 199998-199999/200000", "89"),
        ("bytes=199999-999999", "bytes 199999-199999/200000", "9"),
        ("bytes=-3", "bytes 199997-199999/200000", "789"),
    ] {
        let part = ask(&site, "/film.mp4", &[("range", range)]).await;
        assert_eq!(header(&part, "content-range"), said);
        assert_eq!(read(part).await, (206, text.to_owned()), "{range}");
    }
    for range in ["bytes=200000-", "bytes=-0"] {
        let outside = ask(&site, "/film.mp4", &[("range", range)]).await;
        assert_eq!(outside.status(), 416, "{range}");
        assert_eq!(header(&outside, "content-range"), "bytes */200000");
    }
    // Several at once, nonsense, or a part of another film: the whole.
    for asked in [
        &[("range", "bytes=0-1,4-5")][..],
        &[("range", "bytes=9-3")],
        &[("range", "bytes=0-1"), ("if-range", "\"other\"")],
    ] {
        assert_eq!(ask(&site, "/film.mp4", asked).await.status(), 200);
    }
    let same = &[("range", "bytes=0-1"), ("if-range", mark.as_str())];
    assert_eq!(ask(&site, "/film.mp4", same).await.status(), 206);
}

#[tokio::test]
async fn only_what_reads_is_allowed() {
    let (_dir, site) = site(&[("index.html", "home")]);
    let of = |method: Method| {
        let request = Request::builder()
            .method(method)
            .uri("/")
            .body(nothing())
            .unwrap();
        Arc::clone(&site).answer(request)
    };
    let head = of(Method::HEAD).await;
    assert_eq!(header(&head, "content-length"), "4");
    assert_eq!(read(head).await, (200, String::new()));
    let post = of(Method::POST).await;
    assert_eq!(header(&post, "allow"), "GET, HEAD");
    assert_eq!(post.status(), 405);
    assert!(Site::open(Path::new("/nowhere/at/all"), Path::new("/")).is_err());
}

#[tokio::test]
async fn what_a_site_says_of_its_addresses_is_followed() {
    // Another server, that says what it was asked.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = hyper::service::service_fn(|request: Request<_>| async move {
                let (parts, body): (_, hyper::body::Incoming) = request.into_parts();
                let sent = body.collect().await.unwrap().to_bytes();
                let told = parts.headers.contains_key("x-hostrix-email");
                let said = format!(
                    "{} {} {} {told}",
                    parts.method,
                    parts.uri,
                    String::from_utf8_lossy(&sent)
                );
                let answer = http::Response::builder().status(201).header("x-api", "yes");
                Ok::<_, std::convert::Infallible>(
                    answer.body(Full::new(Bytes::from(said))).unwrap(),
                )
            });
            let stream = hyper_util::rt::TokioIo::new(stream);
            let served =
                hyper::server::conn::http1::Builder::new().serve_connection(stream, service);
            tokio::spawn(served);
        }
    });
    let redirects = format!(
        "/old /about 301\n\
         /about /never 301\n\
         /shop/* /about 200\n\
         /gone /lost.html 410\n\
         /api/* http://{there}/v1/:splat 200\n\
         /down/* http://127.0.0.1:1/:splat 200\n"
    );
    let (_dir, site) = site(&[
        ("index.html", "home"),
        ("about.html", "about"),
        ("lost.html", "lost"),
        ("_redirects", &redirects),
        ("_headers", "/*\n  X-Frame-Options: DENY\n"),
        ("vercel.json", "{}"),
    ]);
    let old = ask(&site, "/old/?a=1", PAGE).await;
    assert_eq!(header(&old, "location"), "/about?a=1");
    assert_eq!(header(&old, "cache-control"), "public, max-age=3600");
    assert_eq!(old.status(), 301);
    for (path, status, text) in [
        ("/about", 200, "about"),
        ("/shop/a/b", 200, "about"),
        ("/gone", 410, "lost"),
        ("/_redirects", 404, "Not found.\n"),
        ("/vercel.json", 404, "Not found.\n"),
        ("/api/%2e%2e/admin", 404, "Not found.\n"),
    ] {
        let answer = ask(&site, path, PAGE).await;
        if status == 200 {
            assert_eq!(header(&answer, "x-frame-options"), "DENY");
        }
        assert_eq!(read(answer).await, (status, text.to_owned()), "{path}");
    }
    // What another server answers, whatever is asked of it; who comes in is
    // not its business.
    let told = &[("x-hostrix-email", "ana@example.com"), ("host", "shop.com")];
    let answer = ask(&site, "/api/users?page=2", told).await;
    assert_eq!(header(&answer, "x-api"), "yes");
    let (status, said) = read(answer).await;
    assert_eq!((status, &*said), (201, "GET /v1/users?page=2  false"));
    let post = Request::builder().method(Method::POST).uri("/api/users");
    let post = post.body(Full::new(Bytes::from_static(b"ana"))).unwrap();
    let (_, said) = read(Arc::clone(&site).answer(post).await).await;
    assert_eq!(said, "POST /v1/users ana false");
    assert_eq!(ask(&site, "/down/x", &[]).await.status(), 502);
    let via = "1.1 hostrix-site";
    let around = &[("via", via), ("via", via), ("via", via)];
    assert_eq!(ask(&site, "/api/x", around).await.status(), 508);
}
