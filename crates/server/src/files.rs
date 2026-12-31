//! Files that only their owner may read.

use std::error::Error;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// 32 random bytes, written in hex.
const TOKEN_LENGTH: usize = 64;

/// Makes a folder that only its owner can open.
pub(crate) fn make_private(folder: &Path) -> Result {
    if folder.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(folder)?)
}

/// Saves a new file that only its owner can read. Never replaces one. On
/// Windows it gets the folder's permissions.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> Result {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(content)?;
    Ok(file.sync_all()?)
}

/// Refuses a file that every user of the machine can read.
fn check_private(path: &Path) -> Result {
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(path)?);
        if mode & 0o007 != 0 {
            return Err("every user of this machine can open it; use chmod 600 on it".into());
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Leaves out the invisible mark that some Windows programs put at the start of
/// a UTF-8 file.
pub(crate) fn without_mark(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// Reads the passphrase that a service can't ask anyone for.
///
/// Errors don't repeat the path, in case it is the passphrase itself.
pub(crate) fn passphrase(path: &Path, folder: &Path) -> Result<Zeroizing<String>> {
    let explained = |error: Box<dyn Error>| format!("the passphrase file can't be used: {error}");
    let read = || -> Result<Zeroizing<String>> {
        // Together they would be no safer than a key without a passphrase.
        if path.canonicalize()?.starts_with(folder.canonicalize()?) {
            return Err("it is in the same folder as the keys; keep it somewhere else".into());
        }
        check_private(path)?;
        let bytes = Zeroizing::new(std::fs::read(path)?);
        let text = std::str::from_utf8(without_mark(&bytes));
        let text = text.map_err(|_| "it isn't plain text; save it as UTF-8")?;
        Ok(Zeroizing::new(text.to_owned()))
    };
    let text = read().map_err(explained)?;
    let line = text.strip_suffix('\n').unwrap_or(&text);
    Ok(Zeroizing::new(
        line.strip_suffix('\r').unwrap_or(line).to_owned(),
    ))
}

pub(crate) fn token_file(folder: &Path) -> PathBuf {
    folder.join("api-token")
}

/// The token that every call to the API needs. Made the first time.
pub(crate) fn token(folder: &Path) -> Result<Zeroizing<String>> {
    let path = token_file(folder);
    let token = match std::fs::read_to_string(&path) {
        Ok(token) => Zeroizing::new(token),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mut random = Zeroizing::new([0; TOKEN_LENGTH / 2]);
            getrandom::fill(random.as_mut())
                .map_err(|_| "this machine gave no random numbers to make a token from")?;
            let mut token = Zeroizing::new(String::with_capacity(TOKEN_LENGTH));
            for byte in random.iter() {
                token.push_str(&format!("{byte:02x}"));
            }
            write_private(&path, token.as_bytes())?;
            return Ok(token);
        }
        Err(error) => return Err(error.into()),
    };
    check_private(&path).map_err(|error| format!("the api-token file isn't safe: {error}"))?;
    let token = Zeroizing::new(token.trim().to_owned());
    if token.len() != TOKEN_LENGTH || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("the api-token file is damaged; delete it, and Tela makes a new one".into());
    }
    Ok(token)
}
