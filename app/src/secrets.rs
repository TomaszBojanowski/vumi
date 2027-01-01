//! Server passwords and API keys in the keyring. Inside Flatpak oo7 uses an
//! encrypted file in the app's own data directory, unlocked through the Secret
//! portal.

use std::collections::HashMap;
use std::path::Path;

use gettextrs::gettext;
use gtk::glib;
use oo7::Secret;
use oo7::file::{self, UnlockedKeyring};
use subsonic::Login;

use crate::APP_ID;

/// oo7's error is large; boxed, every result of these functions stays small.
type Result<T> = std::result::Result<T, Box<oo7::Error>>;

/// The attribute of an API key. A password has none: it must never be taken
/// for a key, which goes out as it is.
const KEY: (&str, &str) = ("login", "api-key");

type Attributes<'a> = HashMap<&'a str, &'a str>;

/// Attributes that identify the saved login of one account.
fn account<'a>(server: &'a str, user: &'a str) -> Attributes<'a> {
    HashMap::from([
        ("application", APP_ID),
        ("server", server),
        ("username", user),
    ])
}

/// The attributes `login` is saved with.
fn attributes<'a>(server: &'a str, user: &'a str, login: &Login) -> Attributes<'a> {
    let mut attributes = account(server, user);
    if matches!(login, Login::ApiKey(_)) {
        attributes.extend([KEY]);
    }
    attributes
}

fn is_key(attributes: &HashMap<String, String>) -> bool {
    attributes.get(KEY.0).is_some_and(|kind| kind == KEY.1)
}

pub async fn save_login(server: &str, user: &str, login: &Login) -> Result<()> {
    let label = match login {
        // Translators: the name of the saved password in the keyring (the
        // Passwords app shows it); {server} is the address of the server.
        Login::Password(_) => gettext("Password for {user} on {server}"),
        // Translators: the name of the saved API key in the keyring (the
        // Passwords app shows it); {server} is the address of the server.
        Login::ApiKey(_) => gettext("API key for {user} on {server}"),
    };
    let label = label.replace("{user}", user).replace("{server}", server);
    match oo7::Keyring::new().await {
        // Only the file of a sandboxed app gives this error, never the
        // system's keyring.
        Err(oo7::Error::File(e)) if matches!(*e, file::Error::IncorrectSecret) => {
            let key = oo7::ashpd::desktop::secret::retrieve()
                .await
                .map_err(file::Error::from)
                .map_err(oo7::Error::from)?;
            let path = glib::user_data_dir().join("keyrings/default.keyring");
            let attributes = attributes(server, user, login);
            save_over_unreadable(&path, key.into(), &label, &attributes, login)
                .await
                .map_err(oo7::Error::from)?;
            Ok(())
        }
        keyring => save_in(&keyring?, &label, server, user, login).await,
    }
}

async fn save_in(
    keyring: &oo7::Keyring,
    label: &str,
    server: &str,
    user: &str,
    login: &Login,
) -> Result<()> {
    // The new item takes the place of one with the same attributes: a password
    // would stay beside an API key.
    let account = account(server, user);
    for item in keyring.search_items(&account).await? {
        if is_key(&item.attributes().await?) != matches!(login, Login::ApiKey(_)) {
            keyring.delete(&account).await?;
            break;
        }
    }
    let attributes = attributes(server, user, login);
    keyring
        .create_item(label, &attributes, secret(login), true)
        .await?;
    Ok(())
}

fn secret(login: &Login) -> &str {
    match login {
        Login::Password(secret) | Login::ApiKey(secret) => secret,
    }
}

/// Saves the login in the file at `path` after `IncorrectSecret`. The key
/// of the file is lost when the system's keyring was made anew; nothing in
/// the file can be read then, and it would refuse every new password.
///
/// An empty key says nothing about the file: it may be good, so it stays.
async fn save_over_unreadable(
    path: &Path,
    key: Secret,
    label: &str,
    attributes: &Attributes<'_>,
    login: &Login,
) -> std::result::Result<(), file::Error> {
    if key.is_empty() {
        return Err(file::Error::IncorrectSecret);
    }
    let keyring = match UnlockedKeyring::load(path, Some(key.clone())).await {
        Err(file::Error::IncorrectSecret) => {
            tokio::fs::remove_file(path).await?;
            UnlockedKeyring::load(path, Some(key)).await?
        }
        keyring => keyring?,
    };
    keyring
        .create_item(label, attributes, secret(login), true)
        .await?;
    Ok(())
}

pub async fn load_login(server: &str, user: &str) -> Result<Option<Login>> {
    load_from(&oo7::Keyring::new().await?, server, user).await
}

async fn load_from(keyring: &oo7::Keyring, server: &str, user: &str) -> Result<Option<Login>> {
    let items = keyring.search_items(&account(server, user)).await?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let secret = item.secret().await?;
    let secret = String::from_utf8_lossy(secret.as_bytes()).into();
    Ok(Some(if is_key(&item.attributes().await?) {
        Login::ApiKey(secret)
    } else {
        Login::Password(secret)
    }))
}

/// Removes the saved login (logging out).
pub async fn delete_login(server: &str, user: &str) -> Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.delete(&account(server, user)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::RwLock;

    use super::*;
    use crate::runtime;

    const OLD_KEY: &str = "the key the file was made with, long enough";
    const NEW_KEY: &str = "the key of a keyring made anew, long enough";

    /// A file with one password, saved with `OLD_KEY`.
    fn saved(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vumi-secrets-{}-{name}", std::process::id()));
        let path = dir.join("default.keyring");
        runtime().block_on(async {
            let keyring = UnlockedKeyring::load(&path, Some(Secret::text(OLD_KEY)))
                .await
                .unwrap();
            keyring
                .create_item("old", &account("server", "user"), "old", true)
                .await
                .unwrap();
        });
        path
    }

    fn save(path: &Path, key: &str) -> std::result::Result<(), file::Error> {
        runtime().block_on(save_over_unreadable(
            path,
            Secret::text(key),
            "new",
            &account("server", "user"),
            &Login::from("new"),
        ))
    }

    /// The passwords in the file, read with `key`.
    fn passwords(path: &Path, key: &str) -> Vec<String> {
        runtime().block_on(async {
            let keyring = UnlockedKeyring::load(path, Some(Secret::text(key)))
                .await
                .unwrap();
            let items = keyring
                .search_items(&account("server", "user"))
                .await
                .unwrap();
            items
                .iter()
                .map(|i| String::from_utf8(i.secret().to_vec()).unwrap())
                .collect()
        })
    }

    #[test]
    fn a_file_whose_key_is_lost_gives_way_to_the_new_password() {
        let path = saved("lost");
        save(&path, NEW_KEY).unwrap();
        assert_eq!(passwords(&path, NEW_KEY), ["new"]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// The account of "user", saved by an older Vumi, then with a key and with
    /// a password again.
    #[test]
    fn a_password_and_an_api_key_are_never_taken_for_each_other() {
        let path = saved("kinds");
        let secret = Secret::text(OLD_KEY);
        runtime().block_on(async {
            let file = UnlockedKeyring::load(&path, Some(secret.clone())).await;
            let file = file::Keyring::Unlocked(file.unwrap());
            let keyring = oo7::Keyring::File(Arc::new(RwLock::new(Some(file))), secret);
            let loaded = async || load_from(&keyring, "server", "user").await.unwrap();
            assert!(loaded().await == Some(Login::Password("old".into())));
            for login in [Login::ApiKey("key".into()), Login::Password("new".into())] {
                save_in(&keyring, "label", "server", "user", &login)
                    .await
                    .unwrap();
                assert!(loaded().await == Some(login));
                let items = keyring.search_items(&account("server", "user")).await;
                assert_eq!(items.unwrap().len(), 1);
            }
        });
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_empty_key_leaves_the_file_alone() {
        let path = saved("empty");
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(save(&path, ""), Err(file::Error::IncorrectSecret)));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_damaged_file_stays() {
        let path = saved("damaged");
        std::fs::write(&path, b"not a keyring").unwrap();
        assert!(save(&path, NEW_KEY).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"not a keyring");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_right_key_the_second_time_keeps_the_file() {
        let path = saved("right");
        let other = account("server", "other");
        let open = || UnlockedKeyring::load(&path, Some(Secret::text(OLD_KEY)));
        runtime().block_on(async {
            let keyring = open().await.unwrap();
            keyring
                .create_item("other", &other, "other", true)
                .await
                .unwrap();
        });
        save(&path, OLD_KEY).unwrap();
        assert_eq!(passwords(&path, OLD_KEY), ["new"]);
        // The password of another account is still there.
        let kept = runtime().block_on(async { open().await.unwrap().search_items(&other).await });
        assert_eq!(kept.unwrap().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
