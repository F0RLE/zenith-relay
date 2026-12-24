use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[allow(dead_code)] // Each test binary uses a subset of the local tools.
pub enum FixturePath {
    Bundle,
    Caddy,
    Codex,
    Minio,
    MinioClient,
    NativePython,
    OpenAiPython,
    PgBackrest,
    PostgresBin,
    WebDist,
}

// These paths are chosen by the operator running an ignored integration test.
// Requests, config files and provider responses cannot select a tool.
#[allow(dead_code)]
pub fn operator_path(selection: FixturePath) -> Option<PathBuf> {
    let variable = match selection {
        FixturePath::Bundle => "RELAY_HOSTED_TEST_BUNDLE",
        FixturePath::Caddy => "RELAY_TEST_CADDY",
        FixturePath::Codex => "ZENITH_CODEX_BIN",
        FixturePath::Minio => "RELAY_TEST_MINIO",
        FixturePath::MinioClient => "RELAY_TEST_MINIO_CLIENT",
        FixturePath::NativePython => "RELAY_TEST_NATIVE_PYTHON",
        FixturePath::OpenAiPython => "RELAY_TEST_OPENAI_PYTHON",
        FixturePath::PgBackrest => "RELAY_TEST_PGBACKREST",
        FixturePath::PostgresBin => "RELAY_TEST_PG_BIN",
        FixturePath::WebDist => "RELAY_HOSTED_TEST_WEB",
    };
    let path = match std::env::var_os(variable) {
        Some(value) if matches!(selection, FixturePath::WebDist) && value == "1" => default_dist(),
        Some(value) => {
            let path = PathBuf::from(value);
            assert!(
                path.is_absolute() && !path.components().any(|part| part == Component::ParentDir),
                "{variable} needs an absolute path without parent components"
            );
            path
        }
        None if matches!(selection, FixturePath::Bundle | FixturePath::WebDist) => return None,
        None => panic!("set {variable}"),
    };
    Some(path)
}

fn default_dist() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/dist")
}

#[allow(dead_code)]
pub fn browser_dist() -> PathBuf {
    operator_path(FixturePath::WebDist).unwrap_or_else(default_dist)
}

#[allow(dead_code)]
pub fn executable(selection: FixturePath) -> PathBuf {
    let path = operator_path(selection).expect("select a fixture executable");
    assert!(path.is_file(), "fixture executable is missing");
    path
}

pub fn private_root() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("relay-hosted-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

pub fn child(root: &Path, name: &std::ffi::OsStr) -> PathBuf {
    assert!(root.is_absolute());
    let mut components = Path::new(name).components();
    assert!(matches!(components.next(), Some(Component::Normal(_))));
    assert!(components.next().is_none());
    let path = root.join(name);
    assert!(path.starts_with(root));
    let metadata = path.symlink_metadata().unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        assert_eq!(metadata.file_attributes() & 0x400, 0);
    }
    path
}

pub fn setup_code(root: &Path) -> PathBuf {
    let mut entries = fs::read_dir(root).unwrap();
    let name = entries.next().unwrap().unwrap().file_name();
    assert!(entries.next().is_none(), "expected one setup code");
    let suffix = name.to_str().unwrap().strip_prefix("relay-setup-").unwrap();
    assert!(suffix.len() >= 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()));
    child(root, &name)
}

#[allow(dead_code)] // Used by the outbound TLS and source-copy browser fixtures.
pub fn self_signed_server_certificate(name: &str, cert: &Path, key: &Path) {
    use openssl::{
        asn1::{Asn1Integer, Asn1Time},
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        x509::{
            X509, X509NameBuilder,
            extension::{BasicConstraints, ExtendedKeyUsage, SubjectAlternativeName},
        },
    };

    let private_key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut subject = X509NameBuilder::new().unwrap();
    subject.append_entry_by_text("CN", name).unwrap();
    let subject = subject.build();
    let mut certificate = X509::builder().unwrap();
    certificate.set_version(2).unwrap();
    let serial = Asn1Integer::from_bn(&openssl::bn::BigNum::from_u32(1).unwrap()).unwrap();
    let start = Asn1Time::days_from_now(0).unwrap();
    let end = Asn1Time::days_from_now(1).unwrap();
    certificate.set_serial_number(&serial).unwrap();
    certificate.set_subject_name(&subject).unwrap();
    certificate.set_issuer_name(&subject).unwrap();
    certificate.set_pubkey(&private_key).unwrap();
    certificate.set_not_before(&start).unwrap();
    certificate.set_not_after(&end).unwrap();
    let names = SubjectAlternativeName::new()
        .dns(name)
        .build(&certificate.x509v3_context(None, None))
        .unwrap();
    certificate.append_extension(names).unwrap();
    certificate
        .append_extension(BasicConstraints::new().critical().build().unwrap())
        .unwrap();
    certificate
        .append_extension(ExtendedKeyUsage::new().server_auth().build().unwrap())
        .unwrap();
    certificate
        .sign(&private_key, MessageDigest::sha256())
        .unwrap();
    fs::write(cert, certificate.build().to_pem().unwrap()).unwrap();
    fs::write(key, private_key.private_key_to_pem_pkcs8().unwrap()).unwrap();
}

#[test]
fn fixture_children_reject_traversal_and_setup_extras() {
    let root = private_root();
    assert!(
        root.path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("relay-hosted-")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            root.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    fs::write(root.path().join("relay-setup-AbCd12"), "synthetic").unwrap();
    assert_eq!(
        setup_code(root.path()),
        root.path().join("relay-setup-AbCd12")
    );
    for name in ["../outside", "nested/file", ".", ".."] {
        assert!(
            std::panic::catch_unwind(|| child(root.path(), std::ffi::OsStr::new(name))).is_err()
        );
    }
    fs::write(root.path().join("unexpected"), "").unwrap();
    assert!(std::panic::catch_unwind(|| setup_code(root.path())).is_err());
}
