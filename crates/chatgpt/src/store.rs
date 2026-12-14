//! On-disk state under the caller's storage directory:
//!
//! * `chatgpt-host.json`   - the stable `ext_agent_host_id` (not a secret).
//! * `chatgpt-session.bin` - client ID, account identity and tokens, encrypted
//!   with DPAPI (current user) on Windows; written atomically.
//! * `chatgpt-refresh.lock` - transient cross-process refresh lock.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::util::{new_uuid_urn, random_token};
use crate::Error;

const HOST_FILE: &str = "chatgpt-host.json";
const SESSION_FILE: &str = "chatgpt-session.bin";
const LOCK_FILE: &str = "chatgpt-refresh.lock";
const MAGIC: &[u8] = b"OSCHATGPT1\n";
const FLAG_DPAPI: u8 = 1;
#[cfg(not(windows))]
const FLAG_PLAIN: u8 = 0;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Record {
    /// Issued OAuth client ID (persisted as soon as the callback returns it).
    pub client_id: Option<String>,
    pub account: Option<AccountRecord>,
    pub tokens: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AccountRecord {
    pub subject: String,
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified: bool,
    pub name: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    /// Unix seconds.
    pub expires_at: u64,
    /// Unix seconds, if the token endpoint sent `earliest_refresh_at`.
    pub earliest_refresh_at: Option<u64>,
    pub scopes: Vec<String>,
    pub saved_at: u64,
}

impl Tokens {
    pub fn has_scope(&self, s: &str) -> bool {
        self.scopes.iter().any(|x| x == s)
    }
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("id_token", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("client_id", &self.client_id)
            .field("account", &self.account)
            .field("tokens", &self.tokens)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct HostFile {
    ext_agent_host_id: String,
}

pub(crate) struct Store {
    dir: PathBuf,
}

fn io_err(what: &str, e: std::io::Error) -> Error {
    Error::Storage(format!("{what}: {e}"))
}

impl Store {
    pub fn new(dir: &Path) -> Result<Self, Error> {
        fs::create_dir_all(dir).map_err(|e| io_err("creating storage directory", e))?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    pub fn session_path(&self) -> PathBuf {
        self.dir.join(SESSION_FILE)
    }

    /// Load or create the stable per-install host ID.
    pub fn host_id(&self) -> Result<String, Error> {
        let path = self.dir.join(HOST_FILE);
        match fs::read(&path) {
            Ok(bytes) => {
                let h: HostFile = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::Storage(format!("reading host ID: {e}")))?;
                if h.ext_agent_host_id.starts_with("urn:uuid:") {
                    return Ok(h.ext_agent_host_id);
                }
                Err(Error::Storage("host ID file is malformed".into()))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let id = new_uuid_urn()?;
                let json = serde_json::to_vec_pretty(&HostFile {
                    ext_agent_host_id: id.clone(),
                })
                .map_err(|e| Error::Storage(e.to_string()))?;
                atomic_write(&self.dir, &path, &json)?;
                Ok(id)
            }
            Err(e) => Err(io_err("reading host ID", e)),
        }
    }

    pub fn load(&self) -> Result<Record, Error> {
        let bytes = match fs::read(self.session_path()) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Record::default()),
            Err(e) => return Err(io_err("reading session", e)),
        };
        let rest = bytes
            .strip_prefix(MAGIC)
            .ok_or_else(|| Error::Storage("session file has an unknown format".into()))?;
        let (flag, payload) = rest
            .split_first()
            .ok_or_else(|| Error::Storage("session file is truncated".into()))?;
        let plain = unprotect(*flag, payload)?;
        serde_json::from_slice(&plain)
            .map_err(|_| Error::Storage("session file could not be decoded".into()))
    }

    pub fn save(&self, rec: &Record) -> Result<(), Error> {
        let plain = serde_json::to_vec(rec).map_err(|e| Error::Storage(e.to_string()))?;
        let (flag, payload) = protect(&plain)?;
        let mut out = Vec::with_capacity(MAGIC.len() + 1 + payload.len());
        out.extend_from_slice(MAGIC);
        out.push(flag);
        out.extend_from_slice(&payload);
        atomic_write(&self.dir, &self.session_path(), &out)
    }

    /// Cross-process lock serializing refresh-token rotation. Stale locks
    /// (older than 60 s, e.g. from a crashed process) are broken.
    pub fn lock_refresh(&self, wait: Duration) -> Result<LockGuard, Error> {
        let path = self.dir.join(LOCK_FILE);
        let deadline = Instant::now() + wait;
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(LockGuard { path });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| SystemTime::now().duration_since(t).ok())
                        .is_some_and(|age| age > Duration::from_secs(60));
                    if stale {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(Error::Storage(
                            "timed out waiting for another token refresh".into(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(io_err("creating refresh lock", e)),
            }
        }
    }
}

pub(crate) struct LockGuard {
    path: PathBuf,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Write to a temp file in the same directory, fsync, then rename over the
/// target (atomic replace on NTFS and POSIX). Retries briefly because sync
/// tools / AV scanners can hold the target open on Windows.
fn atomic_write(dir: &Path, target: &Path, data: &[u8]) -> Result<(), Error> {
    let tmp = dir.join(format!(
        ".{}.{}-{}.tmp",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("chatgpt"),
        std::process::id(),
        random_token(6)?
    ));
    let result = (|| {
        let mut f = create_private(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        let mut last = None;
        for _ in 0..20 {
            match fs::rename(&tmp, target) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| io_err("writing credentials", e))
}

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

// ---------------------------------------------------------------------------
// Protection at rest.

#[cfg(windows)]
fn protect(plain: &[u8]) -> Result<(u8, Vec<u8>), Error> {
    dpapi::protect(plain).map(|c| (FLAG_DPAPI, c))
}

#[cfg(windows)]
fn unprotect(flag: u8, payload: &[u8]) -> Result<Vec<u8>, Error> {
    if flag != FLAG_DPAPI {
        return Err(Error::Storage(
            "session file is not DPAPI-protected; refusing to load it".into(),
        ));
    }
    dpapi::unprotect(payload)
}

/// Non-Windows fallback: file mode 0600, no encryption (documented limit).
#[cfg(not(windows))]
fn protect(plain: &[u8]) -> Result<(u8, Vec<u8>), Error> {
    Ok((FLAG_PLAIN, plain.to_vec()))
}

#[cfg(not(windows))]
fn unprotect(flag: u8, payload: &[u8]) -> Result<Vec<u8>, Error> {
    match flag {
        FLAG_PLAIN => Ok(payload.to_vec()),
        FLAG_DPAPI => Err(Error::Storage(
            "session file was protected on Windows and cannot be read here".into(),
        )),
        _ => Err(Error::Storage(
            "session file has an unknown protection".into(),
        )),
    }
}

/// Whether tokens are encrypted at rest on this platform.
pub(crate) const PROTECTED_AT_REST: bool = cfg!(windows);

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    use crate::Error;

    /// Extra entropy so other apps running as the same user cannot decrypt
    /// the blob with a bare CryptUnprotectData call. Not a secret.
    const ENTROPY: &[u8] = b"openstage.chatgpt.session.v1";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of cbData
        // bytes that we copy and then free exactly once.
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData as _);
            v
        }
    }

    pub(super) fn protect(plain: &[u8]) -> Result<Vec<u8>, Error> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: input/entropy point at live slices for the call's duration;
        // out is a valid out-pointer.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(Error::Storage(format!(
                "CryptProtectData failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(take(out))
    }

    pub(super) fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, Error> {
        let input = blob(cipher);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: as in `protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(Error::Storage(
                "the saved ChatGPT session could not be decrypted (different Windows user or machine?)"
                    .into(),
            ));
        }
        Ok(take(out))
    }
}
