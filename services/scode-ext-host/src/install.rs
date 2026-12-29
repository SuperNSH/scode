//! FD-only `.scx` loading.
//!
//! fd 0 carries a stream of self-delimiting `SCX1` containers (`scode_ext::receipt::Package`),
//! one per `install`; each is read exactly once, in order, and never re-read. The header is
//! validated before any body byte is read, so an over-long declared component is refused without
//! touching the rest. Nothing here sees a path.

use std::io::Read;

use scode_ext::receipt::{
    MAX_COMPONENT_BYTES, MAX_SIGNATURE_BYTES, Package, SCX_HEADER_BYTES, SCX_MAGIC,
};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Largest legal container.
pub const MAX_PACKAGE_BYTES: usize = SCX_HEADER_BYTES
    + scode_ext::manifest::MAX_MANIFEST_BYTES
    + MAX_COMPONENT_BYTES
    + MAX_SIGNATURE_BYTES;

fn parse(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

/// Reads the next `.scx` container from `reader` and parses it.
///
/// `E_PARSE` when there is no container left, the header is short or has the wrong magic, a
/// declared length exceeds its cap (checked before the body is read), the body is shorter than
/// declared, or the package itself is invalid.
pub fn read_package(reader: &mut impl Read) -> ScodeResult<Package> {
    let mut header = [0u8; SCX_HEADER_BYTES];
    match read_exact_or_eof(reader, &mut header) {
        Ok(true) => {}
        Ok(false) => return Err(parse("no package on fd 0")),
        Err(_) => return Err(parse("scx header shorter than 16 bytes")),
    }
    if header[..4] != SCX_MAGIC {
        return Err(parse("scx magic mismatch"));
    }
    let [manifest_len, component_len, signature_len] = [4usize, 8, 12].map(|at| {
        u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]) as usize
    });
    if component_len == 0 || component_len > MAX_COMPONENT_BYTES {
        return Err(parse("component empty or over 20 MiB"));
    }
    if manifest_len == 0 || manifest_len > scode_ext::manifest::MAX_MANIFEST_BYTES {
        return Err(parse("manifest empty or over 256 KiB"));
    }
    if signature_len > MAX_SIGNATURE_BYTES {
        return Err(parse("signature envelope over 4 KiB"));
    }
    let body_len = manifest_len + component_len + signature_len;
    let mut bytes = Vec::with_capacity(SCX_HEADER_BYTES + body_len);
    bytes.extend_from_slice(&header);
    let taken = reader.take(body_len as u64).read_to_end(&mut bytes);
    if let Err(error) = taken {
        return Err(ScodeError::new(
            ErrorCode::Io,
            format!("package read: {error}"),
        ));
    }
    if bytes.len() != SCX_HEADER_BYTES + body_len {
        return Err(parse("scx lengths do not add up to the bytes available"));
    }
    Package::from_scx(&bytes)
}

/// `Ok(true)`: filled. `Ok(false)`: clean EOF before the first byte.
fn read_exact_or_eof(reader: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..])? {
            0 if filled == 0 => return Ok(false),
            0 => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "short header",
                ));
            }
            n => filled += n,
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scode_ext::receipt::Package;

    fn package() -> Vec<u8> {
        let manifest = br#"{"name":"ext.test.p","version":"1.0.0","api":"^1","capabilities":[],"permissions":"none"}"#;
        Package::new(
            manifest.to_vec(),
            vec![0, b'a', b's', b'm', 1, 0, 0, 0],
            None,
        )
        .unwrap()
        .to_scx()
        .unwrap()
    }

    #[test]
    fn stream_of_containers_is_consumed_in_order_once() {
        let mut stream = std::io::Cursor::new([package(), package()].concat());
        assert_eq!(read_package(&mut stream).unwrap().component_bytes.len(), 8);
        assert_eq!(read_package(&mut stream).unwrap().manifest_bytes.len(), 89);
        assert_eq!(
            read_package(&mut stream).unwrap_err().message,
            "no package on fd 0"
        );
    }

    #[test]
    fn refusals_before_and_after_the_body() {
        let good = package();
        assert_eq!(
            read_package(&mut std::io::Cursor::new(&good[..10]))
                .unwrap_err()
                .code,
            ErrorCode::Parse
        );
        let mut magic = good.clone();
        magic[0] = b'X';
        assert!(
            read_package(&mut std::io::Cursor::new(magic))
                .unwrap_err()
                .message
                .contains("magic")
        );
        let mut huge = good.clone();
        huge[8..12].copy_from_slice(&(MAX_COMPONENT_BYTES as u32 + 1).to_le_bytes());
        let error = read_package(&mut std::io::Cursor::new(huge)).unwrap_err();
        assert_eq!(error.message, "component empty or over 20 MiB");
        let lie = read_package(&mut std::io::Cursor::new(&good[..good.len() - 3])).unwrap_err();
        assert!(lie.message.contains("do not add up"));
        let mut trailing_manifest = good.clone();
        trailing_manifest[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(
            read_package(&mut std::io::Cursor::new(trailing_manifest))
                .unwrap_err()
                .message
                .contains("manifest")
        );
        assert_eq!(
            read_package(&mut std::io::Cursor::new(Vec::new()))
                .unwrap_err()
                .message,
            "no package on fd 0"
        );
    }
}
