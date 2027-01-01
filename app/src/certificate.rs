//! Connections that need the user's word: over http, and to a server whose
//! certificate the computer does not trust. The certificate the user trusts is
//! kept with the account, for its address alone.

use std::sync::OnceLock;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};
use subsonic::{Refused, Trust};

/// The settings key of the trusted certificate: its address and its bytes.
const KEY: &str = "trusted-certificate";

/// The certificate the user trusts, for every client and the player's streams.
pub(crate) fn trust() -> &'static Trust {
    static TRUST: OnceLock<Trust> = OnceLock::new();
    TRUST.get_or_init(|| {
        // A certificate the computer trusts took its place.
        let trust =
            Trust::new(|| glib::MainContext::default().invoke(|| crate::settings().reset(KEY)));
        let (address, certificate): (String, Vec<u8>) = crate::settings().get(KEY);
        if !certificate.is_empty() {
            trust.accept(&address, certificate);
        }
        trust
    })
}

/// Keeps what is trusted at `address` for the next starts, or nothing.
pub(crate) fn save(address: &str) {
    let settings = crate::settings();
    match trust().accepted_at(address) {
        Some(certificate) => {
            if let Err(e) = settings.set(KEY, (address, certificate)) {
                eprintln!("Could not keep the trusted certificate: {e}");
            }
        }
        None => settings.reset(KEY),
    }
}

/// Logging out: the next login asks again.
pub(crate) fn forget() {
    trust().forget();
    crate::settings().reset(KEY);
}

/// Asks before the login, an API key or not, goes out unencrypted to the
/// server at `address`.
pub(crate) async fn ask_unencrypted(
    parent: &impl IsA<gtk::Widget>,
    address: &str,
    key: bool,
) -> bool {
    let body = if key {
        gettext(
            // Translators: {address} is the address of the server.
            "Your API key for {address} would be sent in plain text with every request. Anyone on the network could read it and use your account until you delete the key on the server.\n\nConnect this way only on a network you trust, such as your home network.",
        )
    } else {
        gettext(
            // Translators: {address} is the address of the server.
            "Others on the network could see what you play and get into your account on {address}.\n\nConnect this way only on a network you trust, such as your home network.",
        )
    };
    let alert = question(
        &gettext("Connection Is Not Encrypted"),
        &body.replace("{address}", &host_and_port(address)),
        &gettext("Connect Anyway"),
    );
    alert.choose_future(Some(parent)).await == "connect"
}

/// Shows the certificate the client refused and asks whether to trust it; a
/// yes counts from then on (save() keeps it).
pub(crate) async fn ask(parent: &impl IsA<gtk::Widget>, refused: &Refused) -> bool {
    let changed = trust().accepted_at(&refused.address).is_some();
    let address = host_and_port(&refused.address);
    let compare = gettext("Trust it only if the fingerprint is the same as on the server.");
    let (heading, body, fingerprint) = if changed {
        (
            gettext("Server Certificate Has Changed"),
            gettext(
                // Translators: {address} is the address of the server.
                "{address} now has a different certificate. If it was renewed or the server was set up again, this is normal. If not, someone may be posing as your server. Your login details were not sent.\n\nTrust it only if the new fingerprint is the same as on the server.",
            ),
            gettext("New Fingerprint (SHA-256)"),
        )
    } else if let Some(expired) = refused.expired {
        (
            gettext("Server Certificate Has Expired"),
            // Translators: {address} is the address of the server, {date} a date, e.g. "December 25, 2026".
            gettext("The certificate of {address} expired on {date}. If you can, renew it on the server.")
                .replace("{date}", &date(glib::DateTime::from_unix_local(expired as i64).ok()))
                + "\n\n"
                + &compare,
            gettext("Fingerprint (SHA-256)"),
        )
    } else {
        (
            gettext("Unknown Server Certificate"),
            gettext(
                // Translators: {address} is the address of the server.
                "This computer does not recognize the certificate of {address}. If you created it yourself, this is normal. If not, someone may be posing as your server to get into your account.",
            ) + "\n\n"
                + &compare,
            gettext("Fingerprint (SHA-256)"),
        )
    };
    let alert = question(
        &heading,
        &body.replace("{address}", &address),
        &gettext("Trust and Connect"),
    );
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let row = |title: &str, value: &str| {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(value)
            // The issuer is whatever the certificate says: plain text.
            .use_markup(false)
            .css_classes(["property"])
            .build();
        list.append(&row);
        row
    };
    let fingerprint = row(&fingerprint, &in_lines(&sha256(&refused.certificate)));
    fingerprint.set_subtitle_selectable(true);
    fingerprint.add_css_class("fingerprint");
    if let Some(certificate) = read(&refused.certificate) {
        let issuer: Option<String> = certificate.property("issuer-name");
        let until: Option<glib::DateTime> = certificate.property("not-valid-after");
        row(&gettext("Issued By"), name_in(&issuer.unwrap_or_default()));
        row(
            &gettext("Valid Until"),
            &date(until.and_then(|time| time.to_local().ok())),
        );
    }
    alert.set_extra_child(Some(&list));
    if alert.choose_future(Some(parent)).await != "connect" {
        return false;
    }
    trust().accept(&refused.address, refused.certificate.clone());
    true
}

/// A question whose safe answer is the default one.
fn question(heading: &str, body: &str, yes: &str) -> adw::AlertDialog {
    let alert = adw::AlertDialog::new(Some(heading), Some(body));
    alert.add_responses(&[("cancel", &gettext("Don’t Connect")), ("connect", yes)]);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    alert
}

/// The server as the user knows it: "nas.local:4533".
fn host_and_port(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

/// The fingerprint as openssl and browsers write it: "56:FE:2B:…".
fn sha256(certificate: &[u8]) -> String {
    let sum = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, certificate);
    let sum = sum.map(|sum| sum.to_uppercase()).unwrap_or_default();
    let pairs: Vec<&str> = (0..sum.len()).step_by(2).map(|i| &sum[i..i + 2]).collect();
    pairs.join(":")
}

/// Four lines of eight pairs, each able to break in its middle where the
/// window is narrow and the text large.
fn in_lines(fingerprint: &str) -> String {
    let pairs: Vec<&str> = fingerprint.split(':').collect();
    let lines: Vec<String> = pairs
        .chunks(8)
        .map(|line| {
            let halves: Vec<String> = line.chunks(4).map(|half| half.join(":")).collect();
            halves.join(":\u{200b}")
        })
        .collect();
    lines.join("\n")
}

fn read(certificate: &[u8]) -> Option<gio::TlsCertificate> {
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        glib::base64_encode(certificate)
    );
    gio::TlsCertificate::from_pem(&pem).ok()
}

/// The common name in "CN=Home server,O=Home", or all of it without one.
fn name_in(name: &str) -> &str {
    name.split(',')
        .find_map(|part| part.trim().strip_prefix("CN="))
        .unwrap_or(name)
}

fn date(time: Option<glib::DateTime>) -> String {
    // Translators: a date in words, "December 25, 2027"; the letters are those
    // of strftime (%B the month, %-e the day, %Y the year).
    // xgettext:no-c-format
    let format = gettext("%B %-e, %Y");
    time.and_then(|time| time.format(&format).ok())
        .map(String::from)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::playbin_tests::{run_until, tls};

    #[test]
    fn the_fingerprint_is_written_as_openssl_writes_it() {
        assert!(sha256(b"abc").starts_with("BA:78:16:BF:8F:01:CF:EA:41"));
        assert_eq!(sha256(b"abc").len(), 95);
        let lines = in_lines(&sha256(b"abc"));
        assert_eq!(lines.lines().count(), 4);
        assert!(lines.starts_with("BA:78:16:BF:\u{200b}8F:01:CF:EA\n41"));
    }

    #[test]
    fn the_server_is_named_without_the_scheme_and_the_path() {
        assert_eq!(
            host_and_port("https://nas.local:4533/music"),
            "nas.local:4533"
        );
        assert_eq!(host_and_port("http://[::1]:4533"), "[::1]:4533");
    }

    #[test]
    fn the_issuer_is_its_common_name() {
        assert_eq!(name_in("CN=Home server,O=Home"), "Home server");
        assert_eq!(name_in("O=Home"), "O=Home");
    }

    /// Run by playbin_tests.rs, which has the settings in memory.
    pub(crate) fn the_trusted_certificate_is_kept_until_it_is_not_needed(
        certificates: &tls::Certificates,
        failures: &mut Vec<String>,
    ) {
        let kept = || crate::settings().get::<(String, Vec<u8>)>(KEY);
        let own = certificates.self_signed("kept");
        let server = tls::Server::https(&own);
        let address = server.url("https");
        trust().accept(&address, own.der.clone());
        save(&address);
        if kept() != (address.clone(), own.der.clone()) {
            failures.push("the trusted certificate was not kept".into());
        }
        // Another account, with nothing to trust.
        save("https://music.example.com");
        if !kept().1.is_empty() {
            failures.push("a certificate was kept for another address".into());
        }
        save(&address);
        forget();
        if !kept().1.is_empty() || trust().accepted_at(&address).is_some() {
            failures.push("logging out kept the certificate".into());
        }
        // The computer trusts the server's new one.
        trust().accept(&address, own.der);
        save(&address);
        server.set_certificate(&certificates.trusted("normal"));
        let client = subsonic::Client::with_trust(&address, "user", "password", trust());
        let ping = crate::runtime().block_on(client.ping());
        let gone = run_until(std::time::Duration::from_secs(5), || kept().1.is_empty());
        if ping.is_err() || !gone {
            failures.push(format!(
                "a normal certificate: {:?}, consent gone {gone}",
                ping.err()
            ));
        }
    }
}
