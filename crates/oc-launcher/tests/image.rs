mod common;

use common::*;
use oc_launcher::client::{ClientTimeouts, SlotClient};
use oc_launcher::image::ImageLoader;
use oc_launcher::wire::{image_url, ImageKind};

fn client_for(server: &FakeServer) -> SlotClient {
    SlotClient::with_timeouts(
        server.path.clone(),
        ClientTimeouts {
            get_ms: 1000,
            mutation_ms: 1000,
            close_ms: 1000,
            image_ms: 1000,
            ws_connect_ms: 1000,
            backoff_base_ms: 20,
            backoff_max_ms: 40,
        },
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn etag_revalidation_and_replacement() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.set_image("steam", "1", "cover", &[1, 2, 3, 4], "image/png", "\"e1\"");
    let loader = ImageLoader::new(client_for(&server));
    let url = image_url("steam", "1", ImageKind::Cover);

    let first = loader.load(&url).await.expect("first");
    assert_eq!(&*first.bytes, &[1, 2, 3, 4]);
    assert_eq!(first.content_type, "image/png");

    let second = loader.load(&url).await.expect("second");
    assert_eq!(&*second.bytes, &[1, 2, 3, 4]);
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].headers.get("if-none-match").map(String::as_str),
        Some("\"e1\""),
        "second load must revalidate with ETag"
    );

    // image changes on the server: ETag no longer matches -> new bytes replace cache
    server.set_image("steam", "1", "cover", &[9, 9], "image/webp", "\"e2\"");
    let third = loader.load(&url).await.expect("third");
    assert_eq!(&*third.bytes, &[9, 9]);
    assert_eq!(third.content_type, "image/webp");
    let reqs = server.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(
        reqs[2].headers.get("if-none-match").map(String::as_str),
        Some("\"e1\"")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cache_is_bounded_by_entries_and_bytes() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    for id in ["1", "2", "3"] {
        server.set_image(
            "steam",
            id,
            "cover",
            &[1, 2, 3, 4],
            "image/png",
            &format!("\"e{id}\""),
        );
    }
    let loader = ImageLoader::with_limits(client_for(&server), 2, 1024);
    let urls: Vec<String> = ["1", "2", "3"]
        .iter()
        .map(|id| image_url("steam", id, ImageKind::Cover))
        .collect();
    for url in &urls {
        loader.load(url).await.expect("load");
    }
    server.clear_requests();
    // 1 was evicted by entry limit: it fetches without If-None-Match
    loader.load(&urls[0]).await.expect("reload 1");
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert!(!reqs[0].headers.contains_key("if-none-match"));
    // 3 was most recent: revalidates with its ETag
    server.clear_requests();
    loader.load(&urls[2]).await.expect("reload 3");
    let reqs = server.requests();
    assert_eq!(
        reqs[0].headers.get("if-none-match").map(String::as_str),
        Some("\"e3\"")
    );

    // byte cap: two 4-byte images do not fit in a 5-byte cache
    let loader = ImageLoader::with_limits(client_for(&server), 10, 5);
    let a = image_url("steam", "1", ImageKind::Wide);
    let b = image_url("steam", "2", ImageKind::Wide);
    server.set_image("steam", "1", "wide", &[1, 2, 3, 4], "image/png", "\"w1\"");
    server.set_image("steam", "2", "wide", &[5, 6, 7, 8], "image/png", "\"w2\"");
    loader.load(&a).await.expect("wide a");
    loader.load(&b).await.expect("wide b");
    server.clear_requests();
    loader.load(&a).await.expect("wide a again");
    let reqs = server.requests();
    assert!(!reqs[0].headers.contains_key("if-none-match"));
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrency_is_bounded_and_parallel() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    for n in 1..=8 {
        server.set_image(
            "steam",
            &n.to_string(),
            "cover",
            &[n as u8; 4],
            "image/png",
            &format!("\"e{n}\""),
        );
    }
    server.set_image_delay(60);
    let loader = ImageLoader::new(client_for(&server));
    let mut handles = Vec::new();
    for n in 1..=8 {
        let loader = loader.clone();
        let url = image_url("steam", &n.to_string(), ImageKind::Cover);
        handles.push(tokio::spawn(async move { loader.load(&url).await }));
    }
    for handle in handles {
        let image = handle.await.unwrap().expect("image");
        assert_eq!(image.content_type, "image/png");
    }
    let max = server.image_max_inflight();
    assert!(max <= 4, "image concurrency exceeded bound: {max}");
    assert!(max >= 2, "image loads should run in parallel, got {max}");
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_and_invalid_images_are_errors_not_blocks() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    let loader = ImageLoader::new(client_for(&server));
    let missing = loader
        .load(&image_url("steam", "404", ImageKind::Cover))
        .await
        .unwrap_err();
    assert_eq!(missing, oc_launcher::client::ImageError::NotFound);
    let invalid = loader.load("not-an-image-url").await.unwrap_err();
    assert_eq!(invalid, oc_launcher::client::ImageError::InvalidId);
    server.raw_override(
        "/games/steam/1/images/cover",
        200,
        b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 2\r\n\r\nha".to_vec(),
    );
    let mut timeouts = client_for(&server).timeouts;
    timeouts.image_ms = 50;
    let loader = ImageLoader::new(SlotClient::with_timeouts(server.path.clone(), timeouts));
    let slow = loader
        .load(&image_url("steam", "1", ImageKind::Cover))
        .await
        .unwrap_err();
    assert_eq!(slow, oc_launcher::client::ImageError::Timeout);
}
