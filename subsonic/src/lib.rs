use serde::Deserialize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trust::Insecure;

mod find;
mod trust;

pub use find::{Server, find_server, saved_server};
pub use trust::{Refused, Trust};

const API_VERSION: &str = "1.16.1";
const CLIENT_NAME: &str = "vumi";

/// Subsonic error codes about the login: a wrong username or password, a server
/// that takes no token (41, and 42 in OpenSubsonic), a wrong API key.
const WRONG_CREDENTIALS: i32 = 40;
const NO_TOKENS: [i32; 2] = [41, 42];
const WRONG_API_KEY: i32 = 44;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("wrong username or password")]
    WrongCredentials,
    #[error("wrong API key")]
    WrongApiKey,
    /// The server takes no token, and it does take an API key.
    #[error("the server accepts only an API key")]
    NeedsApiKey,
    /// The server does not take the kind of login it was given (Login).
    #[error("the server does not support this kind of login")]
    LoginNotSupported,
    #[error("server error {code}: {message}")]
    Server { code: i32, message: String },
    #[error("cannot reach the server: {0}")]
    Unreachable(String),
    /// The server's certificate is not trusted: nothing was sent.
    #[error(transparent)]
    Certificate(Box<Refused>),
    /// No secure connection could be made, or the server led away from it.
    #[error("no secure connection: {0}")]
    NotSecure(String),
    /// The server led to another one, at this address. The API key stayed.
    #[error("the server redirects to {0}")]
    LedElsewhere(String),
    #[error("unexpected response from the server: {0}")]
    BadResponse(String),
    /// HTTP 502, 503 or 504, or one of Cloudflare's own: a proxy without its
    /// server, or a server that is not ready.
    #[error("the server is unavailable: {0}")]
    Unavailable(String),
    #[error("invalid server address: {0}")]
    InvalidAddress(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// True when the server is there and does not let the account in.
    pub fn is_refused_login(&self) -> bool {
        matches!(
            self,
            Error::WrongCredentials
                | Error::WrongApiKey
                | Error::NeedsApiKey
                | Error::LoginNotSupported
        )
    }

    /// True when the server is not there for us: it does not answer, or not
    /// over a connection that is secure enough.
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Error::Unreachable(_)
                | Error::Unavailable(_)
                | Error::Certificate(_)
                | Error::NotSecure(_)
                | Error::LedElsewhere(_)
        )
    }
}

fn unavailable(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 502..=504 | 520..=526 | 530)
}

/// Whether the whole answer came and could not be read. For reqwest one that
/// broke off on the way is a decoding error too.
fn not_json(e: &reqwest::Error) -> bool {
    std::error::Error::source(e).is_some_and(|source| source.is::<serde_json::Error>())
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        if let Some(status) = e.status() {
            let text = format!("HTTP {status}");
            if unavailable(status) {
                Error::Unavailable(text)
            } else {
                Error::BadResponse(text)
            }
        } else if not_json(&e) {
            Error::BadResponse(describe(&e.without_url()))
        } else if let Some(address) = led_elsewhere(&e) {
            Error::LedElsewhere(address)
        } else {
            match trust::insecure(&e) {
                Some(Insecure::Refused(refused)) => Error::Certificate(Box::new(refused)),
                Some(Insecure::Other) => Error::NotSecure(describe(&e.without_url())),
                None => Error::Unreachable(describe(&e.without_url())),
            }
        }
    }
}

/// The error with every cause under it ("error sending request: operation
/// timed out"): the top line alone rarely says what went wrong. The URL is
/// already gone (it carries the login); the causes below never have it.
fn describe(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// What an account logs in with. Without Debug: it is a secret.
#[derive(Clone, PartialEq)]
pub enum Login {
    /// Never sent: the server gets a token made of it.
    Password(Arc<str>),
    /// OpenSubsonic's apiKeyAuthentication: sent as it is, in every address.
    ApiKey(Arc<str>),
}

impl From<&str> for Login {
    fn from(password: &str) -> Self {
        Login::Password(password.into())
    }
}

/// Cheap to clone: everything inside is shared (Arc), nothing is copied.
#[derive(Clone)]
pub struct Client {
    base_url: Arc<str>,
    user: Arc<str>,
    login: Login,
    http: reqwest::Client,
    /// For ping_fresh: keeps no connection (made on the first check).
    fresh: Arc<std::sync::OnceLock<reqwest::Client>>,
    /// The names of the server's OpenSubsonic extensions, once it has told.
    extensions: Arc<std::sync::OnceLock<Vec<String>>>,
    /// Where the server's redirects led the last call, if anywhere: a stream
    /// goes there at once, as the player follows none from https.
    led_to: Arc<Mutex<Option<String>>>,
    trust: Trust,
}

/// How long a server may be silent, before its answer or in the middle of it:
/// over a slow link a long one takes its time. A NAS waking its disks, or busy
/// with other work, can take 20 to 30 seconds; a network that is gone fails at
/// once anyway (a new connection is refused), so only a server that takes the
/// request and never answers waits this long.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(35);

/// An HTTP client for the server at `address`, with the app's timeouts;
/// `keep` false: no connection is kept for the next request.
fn http_client(address: &str, trust: &Trust, keep: bool) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(ANSWER_TIMEOUT)
        .use_preconfigured_tls(trust::tls_config(address, trust))
        // It would take the login in the address to where a redirect leads.
        .referer(false)
        .redirect(redirects(address, trust));
    if !keep {
        builder = builder.pool_max_idle_per_host(0);
    }
    builder.build().expect("failed to create HTTP client")
}

/// Redirects are followed, ten at most, but never from https to http: the
/// login in the address would go out for anyone on the way to read. Nor away
/// from the server at `address` while its certificate is an accepted one: the
/// user has trusted that server alone. Nor with an API key to another server:
/// unlike a token it opens the account to whoever gets it. The question who is
/// there, without a login, follows none: it looks where they lead (find.rs).
fn redirects(address: &str, trust: &Trust) -> reqwest::redirect::Policy {
    let (address, trust) = (address.to_owned(), trust.clone());
    reqwest::redirect::Policy::custom(move |attempt| {
        let Some(from) = attempt.previous().last() else {
            return attempt.follow();
        };
        let first = &attempt.previous()[0];
        let carries = |what| first.query_pairs().any(|(name, _)| name == what);
        let key = carries("apiKey");
        if !key && !carries("u") {
            return attempt.stop();
        }
        let downgrade = from.scheme() == "https" && attempt.url().scheme() != "https";
        let away = attempt.url().origin() != from.origin();
        if downgrade || (away && trust.accepted_at(&address).is_some()) {
            attempt.error(trust::UnsafeRedirect)
        } else if key && !same_server(first, attempt.url()) {
            let elsewhere = LedElsewhere(without_question(attempt.url()));
            attempt.error(elsewhere)
        } else if attempt.previous().len() > 10 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

/// A redirect that an API key does not follow, and the address it leads to.
#[derive(Debug, thiserror::Error)]
#[error("redirected to another server")]
struct LedElsewhere(String);

fn led_elsewhere(error: &reqwest::Error) -> Option<String> {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        if let Some(LedElsewhere(address)) = error.downcast_ref() {
            return Some(address.clone());
        }
        cause = error.source();
    }
    None
}

/// The same host and port; from http to https also the usual ports of both.
fn same_server(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    let usual = a.port().is_none() && b.port().is_none();
    a.host() == b.host() && (usual || a.port_or_known_default() == b.port_or_known_default())
}

/// The server address in the URL of any call: what comes before "/rest/".
fn without_question(url: &reqwest::Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    let address = url.as_str();
    let address = address.split_once("/rest/").map_or(address, |(a, _)| a);
    address.trim_end_matches('/').to_owned()
}

/// The server address in the URL of a call to `endpoint`.
fn address_of(url: &reqwest::Url, endpoint: &str) -> Option<String> {
    let mut url = url.clone();
    url.set_query(None);
    let address = url.as_str().strip_suffix(endpoint)?;
    Some(address.strip_suffix("/rest/")?.to_owned())
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "subsonic-response")]
    response: Response,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    /// getOpenSubsonicExtensions: what the server adds to the Subsonic API.
    open_subsonic_extensions: Option<Vec<Extension>>,
    pub status: String,
    pub version: String,
    #[serde(rename = "type")]
    pub server_type: Option<String>,
    pub server_version: Option<String>,
    pub error: Option<ApiError>,
    pub album_list2: Option<AlbumList>,
    pub search_result3: Option<SearchResult3>,
    pub similar_songs: Option<SimilarSongs>,
    pub sonic_match: Option<Vec<SonicMatch>>,
    pub album: Option<AlbumWithSongs>,
    pub album_info: Option<AlbumInfo>,
    pub artist: Option<ArtistWithAlbums>,
    pub artist_info2: Option<ArtistInfo>,
    pub artists: Option<ArtistIndexes>,
    pub playlists: Option<Playlists>,
    pub playlist: Option<PlaylistWithSongs>,
    pub scan_status: Option<ScanStatus>,
    pub starred2: Option<Starred>,
    pub token_info: Option<TokenInfo>,
}

/// Whose API key it is (tokenInfo).
#[derive(Deserialize)]
pub struct TokenInfo {
    pub username: String,
}

/// What the server says about the scan of its library (getScanStatus).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub scanning: bool,
    /// When the last scan ended, as the server writes it (a field of
    /// Navidrome's own). Unchanged means the library is as it was: tracks,
    /// albums and tags change only through a scan. None on servers that do
    /// not tell.
    pub last_scan: Option<String>,
}

/// The starred albums and songs (getStarred2), each with the date of its
/// star; stars change without a scan.
#[derive(Deserialize, Default)]
pub struct Starred {
    #[serde(default)]
    pub album: Vec<Album>,
    #[serde(default)]
    pub song: Vec<Song>,
}

#[derive(Deserialize)]
pub struct ApiError {
    pub code: i32,
    /// Optional in the Subsonic API: some servers send the code alone.
    #[serde(default)]
    pub message: String,
}

#[derive(Deserialize)]
pub struct AlbumList {
    #[serde(default)]
    pub album: Vec<Album>,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub name: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub song_count: Option<u32>,
    pub created: Option<String>,
    pub artist_id: Option<String>,
    pub starred: Option<String>,
    pub cover_art: Option<String>,
    /// The album's genre (the first, if it has several).
    pub genre: Option<String>,
    /// OpenSubsonic: the first of the album's record labels.
    #[serde(rename = "recordLabels", default, deserialize_with = "first_label")]
    pub record_label: Option<String>,
}

/// The first named label of "recordLabels".
fn first_label<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(names(deserializer)?.into_iter().next())
}

/// The names in a list like [{"name": "…"}, …], without the blank ones.
fn names<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    struct Named {
        #[serde(default)]
        name: String,
    }
    let named: Option<Vec<Named>> = Option::deserialize(deserializer)?;
    let names = named
        .unwrap_or_default()
        .into_iter()
        .map(|named| named.name);
    Ok(names.filter(|name| !name.trim().is_empty()).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumWithSongs {
    pub artist_id: Option<String>,
    pub starred: Option<String>,
    pub id: String,
    pub name: String,
    pub artist: Option<String>,
    #[serde(default)]
    pub song: Vec<Song>,
    #[serde(default)]
    pub disc_titles: Vec<DiscTitle>,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    pub track: Option<u32>,
    pub disc_number: Option<u32>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub artist_id: Option<String>,
    pub duration: Option<u32>,
    pub suffix: Option<String>,
    pub bit_rate: Option<u32>,
    pub cover_art: Option<String>,
    pub bit_depth: Option<u32>,
    pub sampling_rate: Option<u32>,
    pub starred: Option<String>,
    /// OpenSubsonic: the composer(s) as one display string.
    #[serde(rename = "displayComposer")]
    pub composer: Option<String>,
}

/// A song in the list of the whole library: with its genres, which only the
/// library asks about.
#[derive(Deserialize)]
pub struct LibrarySong {
    #[serde(flatten)]
    pub song: Song,
    genre: Option<String>,
    /// OpenSubsonic: all of the song's genres.
    #[serde(default, deserialize_with = "names")]
    genres: Vec<String>,
}

impl LibrarySong {
    /// The genres of the song, as the server writes them; from a server
    /// without the list the one it gives.
    pub fn genres(&self) -> impl Iterator<Item = &str> {
        let one = self.genre.iter().filter(|_| self.genres.is_empty());
        let names = self.genres.iter().chain(one).map(|name| name.trim());
        names.filter(|name| !name.is_empty())
    }
}

impl Client {
    /// A client that accepts what the computer trusts, and no other
    /// certificate.
    pub fn new(base_url: &str, user: &str, login: impl Into<Login>) -> Self {
        Self::with_trust(base_url, user, login, &Trust::default())
    }

    /// A client that also accepts the certificate `trust` has for the address.
    pub fn with_trust(base_url: &str, user: &str, login: impl Into<Login>, trust: &Trust) -> Self {
        let address = base_url.trim_end_matches('/');
        let http = http_client(address, trust, true);
        Self::on(http, address, user, login.into(), trust)
    }

    /// A client on the connections of `http`, made for the same address.
    fn on(http: reqwest::Client, address: &str, user: &str, login: Login, trust: &Trust) -> Self {
        Self {
            base_url: address.into(),
            user: user.into(),
            login,
            http,
            fresh: Arc::default(),
            extensions: Arc::default(),
            led_to: Arc::default(),
            trust: trust.clone(),
        }
    }

    /// The user name of the account.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Subsonic token auth: t = md5(password + salt), so the password never goes over the wire.
    /// An API key goes alone: with a user name beside it a server refuses it.
    fn auth_params(&self) -> Vec<(&'static str, String)> {
        let mut params = match &self.login {
            Login::Password(password) => {
                let salt = salt();
                let token = format!("{:x}", md5::compute(format!("{password}{salt}")));
                vec![("u", self.user.to_string()), ("t", token), ("s", salt)]
            }
            Login::ApiKey(key) => vec![("apiKey", key.to_string())],
        };
        params.extend([
            ("v", API_VERSION.to_string()),
            ("c", CLIENT_NAME.to_string()),
            ("f", "json".to_string()),
        ]);
        params
    }

    /// Builds a full endpoint URL with auth and extra query parameters.
    fn build_url(&self, endpoint: &str, extra: &[(&'static str, String)]) -> Result<reqwest::Url> {
        self.build_url_at(&self.base_url, endpoint, extra)
    }

    /// build_url() where the server's redirects led the last call.
    fn build_url_led(
        &self,
        endpoint: &str,
        extra: &[(&'static str, String)],
    ) -> Result<reqwest::Url> {
        self.build_url_at(&self.address_led_to(), endpoint, extra)
    }

    /// build_url() at the server address `base_url`.
    fn build_url_at(
        &self,
        base_url: &str,
        endpoint: &str,
        extra: &[(&'static str, String)],
    ) -> Result<reqwest::Url> {
        let mut params = self.auth_params();
        params.extend_from_slice(extra);
        let url = reqwest::Url::parse_with_params(&format!("{base_url}/rest/{endpoint}"), &params)
            .map_err(|e| Error::InvalidAddress(e.to_string()))?;
        // "localhost:4533" parses too, as the scheme "localhost".
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::InvalidAddress(format!(
                "the address must start with http:// or https://, not {}:",
                url.scheme()
            )));
        }
        Ok(url)
    }

    /// Calls a Subsonic endpoint and turns a non-"ok" status into a typed error.
    async fn call(&self, endpoint: &str, extra: &[(&'static str, String)]) -> Result<Response> {
        self.call_with(&self.http, endpoint, extra).await
    }

    /// call() for parameters that can be long (a list of songs): in a POST
    /// body where the server takes one (formPost), so the URL stays short; a
    /// long URL can be refused by a proxy in front of the server. The login
    /// stays in the URL.
    async fn call_long(
        &self,
        endpoint: &str,
        extra: &[(&'static str, String)],
    ) -> Result<Response> {
        if !self.supports("formPost").await {
            return self.call(endpoint, extra).await;
        }
        // Not to the saved address if that one leads elsewhere: after most
        // redirects a POST goes on as a GET, without its body.
        let url = self.build_url_led(endpoint, &[])?;
        let envelope: Envelope = self
            .http
            .post(url)
            .form(extra)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        self.checked(envelope.response)
    }

    /// call() through `http`.
    async fn call_with(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        extra: &[(&'static str, String)],
    ) -> Result<Response> {
        let url = self.build_url(endpoint, extra)?;
        let answer = http.get(url.clone()).send().await?.error_for_status()?;
        let led_to = (*answer.url() != url).then(|| address_of(answer.url(), endpoint));
        let envelope: Envelope = answer.json().await?;
        *self.led_to.lock().unwrap_or_else(PoisonError::into_inner) = led_to.flatten();
        self.checked(envelope.response)
    }
}

/// `response`, or the error a "failed" one carries.
fn checked(response: Response) -> Result<Response> {
    if response.status == "ok" {
        return Ok(response);
    }
    Err(match response.error {
        Some(e) if e.code == WRONG_CREDENTIALS => Error::WrongCredentials,
        Some(e) if e.code == WRONG_API_KEY => Error::WrongApiKey,
        Some(e) if NO_TOKENS.contains(&e.code) => Error::LoginNotSupported,
        Some(e) => Error::Server {
            code: e.code,
            message: e.message,
        },
        None => Error::BadResponse(format!("status {}", response.status)),
    })
}

/// The playlist a server sends back.
fn playlist_in(response: Response) -> Result<PlaylistWithSongs> {
    response
        .playlist
        .ok_or_else(|| Error::BadResponse("missing playlist in response".into()))
}

impl Client {
    /// checked(), for an answer to this client: of a wrong API key some servers
    /// say what they say of a wrong password.
    fn checked(&self, response: Response) -> Result<Response> {
        match checked(response) {
            Err(Error::WrongCredentials) if matches!(self.login, Login::ApiKey(_)) => {
                Err(Error::WrongApiKey)
            }
            result => result,
        }
    }

    /// Where the server's redirects led the last call, or else its address.
    fn address_led_to(&self) -> String {
        let led_to = self.led_to.lock().unwrap_or_else(PoisonError::into_inner);
        led_to.as_deref().unwrap_or(&self.base_url).to_owned()
    }

    pub async fn ping(&self) -> Result<Response> {
        self.call("ping", &[]).await
    }

    /// The name of the user the API key belongs to.
    pub async fn key_owner(&self) -> Result<String> {
        let response = self.call("tokenInfo", &[]).await?;
        let owner = response.token_info.map(|info| info.username);
        owner.ok_or_else(|| Error::BadResponse("missing user in response".into()))
    }

    /// Like ping(), always on a new connection: for checks whether the server
    /// is still there. A connection kept from before can be dead without
    /// either side knowing (the network went away), and a request on it waits
    /// out the whole timeout; a new one fails at once.
    pub async fn ping_fresh(&self) -> Result<Response> {
        let http = self
            .fresh
            .get_or_init(|| http_client(&self.base_url, &self.trust, false));
        self.call_with(http, "ping", &[]).await
    }

    /// Albums sorted by name; `size` is how many, `offset` is where to start.
    pub async fn album_list(&self, size: u32, offset: u32) -> Result<Vec<Album>> {
        let response = self
            .call(
                "getAlbumList2",
                &[
                    ("type", "alphabeticalByName".to_string()),
                    ("size", size.to_string()),
                    ("offset", offset.to_string()),
                ],
            )
            .await?;
        Ok(response.album_list2.map(|l| l.album).unwrap_or_default())
    }

    /// One album with its track list.
    pub async fn album(&self, id: &str) -> Result<AlbumWithSongs> {
        let response = self.call("getAlbum", &[("id", id.to_string())]).await?;
        response
            .album
            .ok_or_else(|| Error::BadResponse("missing album in response".into()))
    }

    /// Stream URL for a song: the original file, or one of at most
    /// `max_bit_rate` kbps, which the server makes if the file is bigger.
    /// It begins `from` seconds into the song, if the server makes it and has
    /// the transcodeOffset extension.
    /// No network call here, so it stays synchronous.
    pub fn stream_url(
        &self,
        song_id: &str,
        max_bit_rate: Option<u32>,
        from: u32,
    ) -> Result<reqwest::Url> {
        let mut params = vec![("id", song_id.to_string())];
        params.push(match max_bit_rate {
            Some(rate) => ("maxBitRate", rate.to_string()),
            None => ("format", "raw".to_string()),
        });
        if from > 0 {
            params.push(("timeOffset", from.to_string()));
        }
        self.build_url_led("stream", &params)
    }
}

/// Keeps the first item of every id, in the same order: paging by offset can
/// return an item twice when the library changes between two pages.
fn without_repeats<T>(items: Vec<T>, id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(id(item).to_owned()))
        .collect()
}

impl Client {
    /// Every album on the server, fetched in pages of 500 (the Subsonic maximum).
    pub async fn all_albums(&self) -> Result<Vec<Album>> {
        const PAGE: u32 = 500;
        let mut all = Vec::new();
        loop {
            // The offset counts what the server sent, repeats included.
            let page = self.album_list(PAGE, all.len() as u32).await?;
            let done = page.len() < PAGE as usize;
            all.extend(page);
            if done {
                return Ok(without_repeats(all, |album| &album.id));
            }
        }
    }

    /// One page of songs from the whole library: search3 with an empty query
    /// lists everything (Navidrome and other OpenSubsonic servers support this).
    pub async fn song_page(&self, count: u32, offset: u32) -> Result<Vec<LibrarySong>> {
        let response = self
            .call(
                "search3",
                &[
                    ("query", String::new()),
                    ("artistCount", "0".to_string()),
                    ("albumCount", "0".to_string()),
                    ("songCount", count.to_string()),
                    ("songOffset", offset.to_string()),
                ],
            )
            .await?;
        Ok(response.search_result3.map(|r| r.song).unwrap_or_default())
    }

    /// Songs that sound like the song (or album, or artist) `id`. With the
    /// AudioMuse-AI plugin in Navidrome, the similarity comes from analysing the
    /// audio itself; without it, from whatever the server uses (e.g. Last.fm).
    pub async fn similar_songs(&self, id: &str, count: u32) -> Result<Vec<Song>> {
        let params = [("id", id.to_string()), ("count", count.to_string())];
        // Any failure here is left to getSimilarSongs, which may still answer.
        if self.supports("sonicSimilarity").await
            && let Ok(response) = self.call("getSonicSimilarTracks", &params).await
            && let Some(matches) = response.sonic_match.filter(|matches| !matches.is_empty())
        {
            return Ok(matches.into_iter().map(|m| m.entry).collect());
        }
        let response = self.call("getSimilarSongs", &params).await?;
        Ok(response.similar_songs.map(|s| s.song).unwrap_or_default())
    }

    /// Every song on the server, fetched in pages of 500.
    pub async fn all_songs(&self) -> Result<Vec<LibrarySong>> {
        const PAGE: u32 = 500;
        let mut all = Vec::new();
        loop {
            let page = self.song_page(PAGE, all.len() as u32).await?;
            let done = page.len() < PAGE as usize;
            all.extend(page);
            if done {
                return Ok(without_repeats(all, |found| &found.song.id));
            }
        }
    }

    /// Cover image bytes, scaled by the server so the longer side is `size` pixels.
    pub async fn cover_art(&self, id: &str, size: u32) -> Result<Vec<u8>> {
        let url = self.build_url(
            "getCoverArt",
            &[("id", id.to_string()), ("size", size.to_string())],
        )?;
        let response = self.http.get(url).send().await?.error_for_status()?;
        Ok(file_only(response).await?.bytes().await?.to_vec())
    }

    /// Asks for the whole file of a song, in the quality stream_url() takes.
    pub async fn download(&self, song_id: &str, max_bit_rate: Option<u32>) -> Result<Download> {
        let url = self.stream_url(song_id, max_bit_rate, 0)?;
        let response = self.http.get(url).send().await?.error_for_status()?;
        Ok(Download(file_only(response).await?))
    }
}

/// `response`, unless it is a failure: that comes like any other, HTTP 200 with
/// the error in a JSON body, not as an image or a song. Text is a page of
/// something in between (a proxy's login, say).
async fn file_only(response: reqwest::Response) -> Result<reqwest::Response> {
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if content_type.starts_with("text/") {
        return Err(Error::BadResponse("a page instead of a file".into()));
    }
    if !content_type.contains("json") {
        return Ok(response);
    }
    let envelope: Envelope = response.json().await?;
    checked(envelope.response)?;
    Err(Error::BadResponse("no file in the answer".into()))
}

/// A song on its way (Client::download).
pub struct Download(reqwest::Response);

impl Download {
    /// How long the file is, if the server says: then a shorter one is an error
    /// (next). A file still being made has no length.
    pub fn length(&self) -> Option<u64> {
        self.0.content_length()
    }

    /// The next piece; None after the last.
    pub async fn next(&mut self) -> Result<Option<impl AsRef<[u8]> + use<>>> {
        Ok(self.0.chunk().await?)
    }
}

/// A new salt for every request: 128 bits from the operating system's random
/// source, so it cannot be foreseen. Should that source fail, the time keeps
/// it at least new.
fn salt() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Identifies one account on one server, e.g. for local caches: "user@url".
pub fn server_key(base_url: &str, user: &str) -> String {
    format!("{}@{}", user, base_url.trim_end_matches('/'))
}

impl Client {
    pub fn server_key(&self) -> String {
        server_key(&self.base_url, &self.user)
    }
}

/// Name of one disc of a multi-disc album (OpenSubsonic).
#[derive(Deserialize, Clone)]
pub struct DiscTitle {
    pub disc: u32,
    pub title: String,
}

/// Something that can be added to the favourites on the server.
pub enum Starrable<'a> {
    Song(&'a str),
    Album(&'a str),
}

impl Client {
    /// Adds to (`starred` = true) or removes from the favourites on the server.
    pub async fn set_starred(&self, item: Starrable<'_>, starred: bool) -> Result<()> {
        let (key, id) = match item {
            Starrable::Song(id) => ("id", id),
            Starrable::Album(id) => ("albumId", id),
        };
        let endpoint = if starred { "star" } else { "unstar" };
        self.call(endpoint, &[(key, id.to_string())]).await?;
        Ok(())
    }

    /// Tells the server about a song being played: `submission` = false marks
    /// it as playing now, true records a finished listen (play count, history,
    /// Last.fm or ListenBrainz if the server forwards them). `time` is when the
    /// listen began, in milliseconds since the Unix epoch.
    pub async fn scrobble(&self, id: &str, submission: bool, time: Option<u64>) -> Result<()> {
        let mut params = vec![
            ("id", id.to_string()),
            ("submission", submission.to_string()),
        ];
        if let Some(time) = time {
            params.push(("time", time.to_string()));
        }
        self.call("scrobble", &params).await?;
        Ok(())
    }

    /// Names of the OpenSubsonic extensions the server supports, asked for
    /// once. A plain Subsonic server has no such call and answers with an
    /// error.
    pub async fn extensions(&self) -> Result<Vec<String>> {
        if let Some(names) = self.extensions.get() {
            return Ok(names.clone());
        }
        let response = self.call("getOpenSubsonicExtensions", &[]).await?;
        let extensions = response.open_subsonic_extensions.unwrap_or_default();
        let names: Vec<String> = extensions.into_iter().map(|e| e.name).collect();
        Ok(self.extensions.get_or_init(|| names).clone())
    }

    /// Whether the server has this extension; false when it cannot be asked.
    async fn supports(&self, extension: &str) -> bool {
        let names = self.extensions().await;
        names.is_ok_and(|names| names.iter().any(|name| name == extension))
    }

    /// Whether the server can begin a stream it makes anywhere in the song
    /// (transcodeOffset), as far as extensions() has told already.
    pub fn streams_from_anywhere(&self) -> bool {
        let names = self.extensions.get();
        names.is_some_and(|names| names.iter().any(|name| name == "transcodeOffset"))
    }

    /// Live playback state for the server's "now playing" (OpenSubsonic
    /// playbackReport extension): `state` is "starting", "playing", "paused"
    /// or "stopped". Never counted as a listen: `scrobble` does that.
    pub async fn report_playback(&self, id: &str, state: &str, position_ms: u64) -> Result<()> {
        self.call(
            "reportPlayback",
            &[
                ("mediaId", id.to_string()),
                ("mediaType", "song".to_string()),
                ("positionMs", position_ms.to_string()),
                ("state", state.to_string()),
                ("ignoreScrobble", "true".to_string()),
            ],
        )
        .await?;
        Ok(())
    }
}

/// Extra album information the server gathers, e.g. from Last.fm.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AlbumInfo {
    /// HTML text, usually ending with a "Read more on Last.fm" link.
    pub notes: Option<String>,
}

impl Client {
    pub async fn album_info(&self, id: &str) -> Result<AlbumInfo> {
        let response = self
            .call("getAlbumInfo2", &[("id", id.to_string())])
            .await?;
        Ok(response.album_info.unwrap_or_default())
    }
}

/// One artist as getArtists lists them: name, how many albums, and the id of
/// their picture (fetched like a cover).
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub album_count: Option<u32>,
    pub cover_art: Option<String>,
}

/// getArtists groups artists under index letters ("A", "B", ...).
#[derive(Deserialize)]
pub struct ArtistIndexes {
    #[serde(default)]
    pub index: Vec<ArtistIndex>,
}

#[derive(Deserialize)]
pub struct ArtistIndex {
    #[serde(default)]
    pub artist: Vec<Artist>,
}

impl Client {
    /// Every artist on the server, in the server's order (by index letter,
    /// then name).
    pub async fn artists(&self) -> Result<Vec<Artist>> {
        let response = self.call("getArtists", &[]).await?;
        Ok(response
            .artists
            .map(|indexes| indexes.index.into_iter().flat_map(|i| i.artist).collect())
            .unwrap_or_default())
    }
}

/// An artist with all of their albums.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistWithAlbums {
    pub id: String,
    pub name: String,
    pub cover_art: Option<String>,
    #[serde(default)]
    pub album: Vec<Album>,
}

/// Extra artist information the server gathers, e.g. from Last.fm.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ArtistInfo {
    /// HTML text, usually ending with a "Read more on Last.fm" link.
    pub biography: Option<String>,
}

impl Client {
    pub async fn artist(&self, id: &str) -> Result<ArtistWithAlbums> {
        let response = self.call("getArtist", &[("id", id.to_string())]).await?;
        response
            .artist
            .ok_or_else(|| Error::BadResponse("missing artist in response".into()))
    }

    pub async fn artist_info(&self, id: &str) -> Result<ArtistInfo> {
        let response = self
            .call("getArtistInfo2", &[("id", id.to_string())])
            .await?;
        Ok(response.artist_info2.unwrap_or_default())
    }
}

/// Songs found by search3; with an empty query, a page of the whole library.
#[derive(Deserialize)]
pub struct SearchResult3 {
    #[serde(default)]
    pub song: Vec<LibrarySong>,
}

/// Songs that sound like a given song, album or artist (getSimilarSongs).
#[derive(Deserialize)]
pub struct SimilarSongs {
    #[serde(default)]
    pub song: Vec<Song>,
}

/// One song of getSonicSimilarTracks.
#[derive(Deserialize)]
pub struct SonicMatch {
    pub entry: Song,
}

/// One playlist as getPlaylists lists them.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub comment: Option<String>,
    pub song_count: Option<u32>,
    pub duration: Option<u32>,
    pub created: Option<String>,
    pub cover_art: Option<String>,
    /// The user name of whoever made it.
    pub owner: Option<String>,
    /// OpenSubsonic: true when its songs cannot be changed (Navidrome: a
    /// smart playlist, one kept in step with a file, another user's). None
    /// on servers that do not say.
    pub readonly: Option<bool>,
}

#[derive(Deserialize)]
pub struct Playlists {
    #[serde(default)]
    pub playlist: Vec<Playlist>,
}

/// A playlist with its songs (getPlaylist).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistWithSongs {
    pub id: String,
    pub name: String,
    pub comment: Option<String>,
    /// All its songs. Navidrome counts the songs it leaves out of `entry`
    /// too: files missing from the library, libraries the user cannot see.
    pub song_count: Option<u32>,
    pub duration: Option<u32>,
    pub cover_art: Option<String>,
    pub owner: Option<String>,
    pub readonly: Option<bool>,
    #[serde(default)]
    pub entry: Vec<Song>,
}

impl Client {
    /// Every playlist the user can see.
    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        let response = self.call("getPlaylists", &[]).await?;
        Ok(response.playlists.map(|p| p.playlist).unwrap_or_default())
    }

    /// Whether a scan runs, and when the last one ended (getScanStatus).
    pub async fn scan_status(&self) -> Result<ScanStatus> {
        let response = self.call("getScanStatus", &[]).await?;
        response
            .scan_status
            .ok_or_else(|| Error::BadResponse("no scan status".into()))
    }

    /// The starred albums and songs (getStarred2).
    pub async fn starred(&self) -> Result<Starred> {
        let response = self.call("getStarred2", &[]).await?;
        Ok(response.starred2.unwrap_or_default())
    }

    /// One playlist with its songs, in playlist order.
    pub async fn playlist(&self, id: &str) -> Result<PlaylistWithSongs> {
        let response = self.call("getPlaylist", &[("id", id.to_string())]).await?;
        playlist_in(response)
    }

    /// Creates a playlist with the given songs; returns it.
    pub async fn create_playlist(
        &self,
        name: &str,
        song_ids: &[&str],
    ) -> Result<PlaylistWithSongs> {
        let mut params = vec![("name", name.to_string())];
        params.extend(song_ids.iter().map(|id| ("songId", id.to_string())));
        let response = self.call_long("createPlaylist", &params).await?;
        playlist_in(response)
    }

    /// Replaces the songs of a playlist with `song_ids`, in that order
    /// (createPlaylist with its id: Subsonic has no call to move a song);
    /// returns the playlist as the server has it now. Never with no songs:
    /// a playlist is not emptied this way.
    pub async fn set_playlist_songs(
        &self,
        id: &str,
        song_ids: &[&str],
    ) -> Result<PlaylistWithSongs> {
        if song_ids.is_empty() {
            return Err(Error::BadResponse(
                "a playlist's songs are not replaced with none".into(),
            ));
        }
        let mut params = vec![("playlistId", id.to_string())];
        params.extend(song_ids.iter().map(|id| ("songId", id.to_string())));
        match self.call_long("createPlaylist", &params).await?.playlist {
            Some(playlist) => Ok(playlist),
            // Ampache answers without it here.
            None => self.playlist(id).await,
        }
    }

    /// Takes the song at `index` (from 0, in playlist order) out of a playlist.
    pub async fn remove_from_playlist(&self, id: &str, index: usize) -> Result<()> {
        self.call(
            "updatePlaylist",
            &[
                ("playlistId", id.to_string()),
                ("songIndexToRemove", index.to_string()),
            ],
        )
        .await?;
        Ok(())
    }

    /// Gives a playlist a new name.
    pub async fn rename_playlist(&self, id: &str, name: &str) -> Result<()> {
        self.call(
            "updatePlaylist",
            &[("playlistId", id.to_string()), ("name", name.to_string())],
        )
        .await?;
        Ok(())
    }

    /// Deletes a playlist from the server.
    pub async fn delete_playlist(&self, id: &str) -> Result<()> {
        self.call("deletePlaylist", &[("id", id.to_string())])
            .await?;
        Ok(())
    }

    /// Appends songs to a playlist.
    pub async fn add_to_playlist(&self, id: &str, song_ids: &[&str]) -> Result<()> {
        let mut params = vec![("playlistId", id.to_string())];
        params.extend(song_ids.iter().map(|id| ("songIdToAdd", id.to_string())));
        self.call("updatePlaylist", &params).await?;
        Ok(())
    }
}

/// One entry of getOpenSubsonicExtensions.
#[derive(Deserialize)]
struct Extension {
    name: String,
}

#[cfg(test)]
mod tests {
    use super::without_repeats;

    fn ids(items: &[(&'static str, u32)]) -> Vec<(&'static str, u32)> {
        without_repeats(items.to_vec(), |item| item.0)
    }

    #[test]
    fn repeats_are_dropped_and_the_first_one_stays() {
        let items = [("a", 1), ("b", 2), ("a", 3), ("c", 4), ("b", 5)];
        assert_eq!(ids(&items), [("a", 1), ("b", 2), ("c", 4)]);
    }

    #[test]
    fn a_list_without_repeats_is_unchanged() {
        let items = [("c", 1), ("a", 2), ("b", 3)];
        assert_eq!(ids(&items), items);
        assert_eq!(ids(&[]), []);
    }
}
