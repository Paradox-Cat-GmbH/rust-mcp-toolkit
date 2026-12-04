//! Single-component filenames and a pinned directory descriptor: no path walks.
#[cfg(unix)]
use super::rest::DOWNLOAD_LIMIT;
use super::rest::Jira;
#[cfg(unix)]
use std::fs::File;
use std::{path::PathBuf, sync::Arc};

pub(crate) struct Root {
    #[cfg(unix)]
    directory: File,
    #[cfg(unix)]
    path: PathBuf,
}

impl Root {
    pub(crate) fn inheritance(&self) -> anyhow::Result<(std::fs::File, String)> {
        #[cfg(unix)]
        {
            Ok((
                self.directory.try_clone()?,
                self.path
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("Download root must be UTF-8"))?
                    .to_owned(),
            ))
        }
        #[cfg(not(unix))]
        {
            anyhow::bail!(
                "Attachment downloads require Unix descriptor-relative filesystem support"
            )
        }
    }
}

pub(crate) fn from_inherited(file: std::fs::File, path: String) -> anyhow::Result<Arc<Root>> {
    #[cfg(unix)]
    {
        anyhow::ensure!(
            file.metadata()?.is_dir(),
            "Inherited download root is not a directory"
        );
        Ok(Arc::new(Root {
            directory: file,
            path: PathBuf::from(path),
        }))
    }
    #[cfg(not(unix))]
    {
        let _ = (file, path);
        anyhow::bail!("Attachment downloads require Unix descriptor-relative filesystem support")
    }
}

pub(crate) fn open_root(path: &str) -> anyhow::Result<Arc<Root>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let path = std::path::Path::new(path)
            .canonicalize()
            .map_err(|error| anyhow::anyhow!("Cannot resolve download root: {}", error.kind()))?;
        anyhow::ensure!(
            path.to_str().is_some(),
            "Download root must be UTF-8 for saved absolute paths"
        );
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|error| {
                anyhow::anyhow!("Cannot open download root directory: {}", error.kind())
            })?;
        Ok(Arc::new(Root {
            directory: file,
            path,
        }))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        anyhow::bail!("Attachment downloads require Unix descriptor-relative filesystem support")
    }
}

#[cfg(unix)]
struct Pending {
    root: Arc<Root>,
    name: std::ffi::CString,
    file: tokio::fs::File,
    committed: bool,
}
#[cfg(unix)]
impl Pending {
    fn destination_matches(&self) -> Result<bool, String> {
        use std::os::fd::AsRawFd;
        let mut opened = std::mem::MaybeUninit::<libc::stat>::uninit();
        let mut named = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: both descriptors and the CString are owned by `self`, and
        // each output is initialized only when its corresponding libc call succeeds.
        unsafe {
            if libc::fstat(self.file.as_raw_fd(), opened.as_mut_ptr()) != 0 {
                return Err("Cannot inspect saved attachment file".into());
            }
            if libc::fstatat(
                self.root.directory.as_raw_fd(),
                self.name.as_ptr(),
                named.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            ) != 0
            {
                return if std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound {
                    Ok(false)
                } else {
                    Err("Cannot inspect download destination".into())
                };
            }
            let (opened, named) = (opened.assume_init(), named.assume_init());
            Ok(
                (opened.st_dev, opened.st_ino) == (named.st_dev, named.st_ino)
                    && named.st_mode & libc::S_IFMT == libc::S_IFREG,
            )
        }
    }
}
#[cfg(unix)]
impl Drop for Pending {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        if !self.committed && self.destination_matches() == Ok(true) {
            // Best-effort ownership-aware cleanup: never unlink a known
            // replacement. Check+unlink is not atomic against concurrent local
            // mutation; no pathname API can freeze other filesystem actors.
            // SAFETY: `directory` and `name` are retained by `self`; the open
            // directory descriptor remains live and the CString is NUL-terminated.
            unsafe {
                libc::unlinkat(self.root.directory.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

fn validate_request(id: &str, filename: &str) -> Result<(), String> {
    if !id.parse::<u64>().is_ok_and(|id| id > 0) || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("attachment id must be a positive integer".into());
    }
    if filename.is_empty()
        || filename.len() > 128
        || !filename.as_bytes()[0].is_ascii_alphanumeric()
        || !filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err("filename must be a single ASCII basename (letters, digits, dot, underscore, hyphen), beginning with a letter or digit".into());
    }
    Ok(())
}

#[cfg(unix)]
async fn fetch_response(
    jira: &Jira,
    id: &str,
    body: &mut cmd_mcp::ResponseTail,
) -> Result<reqwest::Response, String> {
    let metadata = jira
        .json(
            &format!("/rest/api/2/attachment/{id}"),
            &Default::default(),
            body,
        )
        .await?;
    let content = metadata
        .get("content")
        .and_then(serde_json::Value::as_str)
        .ok_or("Attachment metadata has no content URL")?;
    let response = jira.attachment(content, id).await?;
    if response
        .content_length()
        .is_some_and(|length| length > DOWNLOAD_LIMIT as u64)
    {
        return Err("Attachment exceeds 25 MiB".into());
    }
    Ok(response)
}

#[cfg(unix)]
fn create_pending(root: Arc<Root>, filename: &str) -> Result<Pending, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = std::ffi::CString::new(filename).map_err(|_| "Invalid filename")?;
    // SAFETY: `root` owns a live directory descriptor and `name` is a valid
    // NUL-terminated basename; openat returns either a new descriptor or -1.
    let fd = unsafe {
        libc::openat(
            root.directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(match std::io::Error::last_os_error().kind() {
            std::io::ErrorKind::AlreadyExists => "Cannot create download: destination already exists (files and symlinks are never overwritten)".into(),
            std::io::ErrorKind::PermissionDenied => "Cannot create download: permission denied in pinned root".into(),
            kind => format!("Cannot create download in pinned root: {kind}"),
        });
    }
    // SAFETY: `fd` is the new descriptor returned by the successful openat
    // above, and this call transfers its ownership into `File` exactly once.
    let file = unsafe { File::from_raw_fd(fd) };
    Ok(Pending {
        root,
        name,
        file: tokio::fs::File::from_std(file),
        committed: false,
    })
}

#[cfg(unix)]
async fn receive_response(
    pending: &mut Pending,
    response: &mut reqwest::Response,
) -> Result<usize, String> {
    use tokio::io::AsyncWriteExt;
    let mut size = 0usize;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Attachment response read failed")?
    {
        size = size.saturating_add(chunk.len());
        if size > DOWNLOAD_LIMIT {
            return Err("Attachment exceeds 25 MiB".into());
        }
        pending
            .file
            .write_all(&chunk)
            .await
            .map_err(|_| "Attachment write failed")?;
    }
    pending
        .file
        .flush()
        .await
        .map_err(|_| "Attachment flush failed")?;
    let verified = pending
        .file
        .metadata()
        .await
        .map_err(|_| "Cannot verify saved attachment size")?
        .len();
    if verified != size as u64 {
        return Err("Saved attachment byte count does not match downloaded bytes".into());
    }
    Ok(size)
}

#[cfg(unix)]
fn verify_pending(pending: &Pending) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let pinned = pending
        .root
        .directory
        .metadata()
        .map_err(|_| "Cannot inspect pinned download root")?;
    let named = pending
        .root
        .path
        .metadata()
        .map_err(|_| "Download root pathname changed; owned partial cleanup attempted")?;
    if (pinned.dev(), pinned.ino()) != (named.dev(), named.ino()) {
        return Err("Download root pathname changed; owned partial cleanup attempted".into());
    }
    if !pending.destination_matches()? {
        return Err("Download destination changed; replacement left untouched".into());
    }
    Ok(())
}

pub(crate) async fn download(
    jira: &Jira,
    root: Arc<Root>,
    id: &str,
    filename: &str,
    body: &mut cmd_mcp::ResponseTail,
) -> Result<(PathBuf, usize), String> {
    validate_request(id, filename)?;
    #[cfg(unix)]
    {
        let mut response = fetch_response(jira, id, body).await?;
        let mut pending = create_pending(root, filename)?;
        let size = receive_response(&mut pending, &mut response).await?;
        verify_pending(&pending)?;
        let path = pending.root.path.join(filename);
        pending.committed = true;
        Ok((path, size))
    }
    #[cfg(not(unix))]
    {
        let _ = (jira, root, body);
        Err("Attachment downloads are unsupported on this platform".into())
    }
}
