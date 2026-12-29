//! `ServiceLocator`: one resolver for bundled sibling binaries and signed data-dir bundles.
//!
//! Resolution order (offline first): `<services_dir>/<id>` then
//! `<data_dir>/services/<id>/<version>/`. Nothing executes at construction time; downloaded
//! bundles go through a [`BundleVerifier`] before the supervisor may spawn them.

use std::path::{Path, PathBuf};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Bundled services directory: contains the `<id>` sibling executables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundledRoot(pub PathBuf);

/// User data directory (`<data_dir>/services/<id>/<ver>/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDir(pub PathBuf);

/// Service identifier (e.g. `scode-pdf`). `[A-Za-z0-9._-]+`, no path separators.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServiceId(pub String);

impl ServiceId {
    /// Validates and builds an id.
    pub fn new(id: impl Into<String>) -> ScodeResult<Self> {
        let id = id.into();
        let valid = !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
            && !id.starts_with('.');
        if valid {
            Ok(Self(id))
        } else {
            Err(ScodeError::new(
                ErrorCode::Parse,
                format!("invalid service id {id:?}"),
            ))
        }
    }

    /// The id string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ServiceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a resolved service binary came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceOrigin {
    /// Bundled sibling (`<services_dir>/<id>`), first-party, offline.
    Bundled,
    /// Downloaded bundle under the data dir; must pass the [`BundleVerifier`].
    Downloaded,
}

/// A resolved service executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedService {
    /// Absolute path of the executable.
    pub path: PathBuf,
    /// `bundled` or `<ver>` for downloaded bundles.
    pub version: &'static str,
    /// Origin.
    pub origin: ServiceOrigin,
}

/// Verifies a downloaded bundle directory before anything from it is executed.
pub trait BundleVerifier: Send + Sync {
    /// Returns `Ok(())` when the bundle at `path` is authentic and untampered.
    fn verify(&self, path: &Path) -> ScodeResult<()>;
}

/// Accepts every bundle (tests only).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoVerifier;

impl BundleVerifier for NoVerifier {
    fn verify(&self, _path: &Path) -> ScodeResult<()> {
        Ok(())
    }
}

/// Ed25519 bundle signature check. **Stub**: no signing key exists on this box, so it always
/// answers `E_UNSUPPORTED`; downloaded bundles are therefore refused until a key is provisioned
/// (Decision 54: offline root key held by the owner).
#[derive(Clone, Copy, Debug, Default)]
pub struct Ed25519Verifier;

impl BundleVerifier for Ed25519Verifier {
    fn verify(&self, path: &Path) -> ScodeResult<()> {
        Err(ScodeError::new(
            ErrorCode::Unsupported,
            "ed25519 bundle verification is not provisioned",
        )
        .with_detail(format!("no signing key configured; refusing {path:?}")))
    }
}

/// Resolves service executables.
#[derive(Clone)]
pub struct ServiceLocator {
    bundled_root: PathBuf,
    data_dir: PathBuf,
    verifier: std::sync::Arc<dyn BundleVerifier>,
}

impl ServiceLocator {
    /// New locator. No I/O happens here.
    pub fn new(bundled_root: BundledRoot, data_dir: DataDir) -> Self {
        Self::with_verifier(bundled_root, data_dir, std::sync::Arc::new(Ed25519Verifier))
    }

    /// New locator with an explicit verifier for downloaded bundles.
    pub fn with_verifier(
        bundled_root: BundledRoot,
        data_dir: DataDir,
        verifier: std::sync::Arc<dyn BundleVerifier>,
    ) -> Self {
        Self {
            bundled_root: bundled_root.0,
            data_dir: data_dir.0,
            verifier,
        }
    }

    /// The bundled services directory.
    #[must_use]
    pub fn services_dir(&self) -> &Path {
        &self.bundled_root
    }

    /// The data dir.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Resolves `id` at `version` (`None` = newest available). Bundled siblings win.
    pub fn resolve(&self, id: &ServiceId, version: Option<&str>) -> ScodeResult<ResolvedService> {
        let bundled = self.bundled_root.join(id.as_str());
        if is_executable_file(&bundled) {
            return Ok(ResolvedService {
                path: bundled,
                version: "bundled",
                origin: ServiceOrigin::Bundled,
            });
        }
        let base = self.data_dir.join("services").join(id.as_str());
        let versions = self.download_versions(&base)?;
        let chosen = match version {
            Some(requested) => versions
                .iter()
                .find(|found| found.as_str() == requested)
                .ok_or_else(|| {
                    ScodeError::new(
                        ErrorCode::NotFound,
                        format!("service {id} version {requested} not found"),
                    )
                })?,
            None => versions.last().ok_or_else(|| {
                ScodeError::new(ErrorCode::NotFound, format!("service {id} not found"))
            })?,
        };
        let dir = base.join(chosen);
        self.verifier.verify(&dir)?;
        let path = dir.join(id.as_str());
        if !is_executable_file(&path) {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("service {id} {chosen}: executable missing"),
            ));
        }
        Ok(ResolvedService {
            path,
            version: "downloaded",
            origin: ServiceOrigin::Downloaded,
        })
    }

    /// Lists downloaded versions of `id` under the data dir, sorted.
    pub fn download_versions(&self, base: &Path) -> ScodeResult<Vec<String>> {
        let entries = match std::fs::read_dir(base) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut versions = Vec::new();
        for entry in entries {
            let entry = entry.map_err(ScodeError::from)?;
            if entry.file_type().map_err(ScodeError::from)?.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                versions.push(name.to_owned());
            }
        }
        versions.sort_by(|a, b| version_key(a).cmp(&version_key(b)));
        Ok(versions)
    }
}

/// Sort key of a version directory: dot-separated components compared numerically when both
/// are numbers (`1.10.0` after `1.9.0`), otherwise as text.
fn version_key(version: &str) -> Vec<Component<'_>> {
    version
        .split('.')
        .map(|part| match part.parse::<u64>() {
            Ok(number) => Component::Number(number, part),
            Err(_) => Component::Text(part),
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Component<'a> {
    Text(&'a str),
    Number(u64, &'a str),
}

impl std::fmt::Debug for ServiceLocator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceLocator")
            .field("bundled_root", &self.bundled_root)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let bundled = root.path().join("app");
        let data = root.path().join("data");
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::create_dir_all(data.join("services/pdf/1.0.0")).unwrap();
        std::fs::create_dir_all(data.join("services/pdf/1.2.0")).unwrap();
        let exe = data.join("services/pdf/1.2.0/pdf");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        (root, bundled, data)
    }

    #[test]
    fn id_validation() {
        assert!(ServiceId::new("scode-pdf").is_ok());
        assert!(ServiceId::new("a/b").is_err());
        assert!(ServiceId::new("").is_err());
        assert!(ServiceId::new(".hidden").is_err());
    }

    #[test]
    fn newest_version_is_numeric_not_lexical() {
        let (_root, bundled, data) = tree();
        for version in ["1.10.0", "1.9.0"] {
            let dir = data.join("services/pdf").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("pdf");
            std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let lax = ServiceLocator::with_verifier(
            BundledRoot(bundled),
            DataDir(data),
            std::sync::Arc::new(NoVerifier),
        );
        let id = ServiceId::new("pdf").unwrap();
        let newest = lax.resolve(&id, None).unwrap();
        assert_eq!(
            newest.path.parent().unwrap().file_name().unwrap(),
            "1.10.0",
            "versions sorted as text: 1.10.0 must be newer than 1.9.0"
        );
        assert_eq!(
            lax.resolve(&id, Some("1.10.0"))
                .unwrap()
                .path
                .parent()
                .unwrap()
                .file_name()
                .unwrap(),
            "1.10.0"
        );
    }

    #[test]
    fn bundled_wins_and_download_needs_verifier() {
        let (_root, bundled, data) = tree();
        std::fs::write(bundled.join("pdf"), b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(bundled.join("pdf"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let id = ServiceId::new("pdf").unwrap();
        let strict = ServiceLocator::new(BundledRoot(bundled.clone()), DataDir(data.clone()));
        let resolved = strict.resolve(&id, None).unwrap();
        assert_eq!(resolved.origin, ServiceOrigin::Bundled);
        assert_eq!(resolved.version, "bundled");

        std::fs::remove_file(bundled.join("pdf")).unwrap();
        let strict_err = strict.resolve(&id, None).unwrap_err();
        assert_eq!(strict_err.code, ErrorCode::Unsupported);

        let lax = ServiceLocator::with_verifier(
            BundledRoot(bundled),
            DataDir(data),
            std::sync::Arc::new(NoVerifier),
        );
        let newest = lax.resolve(&id, None).unwrap();
        assert_eq!(newest.path.file_name().unwrap(), "pdf");
        assert_eq!(newest.path.parent().unwrap().file_name().unwrap(), "1.2.0");
        assert_eq!(
            lax.resolve(&id, Some("1.0.0")).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert_eq!(
            lax.resolve(&ServiceId::new("nope").unwrap(), None)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
    }
}
