//! Finding the server and trusting its certificate, against real servers:
//! what the client sends is read from their logs.

mod tls;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

use subsonic::{Client, Error, Login, Refused, Trust, find_server, saved_server};
use tls::{Certificates, Server};

/// Every test starts here, before it makes a client.
static CERTIFICATES: LazyLock<Certificates> = LazyLock::new(|| {
    // SAFETY: the other tests wait for this value before they go on.
    unsafe { Certificates::trusted_by_this_program() }
});

fn refused<T>(result: subsonic::Result<T>) -> Refused {
    match result {
        Err(Error::Certificate(refused)) => *refused,
        Err(error) => panic!("another error: {error}"),
        Ok(_) => panic!("the certificate was accepted"),
    }
}

fn client(server: &Server, trust: &Trust) -> Client {
    Client::with_trust(&server.url("https"), "user", "password", trust)
}

#[tokio::test]
async fn nothing_goes_out_before_the_certificate_is_accepted() {
    let certificate = CERTIFICATES.self_signed("home");
    let server = Server::https(&certificate);
    let trust = Trust::default();
    let asked = refused(find_server(&server.address(), &trust).await);
    assert_eq!(asked.address, server.url("https"));
    assert_eq!(asked.certificate, certificate.der);
    assert_eq!(asked.expired, None);
    refused(client(&server, &trust).ping().await);
    assert!(server.connections() >= 2);
    assert_eq!(server.requests(), Vec::<String>::new());

    trust.accept(&asked.address, asked.certificate);
    let found = find_server(&server.address(), &trust).await.unwrap();
    assert_eq!(found.address, server.url("https"));
    assert!(!server.got_a_login(), "{:?}", server.requests());
    client(&server, &trust).ping().await.unwrap();
    assert!(server.got_a_login());
}

#[tokio::test]
async fn another_certificate_is_refused_by_the_clients_in_use() {
    let first = CERTIFICATES.self_signed("first");
    let server = Server::https(&first);
    let trust = Trust::default();
    trust.accept(&server.url("https"), first.der.clone());
    let client = client(&server, &trust);
    client.ping().await.unwrap();
    let before = server.requests().len();

    let second = CERTIFICATES.self_signed("second");
    server.set_certificate(&second);
    assert_eq!(refused(client.ping().await).certificate, second.der);
    refused(client.ping_fresh().await);
    refused(client.cover_art("c", 300).await);
    assert_eq!(server.requests().len(), before);

    // Accepted, it works for the same client; the first no longer does.
    trust.accept(&server.url("https"), second.der.clone());
    client.ping().await.unwrap();
    server.set_certificate(&first);
    refused(client.ping().await);
}

#[tokio::test]
async fn a_certificate_is_accepted_at_one_address_only() {
    let certificate = CERTIFICATES.self_signed("two-ports");
    let (one, other) = (Server::https(&certificate), Server::https(&certificate));
    let trust = Trust::default();
    trust.accept(&one.url("https"), certificate.der);
    client(&one, &trust).ping().await.unwrap();
    refused(client(&other, &trust).ping().await);
    // Nor does the server take the login there by a redirect.
    one.redirect_to(&other.url("https"));
    let error = client(&one, &trust).ping().await.err().unwrap();
    assert!(matches!(error, Error::NotSecure(_)), "{error}");
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn an_expired_certificate_says_so_when_nothing_else_is_wrong() {
    let expired = CERTIFICATES.trusted_expired("expired");
    let server = Server::https(&expired);
    let trust = Trust::default();
    let asked = refused(find_server(&server.address(), &trust).await);
    // 2025-06-01 00:00 UTC
    assert_eq!(asked.expired, Some(1_748_736_000));
    trust.accept(&asked.address, asked.certificate);
    client(&server, &trust).ping().await.unwrap();

    // Signed by itself it is unknown first of all; once accepted, that it has
    // expired changes nothing.
    let old = CERTIFICATES.self_signed_expired("old");
    server.set_certificate(&old);
    assert_eq!(refused(client(&server, &trust).ping().await).expired, None);
    trust.accept(&server.url("https"), old.der);
    client(&server, &trust).ping().await.unwrap();
}

#[tokio::test]
async fn a_normal_certificate_ends_the_consent() {
    let own = CERTIFICATES.self_signed("own");
    let server = Server::https(&own);
    let told = Arc::new(AtomicU32::new(0));
    let count = told.clone();
    let trust = Trust::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    trust.accept(&server.url("https"), own.der.clone());
    let client = client(&server, &trust);
    client.ping().await.unwrap();
    assert_eq!(told.load(Ordering::SeqCst), 0);

    server.set_certificate(&CERTIFICATES.trusted("normal"));
    client.ping().await.unwrap();
    client.ping().await.unwrap();
    assert_eq!(told.load(Ordering::SeqCst), 1);
    assert_eq!(trust.accepted_at(&server.url("https")), None);

    server.set_certificate(&own);
    let before = server.requests().len();
    refused(client.ping().await);
    assert_eq!(server.requests().len(), before);
}

#[tokio::test]
async fn a_forgotten_consent_is_asked_for_again() {
    let certificate = CERTIFICATES.self_signed("forgotten");
    let server = Server::https(&certificate);
    let trust = Trust::default();
    trust.accept(&server.url("https"), certificate.der);
    client(&server, &trust).ping().await.unwrap();
    trust.forget();
    refused(find_server(&server.url("https"), &trust).await);
}

#[tokio::test]
async fn http_is_found_only_where_https_does_not_work() {
    let _ = &*CERTIFICATES;
    let trust = Trust::default();
    let plain = Server::http();
    for typed in [
        plain.address(),
        plain.url("HTTP"),
        format!(" {}/ ", plain.address()),
    ] {
        let address = find_server(&typed, &trust).await.unwrap().address;
        assert_eq!(address, plain.url("http"), "{typed}");
    }
    assert!(!plain.got_a_login(), "{:?}", plain.requests());
    // https asked for by name: never http instead.
    let before = plain.requests().len();
    let error = find_server(&plain.url("https"), &trust)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, Error::NotSecure(_)), "{error}");
    assert_eq!(plain.requests().len(), before);

    let secure = Server::https(&CERTIFICATES.trusted("found"));
    let address = find_server(&secure.address(), &trust)
        .await
        .unwrap()
        .address;
    assert_eq!(address, secure.url("https"));
    assert!(!secure.got_a_login());
}

#[tokio::test]
async fn redirects_are_believed_only_towards_more_security() {
    let _ = &*CERTIFICATES;
    let trust = Trust::default();
    let secure = Server::https(&CERTIFICATES.trusted("redirects"));
    let plain = Server::http();
    // From http to the same server over https: that address is kept.
    plain.redirect_to(&secure.url("https"));
    let address = find_server(&plain.url("http"), &trust)
        .await
        .unwrap()
        .address;
    assert_eq!(address, secure.url("https"));
    // To another one: it stays a connection over http.
    plain.redirect_to(&format!("https://localhost:{}", secure.port));
    let address = find_server(&plain.url("http"), &trust)
        .await
        .unwrap()
        .address;
    assert_eq!(address, plain.url("http"));
    // From https to https: where it ends.
    let end = Server::https(&CERTIFICATES.trusted("end"));
    secure.redirect_to(&end.url("https"));
    let address = find_server(&secure.address(), &trust)
        .await
        .unwrap()
        .address;
    assert_eq!(address, end.url("https"));
    // From https to http: not followed.
    let other = Server::http();
    secure.redirect_to(&other.url("http"));
    let error = find_server(&secure.address(), &trust).await.err().unwrap();
    assert!(matches!(error, Error::NotSecure(_)), "{error}");
    assert_eq!(other.connections(), 0);
    assert!(!plain.got_a_login() && !secure.got_a_login() && !end.got_a_login());
}

#[tokio::test]
async fn what_is_not_a_subsonic_server_is_told_apart() {
    let _ = &*CERTIFICATES;
    let trust = Trust::default();
    let program = Server::http();
    program.be_another_program();
    let error = find_server(&program.address(), &trust).await.err().unwrap();
    assert!(matches!(error, Error::BadResponse(_)), "{error}");
    let secure = Server::https(&CERTIFICATES.trusted("program"));
    secure.be_another_program();
    let error = find_server(&secure.address(), &trust).await.err().unwrap();
    assert!(matches!(error, Error::BadResponse(_)), "{error}");

    let starting = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(503))
        .mount(&starting)
        .await;
    let error = find_server(&starting.uri(), &trust).await.err().unwrap();
    assert!(matches!(error, Error::Unavailable(_)), "{error}");

    let nobody = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let error = find_server(&nobody, &trust).await.err().unwrap();
    assert!(matches!(error, Error::Unreachable(_)), "{error}");
    for typed in [
        "",
        "music example.com",
        "ftp://music.example.com",
        "https://",
        "a/?b=c",
    ] {
        let error = find_server(typed, &trust).await.err().unwrap();
        assert!(
            matches!(error, Error::InvalidAddress(_)),
            "{typed}: {error}"
        );
    }
}

#[tokio::test]
async fn the_login_goes_on_the_connection_the_server_was_found_on() {
    let own = CERTIFICATES.self_signed("one-connection");
    let trust = Trust::default();
    let (secure, plain) = (Server::https(&own), Server::http());
    trust.accept(&secure.url("https"), own.der);
    for server in [&secure, &plain] {
        server.keep_connections();
        let address = server.url(if server.port == plain.port {
            "http"
        } else {
            "https"
        });
        let found = find_server(&address, &trust).await.unwrap();
        assert!(!server.got_a_login());
        found.client("user", "password").ping().await.unwrap();
        assert!(server.got_a_login());
        assert_eq!(server.connections(), 1);
    }
}

/// An account saved by 0.2: the address as it was, http too, and no consent.
#[tokio::test]
async fn a_saved_account_connects_without_a_question() {
    let secure = Server::https(&CERTIFICATES.trusted("saved"));
    let plain = Server::http();
    for address in [secure.url("https"), plain.url("http")] {
        let client = Client::with_trust(&address, "user", "password", &Trust::default());
        client.ping().await.unwrap();
    }
    assert!(secure.got_a_login() && plain.got_a_login());
    // Its certificate expires: from then on the server gets nothing.
    secure.set_certificate(&CERTIFICATES.trusted_expired("saved"));
    let before = secure.requests().len();
    let error = refused(client(&secure, &Trust::default()).ping().await);
    assert!(error.expired.is_some());
    assert_eq!(secure.requests().len(), before);
}

/// An account saved with an http address whose server has moved to https.
#[tokio::test]
async fn a_saved_http_account_asks_about_the_certificate_it_is_sent_to() {
    let secure = Server::https(&CERTIFICATES.self_signed("moved"));
    let plain = Server::http();
    plain.redirect_to(&secure.url("https"));
    let trust = Trust::default();
    let saved = plain.url("http");
    let connect = async || {
        let server = saved_server(&saved, &trust).await?;
        server.client("user", "password").ping().await?;
        Ok(server.address)
    };
    for _ in 0..2 {
        let asked = refused(connect().await);
        assert_eq!(asked.address, secure.url("https"));
        assert!(!plain.got_a_login() && !secure.got_a_login());
    }
    trust.accept(&secure.url("https"), refused(connect().await).certificate);
    assert_eq!(connect().await.unwrap(), secure.url("https"));
    assert!(!plain.got_a_login() && secure.got_a_login());
}

#[tokio::test]
async fn other_saved_accounts_connect_as_before() {
    let trusted = Server::https(&CERTIFICATES.trusted("as-before"));
    let unknown = Server::https(&CERTIFICATES.self_signed("elsewhere"));
    let plain = Server::http();
    let trust = Trust::default();
    let address = async |saved: String| Ok(saved_server(&saved, &trust).await?.address);
    assert_eq!(address(plain.url("http")).await.unwrap(), plain.url("http"));
    assert_eq!(
        address(trusted.url("https")).await.unwrap(),
        trusted.url("https")
    );
    // Sent to a certificate the computer trusts: the address stays.
    plain.redirect_to(&trusted.url("https"));
    assert_eq!(address(plain.url("http")).await.unwrap(), plain.url("http"));
    // To another server with an unknown one: no question, and no login.
    plain.redirect_to(&format!("https://localhost:{}", unknown.port));
    let error: subsonic::Result<String> = address(plain.url("http")).await;
    assert!(matches!(error, Err(Error::NotSecure(_))));
    assert!(!plain.got_a_login() && !unknown.got_a_login());
}

/// The requests that carry the password, or a token made of it.
fn of_a_password(server: &Server) -> Vec<String> {
    let mut requests = server.requests();
    requests.retain(|head| {
        ["password", "u=", "t="]
            .iter()
            .any(|part| head.contains(part))
    });
    requests
}

#[tokio::test]
async fn a_refused_token_leads_to_an_api_key_and_nothing_goes_again() {
    LazyLock::force(&CERTIFICATES);
    let server = Server::http();
    server.take_no_tokens(true);
    let found = find_server(&server.url("http"), &Trust::default()).await;
    let found = found.unwrap();
    let error = found.log_in(&found.client("user", "password")).await;
    assert!(matches!(error.err().unwrap(), Error::NeedsApiKey));
    let sent = of_a_password(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(!sent[0].contains("password") && !sent[0].contains("apiKey="));

    let client = found.client("user", Login::ApiKey("the key".into()));
    found.log_in(&client).await.unwrap();
    assert_eq!(client.key_owner().await.unwrap(), "anna");
    assert_eq!(of_a_password(&server).len(), 1);
    let last = server.requests().pop().unwrap();
    assert!(last.contains("apiKey=the+key"), "{last}");
}

/// http://nas sends to http://nas:8080, where the server is.
#[tokio::test]
async fn a_server_behind_a_redirect_is_asked_about_api_keys() {
    LazyLock::force(&CERTIFICATES);
    let (front, server) = (Server::http(), Server::http());
    front.redirect_to(&server.url("http"));
    server.take_no_tokens(true);
    let found = find_server(&front.url("http"), &Trust::default()).await;
    let found = found.unwrap();
    let error = found.log_in(&found.client("user", "password")).await;
    let error = error.err().unwrap();
    assert!(matches!(error, Error::NeedsApiKey), "{error}");
    assert_eq!(of_a_password(&server).len(), 1);
}

#[tokio::test]
async fn without_api_keys_a_refused_token_is_the_end() {
    LazyLock::force(&CERTIFICATES);
    let server = Server::http();
    server.take_no_tokens(false);
    let found = find_server(&server.url("http"), &Trust::default()).await;
    let found = found.unwrap();
    for login in [Login::from("password"), Login::ApiKey("key".into())] {
        let token = matches!(login, Login::Password(_));
        let error = found.log_in(&found.client("user", login)).await;
        let error = error.err().unwrap();
        assert_eq!(matches!(error, Error::LoginNotSupported), token, "{error}");
    }
    assert_eq!(of_a_password(&server).len(), 1);
}

fn key_client(address: &str) -> Client {
    Client::new(address, "user", Login::ApiKey("the key".into()))
}

fn led_elsewhere<T>(result: subsonic::Result<T>) -> String {
    match result {
        Err(Error::LedElsewhere(address)) => address,
        Err(error) => panic!("another error: {error}"),
        Ok(_) => panic!("the key went there"),
    }
}

#[tokio::test]
async fn an_api_key_does_not_follow_to_another_server() {
    let other = Server::https(&CERTIFICATES.trusted("other server"));
    other.take_no_tokens(true);
    let other_port = other.url("https");
    let other_host = format!("https://localhost:{}", other.port);
    let fronts = [
        ("http", Server::http()),
        ("https", Server::https(&CERTIFICATES.trusted("front"))),
    ];
    for (scheme, front) in fronts {
        for to in [&other_port, &other_host] {
            front.redirect_to(to);
            let client = key_client(&front.url(scheme));
            assert_eq!(led_elsewhere(client.ping().await), *to);
            assert_eq!(led_elsewhere(client.ping_fresh().await), *to);
            assert_eq!(led_elsewhere(client.cover_art("c", 300).await), *to);
            assert_eq!(led_elsewhere(client.download("s", None).await), *to);
            let stream = client.stream_url("s", None, 0).unwrap();
            assert!(stream.as_str().starts_with(&front.url(scheme)), "{stream}");
            // Found there without the login: it still does not go.
            let found = find_server(&front.url(scheme), &Trust::default()).await;
            let found = found.unwrap();
            let client = found.client("user", Login::ApiKey("the key".into()));
            assert_eq!(led_elsewhere(found.log_in(&client).await), *to);
        }
    }
    assert!(!other.got_a_login(), "{:?}", other.requests());

    // Typed by the user, the address is theirs.
    let found = find_server(&other_port, &Trust::default()).await.unwrap();
    let client = found.client("user", Login::ApiKey("the key".into()));
    found.log_in(&client).await.unwrap();
}

/// Under a path of its own, say.
#[tokio::test]
async fn an_api_key_follows_within_its_server() {
    LazyLock::force(&CERTIFICATES);
    let server = Server::http();
    server.take_no_tokens(true);
    server.redirect_to("/music");
    let client = key_client(&server.url("http"));
    client.ping().await.unwrap();
    // No cover there, but it was asked for.
    client.cover_art("c", 300).await.unwrap_err();
    let last = server.requests().pop().unwrap();
    assert!(last.starts_with("GET /music/rest/getCoverArt"), "{last}");
    let stream = client.stream_url("s", None, 0).unwrap();
    let there = format!("{}/music/rest/stream", server.url("http"));
    assert!(stream.as_str().starts_with(&there), "{stream}");
}

/// It would go out for anyone on the way to read.
#[tokio::test]
async fn an_api_key_is_not_led_from_https_to_http() {
    let plain = Server::http();
    let secure = Server::https(&CERTIFICATES.trusted("key"));
    secure.redirect_to(&plain.url("http"));
    let key = Login::ApiKey("the key".into());
    let client = Client::new(&secure.url("https"), "user", key);
    let error = client.ping().await.err().unwrap();
    assert!(matches!(error, Error::NotSecure(_)), "{error}");
    assert!(!error.to_string().contains("the key") && !error.to_string().contains("the+key"));
    assert!(!plain.got_a_login());
}
