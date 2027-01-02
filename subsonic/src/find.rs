//! Finding the server at the address the user typed, before the login goes
//! anywhere: who is there is asked without the user name and the password.

use crate::trust::Trust;
use crate::{
    API_VERSION, CLIENT_NAME, Client, Envelope, Error, Login, Response, Result, address_of,
    http_client, same_server, unavailable,
};

/// How much of an answer is read: enough to know a Subsonic server by.
const ANSWER: usize = 64 * 1024;

/// A Subsonic server that has answered.
pub struct Server {
    /// Its address, with the scheme.
    pub address: String,
    /// The address the user knows, from which it may have sent here.
    known: String,
    /// Has the connection the server answered on.
    http: reqwest::Client,
    trust: Trust,
}

impl Server {
    /// A client that logs in on the connection there is, without making another.
    pub fn client(&self, user: &str, login: impl Into<Login>) -> Client {
        let http = self.http.clone();
        Client::on(http, &self.address, user, login.into(), &self.trust)
    }

    /// Logs in, to see whether the server lets the account in. If it takes no
    /// token, nothing of the login is sent again: the server is only asked
    /// whether it takes an API key (Error::NeedsApiKey). An API key goes only to
    /// the server at the address the user knows.
    pub async fn log_in(&self, client: &Client) -> Result<Response> {
        if matches!(client.login, Login::ApiKey(_)) && !self.is_the_known_one() {
            return Err(Error::LedElsewhere(self.address.clone()));
        }
        match client.ping().await {
            Err(Error::LoginNotSupported)
                if matches!(client.login, Login::Password(_))
                    && self.takes_api_keys(&client.address_led_to()).await? =>
            {
                Err(Error::NeedsApiKey)
            }
            answer => answer,
        }
    }

    fn is_the_known_one(&self) -> bool {
        let urls = [&self.known, &self.address].map(|address| reqwest::Url::parse(address));
        matches!(urls, [Ok(known), Ok(here)] if same_server(&known, &here))
    }

    /// Asked without the login, as OpenSubsonic allows, where the answer to the
    /// login came from: a question without it follows no redirect.
    async fn takes_api_keys(&self, address: &str) -> Result<bool> {
        let url = without_login(address, "getOpenSubsonicExtensions")?;
        let answer = self.http.get(url).send().await;
        let answer = match answer.and_then(reqwest::Response::error_for_status) {
            Ok(answer) => answer.json::<Envelope>().await,
            Err(e) => Err(e),
        };
        match answer.map_err(Error::from) {
            Ok(Envelope { response }) => {
                let extensions = response.open_subsonic_extensions.unwrap_or_default();
                Ok(extensions.iter().any(|e| e.name == "apiKeyAuthentication"))
            }
            // A server without OpenSubsonic does not know the question.
            Err(Error::BadResponse(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// The Subsonic server at `typed`. Without a scheme https is tried first, then
/// http. A certificate the computer does not know and `trust` has not accepted
/// there gives Error::Certificate.
pub async fn find_server(typed: &str, trust: &Trust) -> Result<Server> {
    let typed = typed.trim();
    if let Some((scheme, rest)) = typed.split_once("://") {
        let rest = rest.trim_end_matches('/');
        let address = format!("{}://{rest}", scheme.to_ascii_lowercase());
        check(&address)?;
        return server_at(address, trust).await;
    }
    let typed = typed.trim_end_matches('/');
    let (https, http) = (format!("https://{typed}"), format!("http://{typed}"));
    check(&https)?;
    let error = match server_at(https, trust).await {
        Err(error) if !matches!(error, Error::Certificate(_)) => error,
        found => return found,
    };
    match (server_at(http, trust).await, error) {
        // Over https there is something: it says more than nothing over http.
        (Err(Error::Unreachable(_)), error) => Err(error),
        // The other way round, or both: another program is there.
        (found, _) => found,
    }
}

/// The server of a saved account. One saved with http is asked first, without
/// the login: it may send to https now, and to a certificate the computer does
/// not know (Error::Certificate). Accepted, the https address is the account's
/// from then on; in any other case the address stays the saved one.
pub async fn saved_server(saved: &str, trust: &Trust) -> Result<Server> {
    if saved.starts_with("http:") {
        match find_server(saved, trust).await {
            Ok(server) if trust.accepted_at(&server.address).is_some() => {
                // Its certificate was accepted at that address.
                let known = server.address.clone();
                return Ok(Server { known, ..server });
            }
            // An answer like no other server's without a login: with one it
            // may still be the server of the account.
            Ok(_) | Err(Error::BadResponse(_)) => {}
            Err(error) => return Err(error),
        }
    }
    let address = saved.trim_end_matches('/').to_owned();
    Ok(Server {
        http: http_client(&address, trust, true),
        known: address.clone(),
        address,
        trust: trust.clone(),
    })
}

fn check(address: &str) -> Result<()> {
    let url = reqwest::Url::parse(address).map_err(|e| Error::InvalidAddress(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::InvalidAddress(format!(
            "the scheme {}",
            url.scheme()
        )));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(Error::InvalidAddress("it has more than a path".into()));
    }
    Ok(())
}

/// The server at `address`, or where it sends every request.
async fn server_at(mut address: String, trust: &Trust) -> Result<Server> {
    let known = address.clone();
    // The address to keep although the server sends elsewhere: over http
    // anyone on the way can answer, so only one redirect is believed, to the
    // same server over https.
    let mut kept: Option<String> = None;
    for _ in 0..=10 {
        let http = http_client(&address, trust, true);
        let led_to = match who_is_there(&http, &address).await {
            Ok(led_to) => led_to,
            // The certificate is not that of the server the login goes to.
            Err(Error::Certificate(refused)) if kept.is_some() => {
                return Err(Error::NotSecure(refused.to_string()));
            }
            // The whole address, to go on from there once it is accepted.
            Err(Error::Certificate(mut refused)) => {
                refused.address = address;
                return Err(Error::Certificate(refused));
            }
            Err(error) => return Err(error),
        };
        let Some(next) = led_to else {
            let (address, http) = match kept {
                Some(kept) => {
                    let http = http_client(&kept, trust, true);
                    (kept, http)
                }
                None => (address, http),
            };
            return Ok(Server {
                address,
                known,
                http,
                trust: trust.clone(),
            });
        };
        let secure = |address: &str| address.starts_with("https:");
        if secure(&address) && !secure(&next) {
            return Err(Error::NotSecure("redirected from https to http".into()));
        }
        if !secure(&address) && !(secure(&next) && host(&address) == host(&next)) {
            kept.get_or_insert(address);
        }
        address = next;
    }
    Err(Error::Unreachable("too many redirects".into()))
}

fn host(address: &str) -> Option<String> {
    Some(reqwest::Url::parse(address).ok()?.host_str()?.to_owned())
}

/// The URL of a question anyone may ask.
fn without_login(address: &str, endpoint: &str) -> Result<reqwest::Url> {
    let parameters = [("v", API_VERSION), ("c", CLIENT_NAME), ("f", "json")];
    reqwest::Url::parse_with_params(&format!("{address}/rest/{endpoint}"), parameters)
        .map_err(|e| Error::InvalidAddress(e.to_string()))
}

/// Asks for a ping without a login. None: a Subsonic server is there (it
/// refuses, in its own words); else the address it sends to.
async fn who_is_there(http: &reqwest::Client, address: &str) -> Result<Option<String>> {
    let mut answer = http.get(without_login(address, "ping")?).send().await?;
    if answer.status().is_redirection() {
        let led_to = answer
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|location| answer.url().join(location.to_str().ok()?).ok())
            .and_then(|url| address_of(&url, "ping"));
        // Sent to a page of its own (a login page, say): not Subsonic.
        return match led_to {
            Some(led_to) => Ok(Some(led_to)),
            None => Err(Error::BadResponse("redirected to another page".into())),
        };
    }
    if unavailable(answer.status()) {
        return Err(Error::Unavailable(format!("HTTP {}", answer.status())));
    }
    let mut body = Vec::new();
    while body.len() < ANSWER
        && let Some(part) = answer.chunk().await?
    {
        body.extend_from_slice(&part);
    }
    if String::from_utf8_lossy(&body).contains("subsonic-response") {
        Ok(None)
    } else {
        Err(Error::BadResponse("not a Subsonic answer".into()))
    }
}
