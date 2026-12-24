//! Consent receipts and the `.scx` container.
//!
//! The receipt is the VeloFiles `.vf-approved` idea (MIT): what was approved is a fingerprint of
//! the exact package plus the capability set, recorded at approval time and re-checked on load,
//! so a changed package or a silently widened capability set needs fresh consent. The envelope
//! and signature verification are scode's (`docs/prd/070-extensions.md` §7): Ed25519 over the
//! package, roots shipped with the app. This crate carries no signing key, so the verifier is a
//! trait with a stub implementation; the real one arrives with `services/scode-ext-host`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};

use crate::capability::{Capability, check_distinct};
use crate::manifest::{self, Manifest};
use crate::scope::{MAX_SCOPE_BYTES, Scope};

/// Maximum receipts kept in memory.
pub const MAX_RECEIPTS: usize = 1024;
/// Maximum NDJSON log size.
pub const MAX_LOG_BYTES: usize = 1024 * 1024;
/// Maximum one NDJSON line.
pub const MAX_LINE_BYTES: usize = 4096;
/// Maximum extension name length.
pub const MAX_NAME_BYTES: usize = 64;
/// Maximum package digest length (`<algorithm>:<hex>`).
pub const MAX_DIGEST_BYTES: usize = 192;
/// The `.scx` magic (4 bytes).
pub const SCX_MAGIC: [u8; 4] = *b"SCX1";
/// The `.scx` header size: magic + three `u32` little-endian lengths.
pub const SCX_HEADER_BYTES: usize = 16;
/// Maximum component size inside `.scx` (PRD §5: entry max 20 MB).
pub const MAX_COMPONENT_BYTES: usize = 20 * 1024 * 1024;
/// Maximum signature envelope size.
pub const MAX_SIGNATURE_BYTES: usize = 4096;

/// Who granted the capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// A person approved it in the permissions UI.
    User,
    /// A workspace policy granted it.
    Policy,
}

/// One granted capability, bound to the exact package bytes (their digest), the version and a
/// scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentReceipt {
    /// `ext.<reverse-domain>`.
    pub extension: String,
    /// Package version the approval covered.
    pub version: String,
    /// Fingerprint of the package the approval covered (`sha256:<hex>` of `manifest || component`),
    /// supplied by the caller. Consent for other bytes under the same name and version is
    /// another receipt.
    pub digest: String,
    /// The capability granted.
    pub capability: Capability,
    /// Scope of the grant: `workspace:<id>`, `global`, or `roots:<pattern>,…`; a receipt names
    /// it explicitly (an empty scope is invalid here even though [`Scope::parse`] allows one).
    pub scope: String,
    /// Unix epoch milliseconds when granted (supplied by the caller; no clock here).
    pub granted_at_ms: u64,
    /// Who granted.
    pub source: Source,
}

impl ConsentReceipt {
    /// Validates a receipt's shape.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.extension.is_empty() || self.extension.len() > MAX_NAME_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "receipt extension name invalid",
            ));
        }
        if self.version.is_empty() || self.version.len() > 64 {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt version invalid"));
        }
        if self.digest.is_empty()
            || self.digest.len() > MAX_DIGEST_BYTES
            || self
                .digest
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt digest invalid"));
        }
        if self.scope.is_empty() || self.scope.len() > MAX_SCOPE_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt scope invalid"));
        }
        if self.scope.chars().any(|c| c.is_control()) {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "receipt scope has control characters",
            ));
        }
        if let Err(error) = Scope::parse(&self.scope) {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt scope invalid")
                .with_detail(error.detail.unwrap_or_default()));
        }
        Ok(())
    }

    /// The NDJSON line for this receipt (no trailing newline).
    pub fn to_line(&self) -> ScodeResult<String> {
        self.validate()?;
        let line = serde_json::to_string(self)
            .map_err(|_| ScodeError::new(ErrorCode::Internal, "receipt serialization failed"))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt line over 4 KiB"));
        }
        Ok(line)
    }
}

/// Outcome of loading a log: how many lines were skipped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadStats {
    /// Lines parsed into receipts.
    pub loaded: usize,
    /// Lines skipped (corrupt, over the cap, invalid).
    pub skipped: usize,
    /// Valid receipts dropped because the log was full.
    pub overflowed: usize,
}

/// A bounded in-memory receipt log with NDJSON persistence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiptLog {
    receipts: Vec<ConsentReceipt>,
}

impl ReceiptLog {
    /// An empty log.
    #[must_use]
    pub const fn new() -> ReceiptLog {
        ReceiptLog {
            receipts: Vec::new(),
        }
    }

    /// Number of receipts held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.receipts.len()
    }

    /// Whether the log is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.receipts.is_empty()
    }

    /// The receipts, oldest first.
    #[must_use]
    pub fn receipts(&self) -> &[ConsentReceipt] {
        &self.receipts
    }

    /// Appends a receipt; the oldest is evicted at [`MAX_RECEIPTS`]. A receipt for the same
    /// extension, version, digest and capability replaces the older one (a re-consent, not a
    /// duplicate); one for other package bytes is kept beside it.
    pub fn append(&mut self, receipt: ConsentReceipt) -> ScodeResult<()> {
        receipt.validate()?;
        self.receipts.retain(|kept| {
            !(kept.extension == receipt.extension
                && kept.version == receipt.version
                && kept.digest == receipt.digest
                && kept.capability.canonical() == receipt.capability.canonical())
        });
        if self.receipts.len() >= MAX_RECEIPTS {
            self.receipts.remove(0);
        }
        self.receipts.push(receipt);
        Ok(())
    }

    /// Receipts whose grant covers exactly these package bytes: `extension` at `version` with
    /// `digest` (any scope).
    #[must_use]
    pub fn grants_for(&self, extension: &str, version: &str, digest: &str) -> Vec<ConsentReceipt> {
        self.receipts
            .iter()
            .filter(|receipt| {
                receipt.extension == extension
                    && receipt.version == version
                    && receipt.digest == digest
            })
            .cloned()
            .collect()
    }

    /// The distinct capabilities granted to `extension` at `version` for the package bytes
    /// `digest`, or an error if two receipts for the same extension disagree (which never
    /// authorizes anything).
    pub fn capabilities_for(
        &self,
        extension: &str,
        version: &str,
        digest: &str,
    ) -> ScodeResult<Vec<Capability>> {
        let receipts = self.grants_for(extension, version, digest);
        let capabilities: Vec<Capability> =
            receipts.iter().map(|receipt| receipt.capability).collect();
        check_distinct(&capabilities, "receipts")?;
        Ok(capabilities)
    }

    /// Revokes every receipt of `extension` (all versions). Returns how many were removed.
    pub fn revoke(&mut self, extension: &str) -> usize {
        let before = self.receipts.len();
        self.receipts
            .retain(|receipt| receipt.extension != extension);
        before - self.receipts.len()
    }

    /// Serializes as NDJSON (one receipt per line, newline-terminated).
    pub fn to_ndjson(&self) -> ScodeResult<Vec<u8>> {
        let mut out = Vec::new();
        for receipt in &self.receipts {
            out.extend_from_slice(receipt.to_line()?.as_bytes());
            out.push(b'\n');
        }
        if out.len() > MAX_LOG_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "receipt log over 1 MiB"));
        }
        Ok(out)
    }

    /// Appends the log to `w` as NDJSON.
    pub fn append_ndjson<W: Write>(&self, w: &mut W) -> ScodeResult<()> {
        let bytes = self.to_ndjson()?;
        w.write_all(&bytes)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("receipt log write failed: {e}")))
    }

    /// Loads NDJSON (≤ 1 MiB, lines ≤ 4 KiB). Corrupt lines are skipped and counted, never fatal.
    pub fn load_ndjson<R: Read>(&mut self, r: R) -> ScodeResult<LoadStats> {
        let mut stats = LoadStats::default();
        let reader = BufReader::new(r.take(MAX_LOG_BYTES as u64 + 1));
        let mut total = 0usize;
        for line in reader.split(b'\n') {
            let line = line.map_err(|e| {
                ScodeError::new(ErrorCode::Io, format!("receipt log read failed: {e}"))
            })?;
            total = total.saturating_add(line.len() + 1);
            if total > MAX_LOG_BYTES {
                return Err(ScodeError::new(ErrorCode::Parse, "receipt log over 1 MiB"));
            }
            if line.is_empty() {
                continue;
            }
            if line.len() > MAX_LINE_BYTES {
                stats.skipped += 1;
                continue;
            }
            match serde_json::from_slice::<ConsentReceipt>(&line) {
                Ok(receipt) if receipt.validate().is_ok() => {
                    if self.receipts.len() >= MAX_RECEIPTS {
                        stats.overflowed += 1;
                    } else {
                        self.receipts.push(receipt);
                        stats.loaded += 1;
                    }
                }
                _ => stats.skipped += 1,
            }
        }
        Ok(stats)
    }

    /// Loads NDJSON from a file.
    pub fn load_path(&mut self, path: &Path) -> ScodeResult<LoadStats> {
        let file = std::fs::File::open(path)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("receipt log open failed: {e}")))?;
        self.load_ndjson(file)
    }
}

/// A signed package's parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// `scode.json` bytes.
    pub manifest_bytes: Vec<u8>,
    /// `extension.wasm` component bytes.
    pub component_bytes: Vec<u8>,
    /// Ed25519 signature envelope over `manifest_bytes || component_bytes`, when signed.
    pub signature: Option<Vec<u8>>,
}

impl Package {
    /// Builds and bounds a package; the manifest must validate.
    pub fn new(
        manifest_bytes: Vec<u8>,
        component_bytes: Vec<u8>,
        signature: Option<Vec<u8>>,
    ) -> ScodeResult<Package> {
        if manifest_bytes.len() > manifest::MAX_MANIFEST_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "manifest over 256 KiB"));
        }
        if component_bytes.is_empty() || component_bytes.len() > MAX_COMPONENT_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "component empty or over 20 MiB",
            ));
        }
        if signature
            .as_ref()
            .is_some_and(|s| s.len() > MAX_SIGNATURE_BYTES)
        {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "signature envelope over 4 KiB",
            ));
        }
        let package = Package {
            manifest_bytes,
            component_bytes,
            signature,
        };
        package.manifest()?;
        Ok(package)
    }

    /// The validated manifest.
    pub fn manifest(&self) -> ScodeResult<Manifest> {
        manifest::parse_manifest(&self.manifest_bytes)
    }

    /// The bytes a signature covers.
    #[must_use]
    pub fn signed_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.manifest_bytes.len() + self.component_bytes.len());
        out.extend_from_slice(&self.manifest_bytes);
        out.extend_from_slice(&self.component_bytes);
        out
    }

    /// Serializes the `.scx` v1 container:
    /// `magic "SCX1" | u32le manifest_len | u32le component_len | u32le signature_len |
    /// manifest | component | signature`.
    pub fn to_scx(&self) -> ScodeResult<Vec<u8>> {
        let mut out = Vec::with_capacity(
            SCX_HEADER_BYTES
                + self.manifest_bytes.len()
                + self.component_bytes.len()
                + self.signature.as_ref().map_or(0, Vec::len),
        );
        out.extend_from_slice(&SCX_MAGIC);
        for len in [
            self.manifest_bytes.len(),
            self.component_bytes.len(),
            self.signature.as_ref().map_or(0, Vec::len),
        ] {
            let len = u32::try_from(len)
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "scx part over 4 GiB"))?;
            out.extend_from_slice(&len.to_le_bytes());
        }
        out.extend_from_slice(&self.manifest_bytes);
        out.extend_from_slice(&self.component_bytes);
        if let Some(signature) = &self.signature {
            out.extend_from_slice(signature);
        }
        Ok(out)
    }

    /// Parses a `.scx` v1 container; wrong magic, short input or length lies are `E_PARSE`.
    pub fn from_scx(bytes: &[u8]) -> ScodeResult<Package> {
        if bytes.len() < SCX_HEADER_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "scx shorter than its header",
            ));
        }
        if bytes[..4] != SCX_MAGIC {
            return Err(ScodeError::new(ErrorCode::Parse, "scx magic mismatch"));
        }
        let lengths = [4usize, 8, 12].map(|at| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
        });
        let total = SCX_HEADER_BYTES
            .checked_add(lengths[0])
            .and_then(|sum| sum.checked_add(lengths[1]))
            .and_then(|sum| sum.checked_add(lengths[2]))
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "scx lengths overflow"))?;
        if total != bytes.len() {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "scx lengths do not add up to the file",
            ));
        }
        let manifest_end = SCX_HEADER_BYTES + lengths[0];
        let component_end = manifest_end + lengths[1];
        let signature = (lengths[2] > 0).then(|| bytes[component_end..].to_vec());
        Package::new(
            bytes[SCX_HEADER_BYTES..manifest_end].to_vec(),
            bytes[manifest_end..component_end].to_vec(),
            signature,
        )
    }
}

/// Verifies a package's signature against the roots the host trusts.
pub trait Verifier {
    /// Returns `Ok(())` when `package.signature` authenticates `package.signed_bytes()`.
    fn verify(&self, package: &Package) -> ScodeResult<()>;
}

/// Accepts any package. Tests and unsigned local development only.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoVerifier;

impl Verifier for NoVerifier {
    fn verify(&self, _package: &Package) -> ScodeResult<()> {
        Ok(())
    }
}

/// The Ed25519 slot. This crate has no signing key and no crypto dependency, so verification is
/// `E_UNSUPPORTED "no signing key"` until `services/scode-ext-host` supplies the roots and the
/// verifier; the shape (signature over `manifest || component`) is fixed here.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ed25519Verifier;

impl Verifier for Ed25519Verifier {
    fn verify(&self, package: &Package) -> ScodeResult<()> {
        if package.signature.is_none() {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "package is unsigned",
            ));
        }
        Err(ScodeError::new(ErrorCode::Unsupported, "no signing key"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(capability: Capability) -> ConsentReceipt {
        ConsentReceipt {
            extension: "ext.acme.todo".into(),
            version: "1.2.0".into(),
            digest: "sha256:7d0f".into(),
            capability,
            scope: "workspace:/home/me/proj".into(),
            granted_at_ms: 1_700_000_000_000,
            source: Source::User,
        }
    }

    fn component() -> Vec<u8> {
        vec![0, b'a', b's', b'm', 1, 0, 0, 0]
    }

    fn package() -> Package {
        let manifest = serde_json::json!({"name":"ext.acme.todo","version":"1.2.0","api":"^1","capabilities":["editor.read"],"permissions":"none"});
        Package::new(
            serde_json::to_vec(&manifest).unwrap(),
            component(),
            Some(vec![1, 2, 3]),
        )
        .unwrap()
    }

    #[test]
    fn receipt_json_shape() {
        let line = receipt(Capability::EditorRead).to_line().unwrap();
        assert_eq!(
            line,
            r#"{"extension":"ext.acme.todo","version":"1.2.0","digest":"sha256:7d0f","capability":"editor.read","scope":"workspace:/home/me/proj","granted_at_ms":1700000000000,"source":"user"}"#
        );
        assert!(
            ConsentReceipt {
                digest: " ".into(),
                ..receipt(Capability::EditorRead)
            }
            .validate()
            .is_err()
        );
        assert!(
            ConsentReceipt {
                scope: String::new(),
                ..receipt(Capability::EditorRead)
            }
            .validate()
            .is_err()
        );
        assert!(
            ConsentReceipt {
                scope: "a\nb".into(),
                ..receipt(Capability::EditorRead)
            }
            .validate()
            .is_err()
        );
        for scope in ["bogus", "Global", "roots:", "workspace:"] {
            let error = ConsentReceipt {
                scope: scope.into(),
                ..receipt(Capability::EditorRead)
            }
            .validate()
            .unwrap_err();
            assert_eq!(error.message, "receipt scope invalid", "{scope}");
        }
        for scope in ["global", "roots:/proj/**,/elsewhere", "workspace:w1"] {
            assert!(
                ConsentReceipt {
                    scope: scope.into(),
                    ..receipt(Capability::EditorRead)
                }
                .validate()
                .is_ok(),
                "{scope}"
            );
        }
    }

    #[test]
    fn append_bounded_and_replaces_reconsent() {
        let mut log = ReceiptLog::new();
        for index in 0..(MAX_RECEIPTS + 10) {
            let mut r = receipt(Capability::EditorRead);
            r.extension = format!("ext.acme.e{index}");
            log.append(r).unwrap();
        }
        assert_eq!(log.len(), MAX_RECEIPTS);
        assert_eq!(log.receipts()[0].extension, "ext.acme.e10");

        let mut log = ReceiptLog::new();
        log.append(receipt(Capability::EditorRead)).unwrap();
        log.append(receipt(Capability::UiStatus)).unwrap();
        let mut again = receipt(Capability::EditorRead);
        again.source = Source::Policy;
        log.append(again).unwrap();
        assert_eq!(log.len(), 2);
        let policy = log
            .grants_for("ext.acme.todo", "1.2.0", "sha256:7d0f")
            .into_iter()
            .find(|r| r.capability == Capability::EditorRead)
            .unwrap();
        assert_eq!(policy.source, Source::Policy);
        assert_eq!(log.receipts()[0].capability, Capability::UiStatus);
        assert!(
            log.grants_for("ext.acme.todo", "1.3.0", "sha256:7d0f")
                .is_empty()
        );
        assert_eq!(
            log.capabilities_for("ext.acme.todo", "1.2.0", "sha256:7d0f")
                .unwrap()
                .len(),
            2
        );
        log.append(ConsentReceipt {
            digest: "sha256:other".into(),
            ..receipt(Capability::EditorRead)
        })
        .unwrap();
        assert_eq!(log.len(), 3, "other package bytes keep their own receipt");
        assert!(
            log.grants_for("ext.acme.todo", "1.2.0", "sha256:other")
                .len()
                == 1
        );
        assert_eq!(
            log.capabilities_for("ext.acme.todo", "1.2.0", "sha256:7d0f")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(log.revoke("ext.acme.todo"), 3);
        assert!(log.is_empty());
        assert!(
            log.append(ConsentReceipt {
                extension: String::new(),
                ..receipt(Capability::EditorRead)
            })
            .is_err()
        );
    }

    #[test]
    fn ndjson_round_trip_and_corruption() {
        let mut log = ReceiptLog::new();
        log.append(receipt(Capability::EditorRead)).unwrap();
        log.append(receipt(Capability::FsRead)).unwrap();
        let bytes = log.to_ndjson().unwrap();
        let mut text = String::from_utf8(bytes.clone()).unwrap();
        text.push_str("not json\n");
        text.push_str("{\"extension\":\"ext.x\",\"version\":\"1\",\"digest\":\"sha256:1\",\"capability\":\"nope\",\"scope\":\"global\",\"granted_at_ms\":1,\"source\":\"user\"}\n");
        text.push_str(&format!("{}\n", " ".repeat(MAX_LINE_BYTES + 1)));
        text.push('\n');
        let mut loaded = ReceiptLog::new();
        let stats = loaded.load_ndjson(text.as_bytes()).unwrap();
        assert_eq!(
            stats,
            LoadStats {
                loaded: 2,
                skipped: 3,
                overflowed: 0
            }
        );
        assert_eq!(loaded, log);

        let mut loaded = ReceiptLog::new();
        loaded.append(receipt(Capability::UiStatus)).unwrap();
        let mut overflow = String::new();
        for index in 0..MAX_RECEIPTS {
            overflow.push_str(&format!("{{\"extension\":\"ext.o{index}\",\"version\":\"1\",\"digest\":\"sha256:1\",\"capability\":\"ui.output\",\"scope\":\"global\",\"granted_at_ms\":1,\"source\":\"user\"}}\n"));
        }
        let stats = loaded.load_ndjson(overflow.as_bytes()).unwrap();
        assert_eq!(
            stats,
            LoadStats {
                loaded: MAX_RECEIPTS - 1,
                skipped: 0,
                overflowed: 1
            }
        );
        assert_eq!(loaded.len(), MAX_RECEIPTS);

        let big = vec![b'\n'; MAX_LOG_BYTES + 2];
        assert_eq!(
            ReceiptLog::new()
                .load_ndjson(big.as_slice())
                .unwrap_err()
                .code,
            ErrorCode::Parse
        );
        let mut sink = Vec::new();
        log.append_ndjson(&mut sink).unwrap();
        assert_eq!(sink, bytes);
        let path =
            std::env::temp_dir().join(format!("scode-ext-receipt-{}.ndjson", std::process::id()));
        std::fs::write(&path, &sink).unwrap();
        assert_eq!(ReceiptLog::new().load_path(&path).unwrap().loaded, 2);
        std::fs::remove_file(&path).unwrap();
        assert!(ReceiptLog::new().load_path(&path).is_err());
    }

    #[test]
    fn scx_round_trip_and_refusals() {
        let package = package();
        let bytes = package.to_scx().unwrap();
        assert_eq!(Package::from_scx(&bytes).unwrap(), package);
        assert_eq!(&bytes[..4], b"SCX1");
        let unsigned = Package::new(package.manifest_bytes.clone(), component(), None).unwrap();
        assert_eq!(
            Package::from_scx(&unsigned.to_scx().unwrap())
                .unwrap()
                .signature,
            None
        );

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(Package::from_scx(&bad_magic).is_err());
        assert!(Package::from_scx(&bytes[..SCX_HEADER_BYTES - 1]).is_err());
        let mut lie = bytes.clone();
        lie[4] = 0xff;
        assert!(Package::from_scx(&lie).is_err());
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(Package::from_scx(&trailing).is_err());
        assert!(Package::from_scx(b"").is_err());
        assert!(Package::new(b"{}".to_vec(), component(), None).is_err());
        assert!(Package::new(package.manifest_bytes.clone(), Vec::new(), None).is_err());
        assert!(
            Package::new(
                package.manifest_bytes.clone(),
                vec![0; MAX_COMPONENT_BYTES + 1],
                None
            )
            .is_err()
        );
        assert!(
            Package::new(
                package.manifest_bytes.clone(),
                component(),
                Some(vec![0; MAX_SIGNATURE_BYTES + 1])
            )
            .is_err()
        );
    }

    #[test]
    fn verifiers() {
        let package = package();
        assert_eq!(NoVerifier.verify(&package), Ok(()));
        let error = Ed25519Verifier.verify(&package).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "no signing key");
        let unsigned = Package::new(package.manifest_bytes.clone(), component(), None).unwrap();
        assert_eq!(
            Ed25519Verifier.verify(&unsigned).unwrap_err().code,
            ErrorCode::Permission
        );
        assert_eq!(
            package.signed_bytes()[package.manifest_bytes.len()..],
            component()[..]
        );
    }
}
