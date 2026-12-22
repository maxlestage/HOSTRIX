#![allow(clippy::unwrap_used)]

use super::*;

/// An archive holding `hostrix-node`.
fn packed(node: &str) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_size(node.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(
        &mut header,
        format!("{ARCHIVE}/{NODE_PROGRAM}"),
        node.as_bytes(),
    )
    .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn versions_are_compared_as_numbers() {
    assert!(is_newer("0.2.0", "0.1.0"));
    assert!(is_newer("0.10.0", "0.9.9"));
    assert!(is_newer("v1.0.0", "0.99.0"));
    assert!(is_newer("1.0.1", "1.0.0-rc.1"));
    assert!(!is_newer("0.1.0", "0.1.0"));
    assert!(!is_newer("0.1.0", "0.2.0"));
    assert!(is_version("0.0.1") && !is_version("<html>") && !is_version("0.0.0"));
    assert!(!is_version("../1") && !is_version("1/2") && !is_version("1 2"));
}

#[test]
fn a_release_says_who_may_go_to_it() {
    let mut release = Release::describe("0.3.0", &[(ARCH, &packed("node"))], &[1, 2]).unwrap();
    assert_eq!(release.here().unwrap().node_sha256, sha256(b"node"));
    assert_eq!(release.refuses("0.2.0"), None);
    assert!(release.refuses("0.3.0").unwrap().contains("not newer"));
    release.updates_from = "0.2.5".into();
    assert!(
        release
            .refuses("0.2.0")
            .unwrap()
            .contains("install 0.2.5 first")
    );
    assert_eq!(release.refuses("0.2.5"), None);
    assert!(release.speaks_with(&[2, 3]) && !release.speaks_with(&[3]));
    assert!(release.holds(b"something else").is_err());
    // Built for other machines only.
    let elsewhere = Release::describe("0.3.0", &[("riscv64", &packed("node"))], &[1]).unwrap();
    let why = elsewhere.refuses("0.2.0").unwrap();
    assert!(why.contains(&format!("not built for {ARCH}")), "{why}");
    assert!(elsewhere.holds(&packed("node")).is_err());
    let error = program(&packed("node"), "hostrixd").unwrap_err();
    assert!(error.to_string().contains("holds no hostrixd"));
}

#[test]
fn only_what_a_known_key_signed_is_taken() {
    let (key, secret) = ReleaseKey::generate().unwrap();
    assert_eq!(ReleaseKey::parse(&secret).unwrap().public(), key.public());
    assert!(!format!("{key:?}").contains(&secret));
    let release = Release::describe("0.3.0", &[(ARCH, &packed("node"))], &[1]).unwrap();
    let signed = key.sign(&serde_json::to_string(&release).unwrap());
    let known = Keys::parse(&[key.public()]).unwrap();
    assert_eq!(signed.verify(&known).unwrap(), release);

    // Another key, beside the first or alone.
    let (other, _) = ReleaseKey::generate().unwrap();
    let both = Keys::parse(&[other.public(), key.public()]).unwrap();
    assert!(signed.verify(&both).is_ok());
    let error = |signed: &Signed, keys: &Keys| signed.verify(keys).unwrap_err().to_string();
    let alone = Keys::parse(&[other.public()]).unwrap();
    assert!(error(&signed, &alone).contains("no key known here"));
    assert!(error(&signed, &Keys::default()).contains("no key to check"));

    // Anything changed, or taken away.
    let mut changed = signed.clone();
    changed.manifest = changed.manifest.replace("0.3.0", "9.3.0");
    assert!(error(&changed, &known).contains("no key known here"));
    let mut bare = signed.clone();
    bare.signature.clear();
    assert!(error(&bare, &known).contains("not signed"));
    bare.signature = "zz".into();
    assert!(error(&bare, &known).contains("not hexadecimal"));

    // A key badly written is said, the secret one never repeated.
    let error = Keys::parse(&["abc"]).unwrap_err().to_string();
    assert!(error.contains("`abc` is not the public key"), "{error}");
    let error = ReleaseKey::parse("my secret").unwrap_err().to_string();
    assert!(!error.contains("my secret"), "{error}");
}

#[tokio::test]
async fn a_release_is_fetched_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let from = releases(&format!("file://{}", dir.path().display())).unwrap();
    let bytes = packed("node");
    let release = Release::describe("0.3.0", &[(ARCH, &bytes)], &[1]).unwrap();
    let (key, _) = ReleaseKey::generate().unwrap();
    let keys = Keys::parse(&[key.public()]).unwrap();
    let signed = key.sign(&serde_json::to_string(&release).unwrap());
    let write = |name: &str, bytes: &[u8]| std::fs::write(dir.path().join(name), bytes).unwrap();
    write(MANIFEST, signed.manifest.as_bytes());
    write(&format!("{ARCHIVE}.tar.gz"), &bytes);

    // Without its signature: only when that is allowed.
    assert!(latest(from.as_ref(), &keys, false).await.is_err());
    let (found, _) = latest(from.as_ref(), &keys, true).await.unwrap();
    assert_eq!(found, release);
    write(SIGNATURE, format!("{}\n", signed.signature).as_bytes());
    let (found, _) = latest(from.as_ref(), &keys, false).await.unwrap();
    assert_eq!(archive(from.as_ref(), &found).await.unwrap(), bytes);

    write(&format!("{ARCHIVE}.tar.gz"), b"altered");
    let error = archive(from.as_ref(), &found).await.unwrap_err();
    assert!(error.to_string().contains("does not match"), "{error}");
}

#[tokio::test]
async fn a_program_is_tried_before_it_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("program");
    std::fs::write(&file, "#!/bin/sh\necho program 0.3.0\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    tried(&file, "program", "0.3.0").await.unwrap();
    let error = tried(&file, "program", "0.3").await.unwrap_err();
    assert!(error.to_string().contains("is not version 0.3"), "{error}");
    assert!(
        tried(&dir.path().join("none"), "program", "1")
            .await
            .is_err()
    );
}

#[test]
fn what_is_signed_as_one_thing_is_not_another() {
    let (key, _) = ReleaseKey::generate().unwrap();
    let (other, _) = ReleaseKey::generate().unwrap();
    let keys = Keys::parse(&[other.public(), key.public()]).unwrap();
    let signature = key.sign_for(b"a plugin\n", b"text");
    assert_eq!(
        keys.signer(b"a plugin\n", b"text", &signature),
        Some(key.public())
    );
    assert_eq!(keys.signer(b"a release\n", b"text", &signature), None);
    assert_eq!(keys.signer(b"a plugin\n", b"tex", &signature), None);
    assert_eq!(keys.signer(b"a plugin\n", b"text", b"short"), None);
    let alone = Keys::parse(&[other.public()]).unwrap();
    assert_eq!(alone.signer(b"a plugin\n", b"text", &signature), None);
}
