//! Redirects between https and http, against real servers. One test: the
//! authority the client trusts comes from the environment of the process.

mod tls;

use subsonic::Client;
use tls::{Certificates, Server};

#[tokio::test]
async fn a_redirect_never_takes_the_login_from_https_to_http() {
    // SAFETY: the only test of this program, before it starts any thread.
    let certificates = unsafe { Certificates::trusted_by_this_program() };
    let secure = Server::https(&certificates.trusted("secure"));
    let plain = Server::http();
    let client = Client::new(&secure.url("https"), "user", "password");
    client.ping().await.expect("https works");
    assert!(
        client
            .stream_url("s", None, 0)
            .unwrap()
            .as_str()
            .starts_with(&secure.url("https"))
    );

    secure.redirect_to(&plain.url("http"));
    let error = client
        .ping()
        .await
        .err()
        .expect("the redirect was followed");
    assert!(!error.to_string().contains("t="), "{error}");
    assert!(client.ping_fresh().await.is_err());
    assert!(client.cover_art("c", 300).await.is_err());
    assert_eq!(plain.connections(), 0, "{:?}", plain.requests());

    // To another https server, or from http up to https: followed, and the
    // stream, which follows none itself, goes there at once.
    let other = Server::https(&certificates.trusted("other"));
    secure.redirect_to(&other.url("https"));
    client.ping().await.expect("https to https");
    let stream = client.stream_url("s", None, 0).unwrap();
    assert!(stream.as_str().starts_with(&other.url("https")), "{stream}");
    let referer = |head: &String| head.to_ascii_lowercase().contains("referer:");
    assert!(
        !other.requests().iter().any(referer),
        "{:?}",
        other.requests()
    );
    plain.redirect_to(&other.url("https"));
    let client = Client::new(&plain.url("http"), "user", "password");
    client.ping().await.expect("http to https");
    let stream = client.stream_url("s", None, 0).unwrap();
    assert!(stream.as_str().starts_with(&other.url("https")), "{stream}");
    // The account is still the one of the saved address.
    assert_eq!(client.server_key(), format!("user@{}", plain.url("http")));
}
