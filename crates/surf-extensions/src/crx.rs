//! CRX3 packages, as the Chrome Web Store serves them.
//!
//! ```text
//! "Cr24" | u32 version (3) | u32 header size | CrxFileHeader | zip archive
//! ```
//!
//! The header (protobuf) holds signatures over the archive: RSA (field 2) and
//! ECDSA (field 3) proofs, each a public key and a signature, and the signed
//! header data (field 10000) with the extension id. The id is the first 16
//! bytes of the SHA-256 of the developer's public key, so the proof whose
//! key hashes to the id is the one that matters; it must verify.

use std::io::Read;
use std::path::Path;

use ring::digest;
use ring::signature::{self, UnparsedPublicKey};

/// A verified package.
#[derive(Debug)]
pub struct Crx {
    pub id: String,
    /// The developer's public key (SubjectPublicKeyInfo, DER): goes into the
    /// unpacked manifest as `key`, so Chromium gives it the same id.
    pub public_key: Vec<u8>,
    archive: Vec<u8>,
}

/// An extension id from a key: SHA-256, first 16 bytes, each nibble as a-p.
pub fn id_from_bytes(bytes: &[u8]) -> String {
    let hash = digest::digest(&digest::SHA256, bytes);
    hash.as_ref()[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect()
}

/// Whether `id` looks like an extension id (32 letters a-p).
pub fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

struct Proof {
    key: Vec<u8>,
    signature: Vec<u8>,
    rsa: bool,
}

/// Protobuf wire format, only what the header needs: (field, bytes) for
/// every length-delimited field; varints are skipped.
fn fields(mut b: &[u8]) -> Result<Vec<(u64, &[u8])>, String> {
    fn varint(b: &mut &[u8]) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = b.split_first().ok_or("truncated header")?;
            *b = rest;
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("bad varint".into())
    }
    let mut out = Vec::new();
    while !b.is_empty() {
        let tag = varint(&mut b)?;
        match tag & 7 {
            0 => {
                varint(&mut b)?;
            }
            2 => {
                let len = varint(&mut b)? as usize;
                if len > b.len() {
                    return Err("truncated header".into());
                }
                out.push((tag >> 3, &b[..len]));
                b = &b[len..];
            }
            _ => return Err("unsupported header field".into()),
        }
    }
    Ok(out)
}

/// The key inside a SubjectPublicKeyInfo (DER): the BIT STRING's bytes.
/// That is what ring wants for both RSA (PKCS#1 RSAPublicKey) and ECDSA
/// (the uncompressed point).
fn spki_key(spki: &[u8]) -> Option<&[u8]> {
    fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let (&tag, rest) = b.split_first()?;
        let (&len0, rest) = rest.split_first()?;
        let (len, rest) = if len0 < 0x80 {
            (len0 as usize, rest)
        } else {
            let n = (len0 & 0x7f) as usize;
            if n == 0 || n > 4 || rest.len() < n {
                return None;
            }
            (rest[..n].iter().fold(0usize, |a, &x| (a << 8) | x as usize), &rest[n..])
        };
        (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
    }
    let (0x30, seq, _) = tlv(spki)? else { return None };
    let (0x30, _alg, rest) = tlv(seq)? else { return None };
    let (0x03, bits, _) = tlv(rest)? else { return None };
    let (&unused, key) = bits.split_first()?;
    (unused == 0).then_some(key)
}

impl Crx {
    /// Parses and verifies `bytes`. `expected_id`: the id it was downloaded as.
    pub fn parse(bytes: Vec<u8>, expected_id: Option<&str>) -> Result<Self, String> {
        if bytes.len() < 12 || &bytes[..4] != b"Cr24" {
            return Err("not an extension package (CRX)".into());
        }
        let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        if u32_at(4) != 3 {
            return Err(format!("CRX version {} is not supported", u32_at(4)));
        }
        let header_len = u32_at(8) as usize;
        let archive_at = 12usize.checked_add(header_len).filter(|&e| e <= bytes.len()).ok_or("truncated package")?;
        let header = &bytes[12..archive_at];

        let mut proofs = Vec::new();
        let mut signed_data: &[u8] = &[];
        for (field, value) in fields(header)? {
            match field {
                2 | 3 => {
                    let mut proof = Proof { key: Vec::new(), signature: Vec::new(), rsa: field == 2 };
                    for (f, v) in fields(value)? {
                        match f {
                            1 => proof.key = v.to_vec(),
                            2 => proof.signature = v.to_vec(),
                            _ => {}
                        }
                    }
                    proofs.push(proof);
                }
                10000 => signed_data = value,
                _ => {}
            }
        }
        let crx_id = fields(signed_data)?
            .into_iter()
            .find(|(f, _)| *f == 1)
            .map(|(_, v)| v)
            .filter(|v| v.len() == 16)
            .ok_or("the package names no extension id")?;
        let id: String = crx_id.iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect();
        if let Some(expected) = expected_id
            && expected != id
        {
            return Err(format!("the package is for {id}, not {expected}"));
        }

        // what every proof signs
        let archive = &bytes[archive_at..];
        let mut message = Vec::with_capacity(20 + signed_data.len() + archive.len());
        message.extend_from_slice(b"CRX3 SignedData\x00");
        message.extend_from_slice(&(signed_data.len() as u32).to_le_bytes());
        message.extend_from_slice(signed_data);
        message.extend_from_slice(archive);

        let proof =
            proofs.iter().find(|p| id_from_bytes(&p.key) == id).ok_or("no signature from the developer's key")?;
        let key = spki_key(&proof.key).ok_or("unreadable public key")?;
        // older extensions have 1024-bit RSA keys, which Chromium accepts too
        let algorithm: &dyn signature::VerificationAlgorithm = if proof.rsa {
            &signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY
        } else {
            &signature::ECDSA_P256_SHA256_ASN1
        };
        UnparsedPublicKey::new(algorithm, key)
            .verify(&message, &proof.signature)
            .map_err(|_| "the package's signature does not match: not installed")?;

        let public_key = proof.key.clone();
        let archive = archive.to_vec();
        Ok(Self { id, public_key, archive })
    }

    /// Unpacks the archive into `dir` (which must not exist yet) and writes
    /// the developer key into its manifest.
    pub fn unpack(&self, dir: &Path) -> Result<(), String> {
        unpack_zip(&self.archive, dir)?;
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path).map_err(|e| format!("manifest.json: {e}"))?;
        let mut manifest: serde_json::Value =
            crate::manifest::parse_json(&text).map_err(|e| format!("manifest.json: {e}"))?;
        use base64::Engine;
        manifest["key"] = base64::engine::general_purpose::STANDARD.encode(&self.public_key).into();
        std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap())
            .map_err(|e| format!("manifest.json: {e}"))
    }
}

/// The most an extension may unpack to, in MB (tests need not write that much).
const MOST: u64 = if cfg!(test) { 2 } else { 512 };

/// Unpacks a zip into `dir`; entries that would land outside it are refused.
pub fn unpack_zip(bytes: &[u8], dir: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("archive: {e}"))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut left = MOST << 20;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("archive: {e}"))?;
        let Some(name) = entry.enclosed_name() else {
            return Err(format!("archive entry {:?} points outside the extension", entry.name()));
        };
        let path = dir.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // a zip bomb must not fill the memory or the disk: no more is
        // unpacked than one byte too many (the sizes it names can be lies)
        let written = std::io::copy(&mut entry.by_ref().take(left + 1), &mut file)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        left = left.checked_sub(written).ok_or_else(|| format!("the extension unpacks to more than {MOST} MB"))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    fn field(n: u64, bytes: &[u8], out: &mut Vec<u8>) {
        varint(n << 3 | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    /// SPKI for a P-256 point: the fixed algorithm prefix, then the point.
    fn spki(point: &[u8]) -> Vec<u8> {
        let mut v = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
            0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        v.extend_from_slice(point);
        v
    }

    pub(crate) fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut out);
        for (name, text) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut w, text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        out.into_inner()
    }

    /// A CRX3 signed with a fresh ECDSA key; `tamper` changes the archive
    /// after signing.
    pub(crate) fn make_crx(archive: &[u8], tamper: bool) -> (Vec<u8>, String) {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let key = spki(pair.public_key().as_ref());
        let id = id_from_bytes(&key);
        let hash = digest::digest(&digest::SHA256, &key);
        let crx_id = &hash.as_ref()[..16];
        let mut signed = Vec::new();
        field(1, crx_id, &mut signed);
        let mut message = b"CRX3 SignedData\x00".to_vec();
        message.extend_from_slice(&(signed.len() as u32).to_le_bytes());
        message.extend_from_slice(&signed);
        message.extend_from_slice(archive);
        let sig = pair.sign(&rng, &message).unwrap();
        let mut proof = Vec::new();
        field(1, &key, &mut proof);
        field(2, sig.as_ref(), &mut proof);
        let mut header = Vec::new();
        field(3, &proof, &mut header);
        field(10000, &signed, &mut header);
        let mut crx = b"Cr24".to_vec();
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
        crx.extend_from_slice(&header);
        let mut archive = archive.to_vec();
        if tamper {
            let last = archive.len() - 1;
            archive[last] ^= 1;
        }
        crx.extend_from_slice(&archive);
        (crx, id)
    }

    #[test]
    fn verifies_and_unpacks() {
        let archive =
            zip_of(&[("manifest.json", r#"{"name":"T","version":"1.0","manifest_version":3}"#), ("js/a.js", "1")]);
        let (bytes, id) = make_crx(&archive, false);
        let crx = Crx::parse(bytes, Some(&id)).unwrap();
        assert_eq!(crx.id, id);
        let dir = std::env::temp_dir().join(format!("surf-crx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crx.unpack(&dir).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
        // Chromium derives the same id from the key we write
        use base64::Engine;
        let key = base64::engine::general_purpose::STANDARD.decode(manifest["key"].as_str().unwrap()).unwrap();
        assert_eq!(id_from_bytes(&key), id);
        assert_eq!(std::fs::read_to_string(dir.join("js/a.js")).unwrap(), "1");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_tampered_or_mislabelled_packages() {
        let archive = zip_of(&[("manifest.json", "{}")]);
        let (bytes, id) = make_crx(&archive, true);
        assert!(Crx::parse(bytes, Some(&id)).unwrap_err().contains("signature"));
        let (bytes, _) = make_crx(&archive, false);
        assert!(Crx::parse(bytes, Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")).unwrap_err().contains("not aaaa"));
        assert!(Crx::parse(b"<html>".to_vec(), None).is_err());
    }

    #[test]
    fn refuses_paths_outside() {
        let archive = zip_of(&[("../evil.txt", "x")]);
        let dir = std::env::temp_dir().join(format!("surf-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(unpack_zip(&archive, &dir).unwrap_err().contains("outside"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ids() {
        // Chromium's id for an extension loaded from this folder
        assert_eq!(
            id_from_bytes(b"/tmp/claude-1000/s/367742245115/scratchpad/exttest/ext"),
            "bebgkikpehempdenigpkoiinfnneegkg"
        );
        assert!(is_id("ddkjiahejlhfcafbddmgiahcphecmpfh"));
        assert!(!is_id("ddkjiahejlhfcafbddmgiahcphecmpfz"));
    }

    /// A real Web Store package: SURF_TEST_CRX=<file> SURF_TEST_ID=<id>
    /// cargo test -p surf-extensions -- --ignored
    #[test]
    #[ignore]
    fn real_store_package() {
        let path = std::env::var("SURF_TEST_CRX").expect("SURF_TEST_CRX");
        let id = std::env::var("SURF_TEST_ID").expect("SURF_TEST_ID");
        let crx = Crx::parse(std::fs::read(path).unwrap(), Some(&id)).unwrap();
        let dir = std::env::temp_dir().join(format!("surf-real-crx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crx.unpack(&dir).unwrap();
        let m = crate::Manifest::read(&dir).unwrap();
        println!("{} {} ({}), warnings {:?}", crx.id, m.name, m.version, m.warnings());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn package(version: u32, header: &[u8]) -> Vec<u8> {
        let mut crx = b"Cr24".to_vec();
        crx.extend_from_slice(&version.to_le_bytes());
        crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
        crx.extend_from_slice(header);
        crx
    }

    #[test]
    fn refuses_broken_headers() {
        let why = |header: &[u8]| Crx::parse(package(3, header), None).err().unwrap();
        assert!(Crx::parse(package(2, b""), None).err().unwrap().contains("version 2"));
        assert_eq!(why(&[0x80; 12]), "bad varint");
        assert_eq!(why(&[0x80]), "truncated header");
        assert_eq!(why(&[1 << 3 | 2, 9, 0]), "truncated header");
        assert_eq!(why(&[1 << 3 | 5]), "unsupported header field");
        // a number and an unknown field are passed over; then there is no id
        let mut header = vec![1 << 3, 7];
        field(9, b"new", &mut header);
        assert!(why(&header).contains("no extension id"));
        // a proof with more in it than we know, by another key
        let (mut proof, mut signed) = (Vec::new(), Vec::new());
        field(1, b"key", &mut proof);
        field(7, b"new", &mut proof);
        field(1, &[0; 16], &mut signed);
        let mut header = Vec::new();
        field(3, &proof, &mut header);
        field(10000, &signed, &mut header);
        assert!(why(&header).contains("no signature"));
        // the right id, but no key to read
        let mut signed = Vec::new();
        field(1, &digest::digest(&digest::SHA256, b"key").as_ref()[..16], &mut signed);
        let mut header = Vec::new();
        field(2, &proof, &mut header);
        field(10000, &signed, &mut header);
        assert_eq!(why(&header), "unreadable public key");
    }

    #[test]
    fn public_keys() {
        // an RSA key's lengths take more than a byte
        let long = |tag: u8, body: &[u8]| {
            let mut v = vec![tag, 0x82, (body.len() >> 8) as u8, body.len() as u8];
            v.extend_from_slice(body);
            v
        };
        let mut bits = vec![0];
        bits.extend_from_slice(&[7; 300]);
        let mut seq = vec![0x30, 0];
        seq.extend(long(3, &bits));
        assert_eq!(spki_key(&long(0x30, &seq)), Some(&[7; 300][..]));
        assert_eq!(spki_key(&[0x30, 0x80]), None);
        assert_eq!(spki_key(&[0x30, 0x85, 0, 0, 0, 0, 0]), None);
        // a signature with such a key is checked as RSA (and is none)
        let key = long(0x30, &seq);
        let (mut proof, mut signed, mut header) = (Vec::new(), Vec::new(), Vec::new());
        field(1, &key, &mut proof);
        field(2, b"nonsense", &mut proof);
        field(1, &digest::digest(&digest::SHA256, &key).as_ref()[..16], &mut signed);
        field(2, &proof, &mut header);
        field(10000, &signed, &mut header);
        assert!(Crx::parse(package(3, &header), None).err().unwrap().contains("signature"));
    }

    #[test]
    fn archives_with_folders_and_too_much() {
        let dir = std::env::temp_dir().join(format!("surf-zip2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut out = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        w.add_directory("empty", options).unwrap();
        w.finish().unwrap();
        unpack_zip(&out.into_inner(), &dir).unwrap();
        assert!(dir.join("empty").is_dir());
        // too much of nothing
        let mut out = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut out);
        let zeros = vec![0; 1 << 20];
        for i in 0..3 {
            w.start_file(format!("{i}"), options).unwrap();
            std::io::Write::write_all(&mut w, &zeros).unwrap();
        }
        w.finish().unwrap();
        assert!(unpack_zip(&out.into_inner(), &dir).unwrap_err().contains("2 MB"));
        // one large file is not unpacked past the limit; up to it is fine
        let one = |size: usize| zip_of(&[("one", &"0".repeat(size))]);
        let unpacked = || std::fs::metadata(dir.join("one")).unwrap().len();
        assert!(unpack_zip(&one(16 << 20), &dir).unwrap_err().contains("2 MB"));
        assert_eq!(unpacked(), (2 << 20) + 1);
        unpack_zip(&one(2 << 20), &dir).unwrap();
        assert_eq!(unpacked(), 2 << 20);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
