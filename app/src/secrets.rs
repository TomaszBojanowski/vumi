//! Server passwords in the keyring. Inside Flatpak oo7 uses an encrypted
//! file in the app's own data directory, unlocked through the Secret portal.

use std::path::Path;

use gettextrs::gettext;
use gtk::glib;
use oo7::Secret;
use oo7::file::{self, UnlockedKeyring};

use crate::APP_ID;

/// oo7's error is large; boxed, every result of these functions stays small.
type Result<T> = std::result::Result<T, Box<oo7::Error>>;

/// Attributes that identify one saved password.
fn attributes<'a>(server: &'a str, user: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("application", APP_ID),
        ("server", server),
        ("username", user),
    ]
}

pub async fn save_password(server: &str, user: &str, password: &str) -> Result<()> {
    // Translators: the name of the saved password in the keyring (the
    // Passwords app shows it); {server} is the address of the server.
    let label = gettext("Password for {user} on {server}");
    let label = label.replace("{user}", user).replace("{server}", server);
    let attributes = attributes(server, user);
    let keyring = match oo7::Keyring::new().await {
        // Only the file of a sandboxed app gives this error, never the
        // system's keyring.
        Err(oo7::Error::File(e)) if matches!(*e, file::Error::IncorrectSecret) => {
            let key = oo7::ashpd::desktop::secret::retrieve()
                .await
                .map_err(file::Error::from)
                .map_err(oo7::Error::from)?;
            let path = glib::user_data_dir().join("keyrings/default.keyring");
            save_over_unreadable(&path, key.into(), &label, &attributes, password)
                .await
                .map_err(oo7::Error::from)?;
            return Ok(());
        }
        keyring => keyring?,
    };
    keyring
        .create_item(&label, &attributes, password, true)
        .await?;
    Ok(())
}

/// Saves the password in the file at `path` after `IncorrectSecret`. The key
/// of the file is lost when the system's keyring was made anew; nothing in
/// the file can be read then, and it would refuse every new password.
///
/// An empty key says nothing about the file: it may be good, so it stays.
async fn save_over_unreadable(
    path: &Path,
    key: Secret,
    label: &str,
    attributes: &[(&str, &str); 3],
    password: &str,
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
        .create_item(label, attributes, password, true)
        .await?;
    Ok(())
}

pub async fn load_password(server: &str, user: &str) -> Result<Option<String>> {
    let keyring = oo7::Keyring::new().await?;
    let items = keyring.search_items(&attributes(server, user)).await?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let secret = item.secret().await?;
    Ok(Some(
        String::from_utf8_lossy(secret.as_bytes()).into_owned(),
    ))
}

/// Removes the saved password (logging out).
pub async fn delete_password(server: &str, user: &str) -> Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.delete(&attributes(server, user)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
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
                .create_item("old", &attributes("server", "user"), "old", true)
                .await
                .unwrap();
        });
        path
    }

    fn save(path: &Path, key: &str) -> std::result::Result<(), file::Error> {
        let attributes = attributes("server", "user");
        runtime().block_on(save_over_unreadable(
            path,
            Secret::text(key),
            "new",
            &attributes,
            "new",
        ))
    }

    /// The passwords in the file, read with `key`.
    fn passwords(path: &Path, key: &str) -> Vec<String> {
        runtime().block_on(async {
            let keyring = UnlockedKeyring::load(path, Some(Secret::text(key)))
                .await
                .unwrap();
            let items = keyring
                .search_items(&attributes("server", "user"))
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
        let other = attributes("server", "other");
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
